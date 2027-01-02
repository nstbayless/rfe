//! BIOS files among the games: in the games folders, or on servers, from where they are fetched when a core
//! needs them. They are recognised by their name and size. The BIOS folder gets links to them, under the
//! names that the cores ask for. One in an archive is taken out of it instead.

use crate::cores::{Bios, Dirs};
use crate::remote;
use crate::settings::Settings;
use crate::warm::{Whereabouts, Warm};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Under which names a file is known, beside the one in the BIOS folder: in small letters, as a word of
/// the name, or with its ending as all of it.
struct Kind {
    place: &'static str,
    size: u64,
    names: &'static [&'static str],
    system: &'static str,
}

const fn k(system: &'static str, place: &'static str, size: u64, names: &'static [&'static str]) -> Kind {
    Kind { place, size, names, system }
}

/// Names and sizes: libretro's System.dat, those of dumps, and of MAME's. Several of a console's own files
/// have the same size, so none goes by that alone.
const KINDS: &[Kind] = &[
    k("fds", "disksys.rom", 8192, &["disksys"]),
    k("segacd", "bios_CD_U.bin", 131072, &["bios_cd_u", "us_scd1_9210", "us_scd2_9303", "us_scd2_9306"]),
    k("segacd", "bios_CD_E.bin", 131072, &["bios_cd_e", "eu_mcd1_9210", "eu_mcd2_9303", "eu_mcd2_9306"]),
    k("segacd", "bios_CD_J.bin", 131072, &["bios_cd_j", "jp_mcd1_9111", "jp_mcd1_9112", "jp_mcd2_921222"]),
    k("pce", "syscard3.pce", 262144, &["syscard3", "syscard3u"]),
    k("pce", "syscard2.pce", 262144, &["syscard2", "syscard2u"]),
    k("pce", "syscard1.pce", 262144, &["syscard1"]),
    k("pce", "gexpress.pce", 32768, &["gexpress"]),
    k("lynx", "lynxboot.img", 512, &["lynxboot"]),
    k("psx", "scph5501.bin", 524288, &["scph5501", "scph-5501", "scph7003", "scph-7003"]),
    k("psx", "scph5502.bin", 524288, &["scph5502", "scph-5502", "scph5552", "scph-5552"]),
    k("psx", "scph5500.bin", 524288, &["scph5500", "scph-5500"]),
    k("psx", "psxonpsp660.bin", 524288, &["psxonpsp660"]),
    k("psx", "ps1_rom.bin", 524288, &["ps1_rom"]),
    k("saturn", "mpr-17933.bin", 524288, &["mpr-17933"]),
    k("saturn", "sega_101.bin", 524288, &["sega_101"]),
    k("3do", "panafz10.bin", 1048576, &["panafz10"]),
    k("3do", "panafz1.bin", 1048576, &["panafz1"]),
    k("3do", "goldstar.bin", 1048576, &["goldstar.bin"]),
    k("3do", "sanyotry.bin", 1048576, &["sanyotry"]),
    k("3do", "panafz1j.bin", 1048576, &["panafz1j"]),
    k("3do", "panafz10-norsa.bin", 1048576, &["panafz10-norsa"]),
    k("3do", "panafz10e-anvil.bin", 1048576, &["panafz10e-anvil"]),
    k("3do", "panafz10e-anvil-norsa.bin", 1048576, &["panafz10e-anvil-norsa"]),
    k("3do", "panafz1j-norsa.bin", 1048576, &["panafz1j-norsa"]),
    k("xbox", "xemu/mcpx_1.0.bin", 512, &["mcpx_1.0"]),
    k("xbox", "xemu/Complex_4627v1.03.bin", 1048576, &["complex_4627v1.03"]),
    k("saturn", "saturn_bios.bin", 524288, &["saturn_bios"]),
    k("gba", "gba_bios.bin", 16384, &["gba_bios", "game boy advance (world)"]),
    k("dreamcast", "dc/dc_boot.bin", 2097152, &["dc_boot"]),
    k("pokemini", "bios.min", 4096, &["bios.min", "nintendo pokemon mini"]),
];
/// Any of these does, and it keeps its name.
const PS2: &str = "pcsx2/bios/";
/// Before a dump of a card
const HEADER: u64 = 512;

/// Where a core looks for this file, if it is known, and its system. Its size is only asked for if the
/// name fits.
fn known(path: &Path, size: impl FnOnce() -> u64) -> Option<(String, &'static str)> {
    let name = path.file_name()?.to_str()?;
    let lower = name.to_lowercase();
    // Keys for encrypted games, see `unlock`. They may have any size.
    if let Some(file) = crate::unlock::kind(path) {
        return (1..=crate::unlock::KEYS_SIZE).contains(&size()).then(|| (file.into(), "3ds"));
    }
    let (stem, ext) = lower.rsplit_once('.').unwrap_or((&lower, ""));
    if ["zip", "7z", "rar", "txt", "jpg", "png", "xml"].contains(&ext) {
        return None;
    }
    // All of a word: "panafz1" is not "panafz10", nor is it "panafz1-kanji".
    let part = |c: char| c.is_alphanumeric() || "-_".contains(c);
    let fits = |n: &str| lower == n || stem.match_indices(n).any(|(i, _)| !stem[..i].ends_with(part) && !stem[i + n.len()..].starts_with(part));
    let mut size = Some(size);
    let mut found = None;
    if let Some(kind) = KINDS.iter().find(|k| k.names.iter().any(|n| fits(n))) {
        let is = size.take().map_or(0, |s| s());
        found = (is == kind.size || kind.system == "pce" && is == kind.size + HEADER).then(|| (kind.place.to_string(), kind.system));
    } else if stem.starts_with("scph") && ["bin", "rom0"].contains(&ext) && size.take().is_some_and(|s| s() == 4 << 20) {
        found = Some((format!("{PS2}{name}"), "ps2"));
    }
    found
}

pub fn is_known(path: &Path, size: impl FnOnce() -> u64) -> bool {
    known(path, size).is_some()
}

/// One in a games folder
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    /// The archive, if it is in one
    pub path: PathBuf,
    /// Its name there
    pub inside: Option<String>,
    pub size: u64,
    /// In the BIOS folder
    pub place: String,
    pub system: &'static str,
}

fn store(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("bios.json")
}

fn load(dirs: &Dirs) -> BTreeMap<PathBuf, u64> {
    let all: Option<Value> = std::fs::read(store(dirs)).ok().and_then(|t| serde_json::from_slice(&t).ok());
    all.iter().filter_map(Value::as_object).flatten().filter_map(|(p, s)| Some((p.into(), s.as_u64()?))).collect()
}

/// Those that a look through these folders has found. What could not be read (`closed`) stays as it was.
pub fn set(dirs: &Dirs, folders: &[PathBuf], closed: &[PathBuf], found: Vec<(PathBuf, u64)>) -> Result<(), String> {
    let before = load(dirs);
    let warm = Warm::new(dirs, 0);
    let mut all = before.clone();
    // What the user keeps stays, as with games.
    all.retain(|p, _| !folders.iter().any(|f| p.starts_with(f)) || closed.iter().any(|c| p.starts_with(c)) || warm.is_kept(p));
    all.extend(found);
    if all == before {
        return Ok(());
    }
    let text = Value::Object(all.iter().filter_map(|(p, s)| Some((p.to_str()?.to_string(), json!(s)))).collect());
    crate::cores::write_atomic(&store(dirs), text.to_string().as_bytes()).map_err(|e| e.to_string())
}

/// An archive that was looked into
#[derive(Clone, Debug, PartialEq)]
pub struct Archive {
    /// Of the version that it was
    pub signature: String,
    /// The BIOS files in it, and how large they are
    pub files: Vec<(String, u64)>,
    /// There is nothing in it that could be a game.
    pub only: bool,
}

fn base(name: &str) -> &Path {
    Path::new(name.rsplit(['/', '\\']).next().unwrap_or(name))
}

impl Archive {
    /// `all`: what is in it
    pub fn of(signature: &str, all: &[(String, u64)]) -> Archive {
        let (files, others): (Vec<_>, Vec<_>) = all.iter().cloned().partition(|(name, size)| is_known(base(name), || *size));
        // Other BIOS files, which no core asks for, may be there too.
        let could_be_game = |name: &str| {
            let ext = gamechecker::readers::ext_of(name);
            !["bin", "rom"].contains(&ext.as_str()) && (gamechecker::readers::DISC_EXTS.contains(&ext.as_str()) || gamechecker::systems::could_be_game(name))
        };
        Archive { signature: signature.into(), only: !files.is_empty() && !others.iter().any(|o| could_be_game(&o.0)), files }
    }
}

/// Does its name speak for BIOS files in it? Some are in the databases of games.
pub fn sounds_like_one(archive: &Path) -> bool {
    let name = archive.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
    name.contains("bios") || name.contains("scph") || KINDS.iter().any(|k| is_known(&Path::new(&name).with_added_extension("bin"), || k.size))
}

fn store_of_archives(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("bios-archives.json")
}

pub fn archives(dirs: &Dirs) -> BTreeMap<PathBuf, Archive> {
    let all: Option<Value> = std::fs::read(store_of_archives(dirs)).ok().and_then(|t| serde_json::from_slice(&t).ok());
    all.iter().filter_map(Value::as_object).flatten().filter_map(|(path, a)| {
        let files = a["files"].as_object()?.iter().filter_map(|(n, s)| Some((n.clone(), s.as_u64()?))).collect();
        Some((path.into(), Archive { signature: a["signature"].as_str()?.into(), files, only: a["only"].as_bool()? }))
    }).collect()
}

pub fn set_archives(dirs: &Dirs, all: &BTreeMap<PathBuf, Archive>) -> Result<(), String> {
    let of = |a: &Archive| json!({ "signature": a.signature, "only": a.only, "files": a.files.iter().map(|(n, s)| (n.clone(), json!(s))).collect::<serde_json::Map<_, _>>() });
    let text = Value::Object(all.iter().filter_map(|(p, a)| Some((p.to_str()?.to_string(), of(a)))).collect());
    crate::cores::write_atomic(&store_of_archives(dirs), text.to_string().as_bytes()).map_err(|e| e.to_string())
}

/// All in the games folders, by system and name
pub fn all(dirs: &Dirs, settings: &Settings) -> Vec<File> {
    let folders = settings.folders();
    let mut all: Vec<File> = load(dirs).into_iter().filter(|(p, _)| folders.iter().any(|f| p.starts_with(f)))
        .filter_map(|(path, size)| known(&path, || size).map(|(place, system)| File { path, inside: None, size, place, system })).collect();
    for (path, archive) in archives(dirs).into_iter().filter(|(p, _)| folders.iter().any(|f| p.starts_with(f))) {
        all.extend(archive.files.into_iter().filter_map(|(name, size)| known(base(&name), || size).map(|(place, system)| File { path: path.clone(), inside: Some(name), size, place, system })));
    }
    all.sort_by(|a, b| (a.system, &a.place, &a.path, &a.inside).cmp(&(b.system, &b.place, &b.path, &b.inside)));
    all
}

/// What there is of a core's BIOS files, for the icon on a game
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Need {
    /// On a server, or a copy of it. Never `Own`
    Copy(Whereabouts),
    /// It needs one, and none is known.
    Missing,
    /// It does without.
    Hle,
}

/// None: it has no use for any, or there is one of the user's own.
pub fn need(dirs: &Dirs, settings: &Settings, core: &str, system: &str, rom: &Path) -> Option<Need> {
    let (needed, useful) = (crate::cores::bios(core, system, rom), crate::cores::useful_bios(core, system));
    if needed.is_empty() && useful.is_empty() {
        return None;
    }
    let warm = Warm::new(dirs, 0);
    let mut all: Vec<File> = all(dirs, settings).into_iter().filter(|f| f.system == system).collect();
    all.sort_by_key(|f| !is_here(&warm, f));
    // In the BIOS folder: a file, or a link to a copy
    let there = |path: PathBuf| path.is_file().then(|| match path.read_link() {
        Ok(to) if to.starts_with(&dirs.kept) => Whereabouts::Kept,
        Ok(to) if to.starts_with(&dirs.cache) => Whereabouts::Cached,
        _ => Whereabouts::Own,
    });
    let of = |files: Bios, without: Need| -> Option<Need> {
        let folder = files[0].0.ends_with('/');
        let linked: Vec<Whereabouts> = if folder {
            dirs.system.join(files[0].0).read_dir().into_iter().flatten().flatten().filter_map(|e| there(e.path())).collect()
        } else {
            files.iter().filter_map(|f| there(dirs.system.join(f.0))).collect()
        };
        let mut places: Vec<(&str, Whereabouts)> = Vec::new();
        for f in all.iter().filter(|f| if folder { f.place.starts_with(files[0].0) } else { files.iter().any(|n| n.0 == f.place) }) {
            if !places.iter().any(|p| p.0 == f.place) {
                places.push((&f.place, warm.whereabouts(&f.path)));
            }
        }
        if !by_region(system) {
            places.truncate(1);
        }
        let found: Vec<Whereabouts> = places.iter().map(|p| p.1).chain(linked).collect();
        if found.contains(&Whereabouts::Own) {
            return None;
        }
        // The one that takes longest to get
        let copy = [Whereabouts::Server, Whereabouts::Cached, Whereabouts::Kept].into_iter().find(|w| found.contains(w));
        Some(copy.map_or(without, Need::Copy))
    };
    let all: Vec<Need> = needed.iter().filter_map(|b| of(b, Need::Missing)).chain(useful.iter().filter_map(|b| of(b, Need::Hle))).collect();
    let order = [Need::Missing, Need::Copy(Whereabouts::Server), Need::Copy(Whereabouts::Cached), Need::Copy(Whereabouts::Kept), Need::Hle];
    order.into_iter().find(|n| all.contains(n))
}

/// How a file is there for a core, best first
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum There {
    Here,
    /// It will be fetched from a server when a game is played.
    Far,
    Not,
}

/// The names of regions that `cores::bios` has
const REGIONS: [&str; 4] = ["US", "Europe", "Japan", "US and Europe"];

/// What is said of a core's BIOS files where it is chosen, and whether it lacks any that it needs. None: it uses none.
pub fn report(dirs: &Dirs, settings: &Settings, core: &str, system: &str, rom: &Path) -> Option<(String, bool)> {
    use crate::cores::{bios, spare_bios, useful_bios};
    let (needed, useful) = (bios(core, system, rom), useful_bios(core, system));
    let warm = Warm::new(dirs, 0);
    let coming = wanted(dirs, settings, &[needed, useful].concat(), system);
    let there = |name: &str| {
        let path = dirs.system.join(name);
        let (folder, file) = (name.ends_with('/'), coming.iter().find(|f| f.place == name || name.ends_with('/') && f.place.starts_with(name)));
        if if folder { path.read_dir().is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.path().is_file()))) } else { path.is_file() } {
            return There::Here;
        }
        file.map_or(There::Not, |f| if is_here(&warm, f) { There::Here } else { There::Far })
    };
    let (mut must, mut may) = (Vec::new(), Vec::new());
    for (files, needs) in needed.iter().map(|b| (b, true)).chain(useful.iter().chain(spare_bios(core, system)).map(|b| (b, false))) {
        let best = files.iter().map(|f| there(f.0)).min().unwrap_or(There::Not);
        // With one it runs; games of other regions want theirs.
        let mut others: Vec<There> = files.iter().filter(|f| by_region(system) && REGIONS.contains(&f.1)).map(|f| there(f.0)).collect();
        others.sort();
        may.extend(others.into_iter().skip(1));
        if needs { must.push(best) } else { may.push(best) }
    }
    (!must.is_empty() || !may.is_empty()).then(|| (sentence(&must, &may), must.contains(&There::Not)))
}

/// Without naming any of them
fn sentence(must: &[There], may: &[There]) -> String {
    let of = |all: &[There]| [There::Here, There::Far, There::Not].map(|t| all.contains(&t));
    let state = |all: &[There], needs: bool| match (of(all), needs) {
        ([true, false, false], _) => t!("present"),
        ([false, true, false], _) => t!("will be downloaded"),
        ([true, true, false], _) => t!("partly present, the rest will be downloaded"),
        ([true, false, true], true) => t!("only partly present!"),
        ([true, false, true], false) => t!("partly present"),
        ([false, true, true], true) => t!("only a part will be downloaded!"),
        ([false, true, true], false) => t!("a part will be downloaded"),
        ([true, true, true], true) => t!("partly present, and only a part of the rest will be downloaded!"),
        ([true, true, true], false) => t!("partly present, a part of the rest will be downloaded"),
        (_, true) => t!("not present!"),
        (_, false) => t!("not present"),
    };
    if may.is_empty() {
        return t!("BIOS required - {state}", state = state(must, true));
    }
    if must.is_empty() {
        return t!("BIOS optional - {state}", state = state(may, false));
    }
    let required = match of(must) {
        [true, false, false] => t!("required components are present"),
        [false, true, false] => t!("required components will be downloaded"),
        [true, true, false] => t!("required components are partly present, the rest will be downloaded"),
        [true, false, true] => t!("required components are only partly present!"),
        [false, true, true] => t!("only some required components will be downloaded!"),
        [true, true, true] => t!("required components are partly present, and only some others will be downloaded!"),
        _ => t!("required components are not present!"),
    };
    // Optional ones that cannot be had are not spoken of.
    let optional = match of(may) {
        [true, false, false] => t!("optional components are present"),
        [false, true, false] => t!("optional components will be downloaded"),
        [true, true, false] => t!("optional components are partly present, the rest will be downloaded"),
        [true, false, true] => t!("some optional components are present"),
        [false, true, true] => t!("some optional components will be downloaded"),
        [true, true, true] => t!("some optional components are present, and more will be downloaded"),
        _ => "",
    };
    let state = match (of(must), of(may)) {
        ([true, false, false], [true, false, false]) => t!("fully present").to_string(),
        ([false, true, false], [false, true, false]) => t!("all components will be downloaded").to_string(),
        ([false, _, true], [false, false, true]) if !must.contains(&There::Far) => t!("not present!").to_string(),
        _ if optional.is_empty() => required.to_string(),
        _ => format!("{required}{} {optional}", if required.ends_with('!') { "" } else { ";" }),
    };
    t!("BIOS partially-optional - {state}", state)
}

/// Do games of different regions need different ones?
fn by_region(system: &str) -> bool {
    ["psx", "segacd", "saturn"].contains(&system)
}

/// Is it on this device?
fn is_here(warm: &Warm, file: &File) -> bool {
    if remote::is_remote(&file.path) { warm.is_here(&file.path) } else { file.path.is_file() }
}

/// What to put into the BIOS folder for a core, of which one of each of `asked` is enough. With several
/// regions' that is one of each, as only the core knows which one a game needs.
pub fn wanted(dirs: &Dirs, settings: &Settings, asked: &[Bios], system: &str) -> Vec<File> {
    if asked.is_empty() {
        return Vec::new();
    }
    let warm = Warm::new(dirs, 0);
    let mut all: Vec<File> = all(dirs, settings).into_iter().filter(|f| f.system == system).collect();
    // One of several copies: rather one that need not be fetched, or else unpacked
    all.sort_by_key(|f| (!is_here(&warm, f), f.inside.is_some(), f.path.as_os_str().len()));
    let there = |place: &str| dirs.system.join(place).is_file();
    let of = |place: &str| all.iter().find(|f| f.place == place).cloned();
    let mut wanted = Vec::new();
    for files in asked {
        if files[0].0.ends_with('/') {
            let full = dirs.system.join(files[0].0).read_dir().is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.path().is_file())));
            wanted.extend(all.iter().find(|f| !full && f.place.starts_with(files[0].0)).cloned());
            continue;
        }
        let some = files.iter().filter(|f| by_region(system) && REGIONS.contains(&f.1));
        let mut now: Vec<File> = some.clone().filter(|f| !there(f.0)).filter_map(|f| of(f.0)).collect();
        if now.is_empty() && !files.iter().any(|f| there(f.0)) {
            now.extend(files.iter().find_map(|f| of(f.0)));
        }
        wanted.extend(now);
    }
    wanted
}

/// Puts `copy`, which is where the file is on this device, into the BIOS folder. One of the user's own there is
/// never replaced.
pub fn place(dirs: &Dirs, file: &File, copy: &Path) -> Result<(), String> {
    let to = dirs.system.join(&file.place);
    let failed = |e: std::io::Error| format!("{}: {e}", to.display());
    if to.is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(to.parent().unwrap_or(&dirs.system)).map_err(failed)?;
    // One whose file has gone or moved
    if to.is_symlink() {
        std::fs::remove_file(&to).map_err(failed)?;
    }
    let taken = file.inside.as_ref().map(|name| take_out(copy, name, file.size)).transpose()?;
    let data = || taken.clone().map_or_else(|| std::fs::read(copy).map_err(failed), Ok);
    if file.system == "pce" && file.size % 1024 == HEADER {
        let all = data()?;
        return crate::cores::write_atomic(&to, all.get(HEADER as usize..).unwrap_or_default()).map_err(|e| e.to_string());
    }
    // The cache may be emptied, and keys are to stay.
    if let Some(name) = crate::unlock::kind(Path::new(&file.place)) {
        return data().and_then(|keys| crate::unlock::save_keys(dirs, name, &keys));
    }
    if let Some(data) = &taken {
        return crate::cores::write_atomic(&to, data).map_err(|e| e.to_string());
    }
    std::os::unix::fs::symlink(copy, &to).map_err(failed)
}

/// A file in an archive
fn take_out(archive: &Path, name: &str, size: u64) -> Result<Vec<u8>, String> {
    let failed = |e: &str| t!("unpacking {file}: {e}", file = archive.join(name).display(), e);
    let all = gamechecker::readers::archive_entries(archive).ok_or_else(|| failed(t!("cannot read the archive")))?;
    let entry = all.iter().find(|e| e.name == name && e.size == size).ok_or_else(|| failed(t!("invalid data")))?;
    let mut data = Vec::new();
    entry.stream(&mut |b| data.extend_from_slice(b)).map_err(|e| failed(&e.to_string()))?;
    if data.len() as u64 != size || entry.crc.is_some_and(|c| c != crc32fast::hash(&data)) {
        return Err(failed(t!("invalid data")));
    }
    Ok(data)
}

/// Where it, or the archive that it is in, is on this device
pub fn copy_of(dirs: &Dirs, file: &File) -> Option<PathBuf> {
    let warm = Warm::new(dirs, 0);
    if !is_here(&warm, file) {
        return None;
    }
    let Some(address) = remote::Address::of(&file.path) else { return Some(file.path.clone()) };
    let copy = warm.place(&address);
    warm.touch(&copy, true);
    Some(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_sizes() {
        let of = |name: &str, size: u64| known(Path::new(name), || size).map(|k| k.0).unwrap_or_default();
        for (name, size, place) in [
            ("PSX - SCPH5500.BIN", 524288, "scph5500.bin"), ("scph5501.bin", 524288, "scph5501.bin"), ("PSX - SCPH5552.bin", 524288, "scph5502.bin"), ("scph5501.bin", 1000, ""),
            ("PSX - SCPH1001.BIN", 524288, ""), ("us_scd1_9210.bin", 131072, "bios_CD_U.bin"), ("syscard3.pce", 262656, "syscard3.pce"), ("Syscard3.pce", 262144, "syscard3.pce"),
            ("Nintendo Pokemon Mini (World).min", 4096, "bios.min"), ("bios.min", 4096, "bios.min"), ("my bios.bin", 4096, ""),
            ("panafz10.bin", 1048576, "panafz10.bin"), ("panafz1-kanji.bin", 1048576, ""), ("panafz10-norsa.bin", 1048576, "panafz10-norsa.bin"),
            ("SCPH-77001_BIOS_V15_USA_220.ROM0", 4194304, "pcsx2/bios/SCPH-77001_BIOS_V15_USA_220.ROM0"), ("SCPH-77001_BIOS_V15_USA_220.ROM1", 4194304, ""), ("scph5501.zip", 524288, ""), ("AES_keys.txt", 900, "aes_keys.txt"), ("aes_keys.txt", 0, ""), ("SeedDB.bin", 59568, "seeddb.bin"), ("my aes_keys.txt", 900, ""),
        ] {
            assert_eq!(of(name, size), place, "{name} {size}");
        }
        for kind in KINDS {
            assert_eq!(of(kind.place, kind.size), kind.place);
        }
    }

    /// Everything that a core may ask for can be found, if rfe says so itself.
    #[test]
    fn all_that_cores_ask_for() {
        for system in gamechecker::systems::SYSTEMS.iter() {
            let of_rfe = |core: &str| ["*", core].iter().any(|c| crate::catalog::NOTES["bios"][&system.id][c].is_object());
            for core in crate::cores::for_system(&system.id).iter().filter(|c| of_rfe(c.id)) {
                for (name, _) in crate::cores::bios(core.id, &system.id, Path::new("a.cue")).iter().chain(crate::cores::useful_bios(core.id, &system.id)).flat_map(|b| b.iter()).filter(|f| f.0 != "openbios.bin") {
                    assert!(*name == PS2 || KINDS.iter().any(|k| k.place == *name && k.system == system.id), "{} {name}", system.id);
                }
            }
        }
    }

    #[test]
    fn sentences() {
        use There::{Far, Here, Not};
        for (must, may, said) in [
            (&[Here][..], &[][..], "BIOS required - present"),
            (&[Far], &[], "BIOS required - will be downloaded"),
            (&[Not, Not], &[], "BIOS required - not present!"),
            (&[Here, Not], &[], "BIOS required - only partly present!"),
            (&[], &[Not], "BIOS optional - not present"),
            (&[], &[Here, Far], "BIOS optional - partly present, the rest will be downloaded"),
            (&[Here], &[Here, Here], "BIOS partially-optional - fully present"),
            (&[Here], &[Not], "BIOS partially-optional - required components are present"),
            (&[Here], &[Here, Not], "BIOS partially-optional - required components are present; some optional components are present"),
            (&[Far], &[Far], "BIOS partially-optional - all components will be downloaded"),
            (&[Far], &[Not], "BIOS partially-optional - required components will be downloaded"),
            (&[Not], &[Not], "BIOS partially-optional - not present!"),
            (&[Not], &[Here], "BIOS partially-optional - required components are not present! optional components are present"),
            (&[Far, Not], &[Not], "BIOS partially-optional - only some required components will be downloaded!"),
        ] {
            assert_eq!(sentence(must, may), said, "{must:?} {may:?}");
        }
        // Whatever there is, it differs from all else.
        let sets: Vec<Vec<There>> = (1..8).map(|n| [Here, Far, Not].into_iter().enumerate().filter(|(i, _)| n >> i & 1 == 1).map(|t| t.1).collect()).collect();
        let all: std::collections::BTreeSet<String> = sets.iter().flat_map(|a| sets.iter().map(|b| sentence(a, b)).chain([sentence(a, &[]), sentence(&[], a)])).collect();
        assert_eq!(all.len(), 49 + 14);
    }

    #[test]
    fn placing() {
        let (root, dirs) = crate::warm::tests::dirs("bios");
        let settings = Settings::new(dirs.settings.clone());
        let games = root.join("games");
        std::fs::create_dir_all(games.join("x")).unwrap();
        settings.set_folder(games.to_str().unwrap(), true).unwrap();
        settings.set_folder("ftp://far/", true).unwrap();
        std::fs::write(games.join("x/PSX - SCPH5502.bin"), "eu").unwrap();
        std::fs::write(games.join("syscard3.pce"), vec![1; 512 + 9]).unwrap();
        let far = |n: &str| PathBuf::from(format!("ftp://far/bios/{n}"));
        let found = vec![(games.join("x/PSX - SCPH5502.bin"), 524288), (games.join("syscard3.pce"), 262656)];
        set(&dirs, &[games.clone()], &[], found).unwrap();
        set(&dirs, &["ftp://far/".into()], &[], vec![(far("SCPH5502.bin"), 524288), (far("scph5501.bin"), 524288), (far("ps1_rom.bin"), 524288)]).unwrap();
        assert_eq!(all(&dirs, &settings).len(), 5);
        let core = |id: &str, system: &str| wanted(&dirs, &settings, crate::cores::bios(id, system, Path::new("a.cue")), system);
        let names = |all: &[File]| all.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        // One of each region, and rather the one that is here
        assert_eq!(names(&core("swanstation", "psx")), [far("scph5501.bin"), games.join("x/PSX - SCPH5502.bin")]);
        assert!(core("pcsx_rearmed", "psx").is_empty());
        let need = |id: &str, system: &str| need(&dirs, &settings, id, system, Path::new("a.cue"));
        let report = |id: &str, system: &str| report(&dirs, &settings, id, system, Path::new("a.cue"));
        // Europe's is among the games, the US one on a server, and there is none of Japan.
        assert_eq!(report("swanstation", "psx").unwrap(), ("BIOS partially-optional - required components are present; some optional components will be downloaded".into(), false));
        assert_eq!(report("genesis_plus_gx", "segacd").unwrap(), ("BIOS partially-optional - not present!".into(), true));
        assert_eq!((report("mgba", "gba").unwrap(), report("mednafen_vb", "vb")), (("BIOS optional - not present".into(), false), None));
        assert_eq!(report("mednafen_pce", "pce").unwrap().0, "BIOS required - present");
        // One of the user's own, one it cannot do without, one it can, and none that it would use
        assert_eq!([need("swanstation", "psx"), need("genesis_plus_gx", "segacd"), need("mgba", "gba"), need("snes9x", "snes")], [None, Some(Need::Missing), Some(Need::Hle), None]);
        for file in core("swanstation", "psx").iter().filter(|f| !remote::is_remote(&f.path)).chain(&core("mednafen_pce", "pce")) {
            place(&dirs, file, &copy_of(&dirs, file).unwrap()).unwrap();
        }
        assert_eq!(std::fs::read(dirs.system.join("scph5502.bin")).unwrap(), b"eu");
        assert_eq!(std::fs::read(dirs.system.join("syscard3.pce")).unwrap(), [1; 9]);
        assert_eq!(names(&core("swanstation", "psx")), [far("scph5501.bin")]);
        assert!(core("mednafen_pce", "pce").is_empty());
        // Its file has gone: another is to be had.
        std::fs::remove_file(games.join("x/PSX - SCPH5502.bin")).unwrap();
        set(&dirs, &[games.clone()], &[], Vec::new()).unwrap();
        let again = core("swanstation", "psx");
        assert_eq!(names(&again), [far("scph5501.bin"), far("SCPH5502.bin")]);
        assert_eq!((need("swanstation", "psx"), need("pcsx_rearmed", "psx")), (Some(Need::Copy(Whereabouts::Server)), Some(Need::Copy(Whereabouts::Server))));
        std::fs::write(games.join("other"), "eu2").unwrap();
        place(&dirs, &again[1], &games.join("other")).unwrap();
        assert_eq!(std::fs::read(dirs.system.join("scph5502.bin")).unwrap(), b"eu2");
        // What could not be read, and what is not in a games folder any more
        set(&dirs, &["ftp://far/".into()], &["ftp://far/bios".into()], Vec::new()).unwrap();
        assert_eq!(all(&dirs, &settings).len(), 3);
        settings.set_folder("ftp://far/", false).unwrap();
        assert!(all(&dirs, &settings).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
