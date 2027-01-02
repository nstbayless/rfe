//! What a game is made of, so that all devices play the very same: its files, the hacks that are on, and the BIOS files.
//! The host lists them with their checksums (`Parcel`), the others look for theirs (`find`), and what one does not have
//! comes from the host. That goes to a folder which is only there for the session.
use crate::content::Memory;
use crate::cores::{Dirs, Progress};
use crate::settings::Settings;
use gamechecker::readers::{archive_entries, ext_of};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    /// The first of these is the one to open.
    Game,
    Hack,
    Bios,
    /// The game's box, only to be seen
    Cover,
}

const ROLES: [(Role, &str); 4] = [(Role::Game, "game"), (Role::Hack, "hack"), (Role::Bios, "bios"), (Role::Cover, "cover")];

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub role: Role,
    /// Where it is in the game's folder, or in that for BIOS files
    pub name: String,
    pub size: u64,
    pub sha1: String,
    /// Of the only file in an archive: its size and checksum
    pub inner: Option<(u64, String)>,
    /// A hack's
    pub id: String,
    /// Nobody has it in a file, the host neither: it goes from memory to memory. Only a game alone
    pub memory: bool,
}

/// The most that this can be: two cartridges are far smaller.
const MOST_MEMORY: u64 = 32 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parcel {
    pub parts: Vec<Part>,
    /// BIOS files that the core would use, but the host does not have
    pub without: Vec<String>,
}

impl Parcel {
    pub fn json(&self) -> Value {
        let parts: Vec<Value> = self.parts.iter().map(|p| json!({
            "role": ROLES[p.role as usize].1, "name": p.name, "size": p.size, "sha1": p.sha1, "inner": p.inner, "id": p.id, "memory": p.memory,
        })).collect();
        json!({ "parts": parts, "without": self.without })
    }

    /// None: it is not as it should be, or names files that are elsewhere.
    pub fn read(v: &Value) -> Option<Parcel> {
        let text = |v: &Value| v.as_str().map(String::from);
        let part = |p: &Value| {
            let part = Part {
                role: ROLES.iter().find(|r| p["role"] == r.1)?.0, name: text(&p["name"])?, size: p["size"].as_u64()?, sha1: text(&p["sha1"])?,
                inner: serde_json::from_value(p["inner"].clone()).ok()?, id: text(&p["id"])?, memory: p["memory"] == true,
            };
            is_inside(&part.name).then_some(part).filter(|p| !p.memory || p.role == Role::Game && p.size <= MOST_MEMORY)
        };
        let parts: Vec<Part> = v["parts"].as_array()?.iter().map(part).collect::<Option<_>>()?;
        let without: Vec<String> = serde_json::from_value(v["without"].clone()).ok()?;
        let games = parts.iter().filter(|p| p.role == Role::Game).count();
        (parts.first()?.role == Role::Game && (games == 1 || !parts.iter().any(|p| p.memory)) && parts.len() < 5000 && without.iter().all(|w| is_inside(w))).then_some(Parcel { parts, without })
    }
}

/// Does this name lead to nowhere but into the folder that it is put in?
fn is_inside(name: &str) -> bool {
    !name.is_empty() && !name.contains('\0') && Path::new(name).components().all(|c| matches!(c, Component::Normal(_)))
}

type Known = HashMap<(PathBuf, u64, Option<SystemTime>), String>;
static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

/// Counts on in `progress`. None: cancelled, or it cannot be read.
fn sha1_of(file: &Path, progress: &Progress) -> Option<String> {
    let about = file.metadata().ok()?;
    let key = (file.to_path_buf(), about.len(), about.modified().ok());
    let known = |k: &mut Option<Known>| k.get_or_insert_default().get(&key).cloned();
    if let Some(sum) = known(&mut KNOWN.lock().unwrap_or_else(|e| e.into_inner())) {
        progress.done.fetch_add(about.len(), Relaxed);
        return Some(sum);
    }
    let (mut f, mut hash, mut buf) = (std::fs::File::open(file).ok()?, Sha1::new(), vec![0u8; 1 << 20]);
    loop {
        if progress.cancel.load(Relaxed) {
            return None;
        }
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        progress.done.fetch_add(n as u64, Relaxed);
    }
    let sum = hex(&hash.finalize());
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(key, sum.clone());
    Some(sum)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The size of the only file in this archive, and how to get its checksum
fn inner(file: &Path) -> Option<(u64, impl FnOnce() -> Option<String>)> {
    if !["zip", "7z"].contains(&ext_of(&file.to_string_lossy()).as_str()) {
        return None;
    }
    let mut all = archive_entries(file)?;
    let one = all.pop().filter(|_| all.is_empty())?;
    Some((one.size, move || {
        let mut hash = Sha1::new();
        one.stream(&mut |b| hash.update(b)).ok()?;
        Some(hex(&hash.finalize()))
    }))
}

/// Everything of a game that this device hosts. `rom`: on this device, or what the one in `memory` is called. Also where
/// each part is
pub fn pack(dirs: &Dirs, settings: &Settings, [rom, game]: [&Path; 2], memory: Option<&Memory>, system: &str, core: &str, cover: Option<PathBuf>, progress: &Progress) -> Result<(Parcel, Vec<PathBuf>), String> {
    let folder = rom.parent().unwrap_or(Path::new("/"));
    let mut all: Vec<(Role, String, String, PathBuf)> = Vec::new();
    if let Some(memory) = memory {
        let name = rom.file_name().and_then(|n| n.to_str()).unwrap_or("game");
        all.push((Role::Game, name.into(), String::new(), memory.path()));
    }
    for file in if memory.is_none() { crate::warm::parts_of(rom) } else { Vec::new() } {
        // One that a playlist names from elsewhere could not be put in its place.
        let name = file.strip_prefix(folder).ok().and_then(Path::to_str).filter(|n| is_inside(n)).ok_or_else(|| t!("{file} is not in the folder of the game", file = file.display()))?;
        all.push((Role::Game, name.into(), String::new(), file.clone()));
    }
    for (i, (id, file)) in crate::hacks::active(settings, dirs, system, game).into_iter().enumerate() {
        all.push((Role::Hack, format!("{i}/{}", file.file_name().unwrap_or_default().to_string_lossy()), id, file));
    }
    let asked = [crate::cores::bios(core, system, rom), crate::cores::useful_bios(core, system)].concat();
    for file in crate::bios::wanted(dirs, settings, &asked, system) {
        if let Some(copy) = crate::bios::copy_of(dirs, &file) {
            crate::bios::place(dirs, &file, &copy)?;
        }
    }
    let mut without = Vec::new();
    for (name, _) in asked.iter().flat_map(|a| a.iter()) {
        let place = dirs.system.join(name);
        if name.ends_with('/') {
            let there = place.read_dir().into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file());
            all.extend(there.filter_map(|p| Some((Role::Bios, format!("{name}{}", p.file_name()?.to_str()?), String::new(), p.clone()))));
        } else if place.is_file() {
            all.push((Role::Bios, name.to_string(), String::new(), place));
        } else {
            without.push(name.to_string());
        }
    }
    all.extend(cover.into_iter().map(|c| (Role::Cover, format!("cover.{}", ext_of(&c.to_string_lossy())), String::new(), c)));
    let size = |file: &Path| file.metadata().map(|m| m.len()).map_err(|e| format!("{}: {e}", file.display()));
    let sizes: Vec<u64> = all.iter().map(|a| size(&a.3)).collect::<Result<_, _>>()?;
    progress.total.store(sizes.iter().sum(), Relaxed);
    let mut parts = Vec::new();
    for ((role, name, id, file), size) in all.iter().zip(sizes) {
        let sha1 = sha1_of(file, progress).ok_or_else(|| t!("cannot read {file}", file = file.display()))?;
        let inner = if *role == Role::Game && system != "arcade" { inner(file).and_then(|(size, sum)| Some((size, sum()?))) } else { None };
        parts.push(Part { role: *role, name: name.clone(), size, sha1, inner, id: id.clone(), memory: *role == Role::Game && memory.is_some() });
    }
    Ok((Parcel { parts, without }, all.into_iter().map(|a| a.3).collect()))
}

/// Where the parts are on this device, of which `games` are the ones that the first could be. None: it is not here.
pub fn find(parcel: &Parcel, games: &[PathBuf], dirs: &Dirs, progress: &Progress) -> Vec<Option<PathBuf>> {
    let same = |file: &Path, part: &Part| file.metadata().is_ok_and(|m| m.is_file() && m.len() == part.size) && sha1_of(file, progress).as_ref() == Some(&part.sha1);
    let main = &parcel.parts[0];
    // One that is called the same is most likely the same.
    let mut likely: Vec<&PathBuf> = games.iter().collect();
    likely.sort_by_key(|g| g.file_name().is_none_or(|n| n != Path::new(&main.name).as_os_str()));
    let is_whole = |game: &Path| {
        let folder = game.parent().unwrap_or(Path::new("/"));
        parcel.parts[1..].iter().filter(|p| p.role == Role::Game).all(|p| folder.join(&p.name).metadata().is_ok_and(|m| m.len() == p.size))
    };
    let alike: Vec<&PathBuf> = likely.iter().copied().filter(|g| same(g, main)).collect();
    let game = alike.iter().find(|g| is_whole(g)).or(alike.first()).map(|g| g.to_path_buf()).or_else(|| {
        // The same one, but packed in another way, or not at all
        let alone = parcel.parts.iter().filter(|p| p.role == Role::Game).count() == 1;
        let (size, sum) = main.inner.clone().unwrap_or((main.size, main.sha1.clone()));
        likely.iter().copied().filter(|_| alone).find(|g| match inner(g) {
            Some((s, own)) => s == size && !progress.cancel.load(Relaxed) && own().as_ref() == Some(&sum),
            None => main.inner.is_some() && g.metadata().is_ok_and(|m| m.len() == size) && sha1_of(g, progress).as_ref() == Some(&sum),
        }).cloned()
    });
    parcel.parts.iter().enumerate().map(|(i, part)| match part.role {
        Role::Game if i == 0 => game.clone(),
        Role::Game => Some(game.as_ref()?.parent()?.join(&part.name)).filter(|f| same(f, part)),
        Role::Bios => Some(dirs.system.join(&part.name)).filter(|f| same(f, part)),
        Role::Hack | Role::Cover => None,
    }).collect()
}

/// The parts as the game is to be started with them
#[derive(Clone, Debug, PartialEq)]
pub struct Ready {
    pub game: PathBuf,
    pub hacks: Vec<(String, PathBuf)>,
    /// Instead of the user's folder for BIOS files, if that would not do
    pub system: Option<PathBuf>,
}

/// Where a part goes that comes from the host
pub fn place(session: &Path, part: &Part) -> PathBuf {
    session.join(ROLES[part.role as usize].1).join(&part.name)
}

/// Once each part is somewhere: `places` says where. Puts together what is not together yet.
pub fn assemble(session: &Path, parcel: &Parcel, places: &[PathBuf], dirs: &Dirs) -> Result<Ready, String> {
    let of = |role: Role| parcel.parts.iter().zip(places).filter(move |p| p.0.role == role);
    let failed = |e: std::io::Error| format!("{}: {e}", session.display());
    let link = |from: &Path, to: &Path| {
        if from == to {
            return Ok(());
        }
        std::fs::create_dir_all(to.parent().unwrap_or(session))?;
        let _ = std::fs::remove_file(to);
        std::os::unix::fs::symlink(from, to)
    };
    let folder = places[0].parent().unwrap_or(Path::new("/"));
    let game = if of(Role::Game).skip(1).all(|(part, place)| *place == folder.join(&part.name)) {
        places[0].clone()
    } else {
        for (part, from) in of(Role::Game) {
            link(from, &place(session, part)).map_err(failed)?;
        }
        place(session, &parcel.parts[0])
    };
    let fits = of(Role::Bios).all(|(part, place)| *place == dirs.system.join(&part.name)) && !parcel.without.iter().any(|w| dirs.system.join(w).is_file());
    let system = if fits {
        None
    } else {
        // Like the user's, but with the host's BIOS files
        let system = session.join("system");
        let named: Vec<&String> = of(Role::Bios).map(|p| &p.0.name).chain(&parcel.without).collect();
        mirror(&dirs.system, &system, Path::new(""), &named).map_err(failed)?;
        for (part, from) in of(Role::Bios) {
            link(from, &system.join(&part.name)).map_err(failed)?;
        }
        Some(system)
    };
    Ok(Ready { game, hacks: of(Role::Hack).map(|(part, place)| (part.id.clone(), place.clone())).collect(), system })
}

/// Links to all that is in a folder, except for these names
fn mirror(from: &Path, to: &Path, below: &Path, named: &[&String]) -> std::io::Result<()> {
    std::fs::create_dir_all(to.join(below))?;
    for entry in from.join(below).read_dir().into_iter().flatten().flatten() {
        let name = below.join(entry.file_name());
        if named.iter().any(|n| Path::new(n) == name) {
            continue;
        }
        if named.iter().any(|n| Path::new(n).starts_with(&name)) && entry.path().is_dir() {
            mirror(from, to, &name, named)?;
        } else if !to.join(&name).is_symlink() {
            std::os::unix::fs::symlink(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

const FOLDER: &str = "rfe-netplay-";

/// A folder for what this session needs, with room for `size` bytes: among the system's temporary files, or in rfe's cache
/// if that is too small
pub fn session_folder(dirs: &Dirs, size: u64) -> Result<PathBuf, String> {
    // Some room is left for others.
    let room = |f: &Path| crate::remote::free_space(f).is_some_and(|free| free / 2 > size);
    let temporary = std::env::temp_dir();
    let base = if room(&temporary) { temporary } else { dirs.cache.clone() };
    let folder = base.join(format!("{FOLDER}{}-{:x}", std::process::id(), super::link::random() as u32));
    // Nobody else on this device needs to see it.
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    Ok(folder)
}

/// Deletes the folders of sessions whose rfe ended without doing so.
pub fn clean(dirs: &Dirs) {
    for base in [std::env::temp_dir(), dirs.cache.clone()] {
        for entry in base.read_dir().into_iter().flatten().flatten() {
            let name = entry.file_name();
            let pid = name.to_str().and_then(|n| n.strip_prefix(FOLDER)?.split('-').next()?.parse::<i32>().ok()).filter(|p| *p > 0);
            let is_ours = entry.metadata().is_ok_and(|m| m.is_dir() && std::os::unix::fs::MetadataExt::uid(&m) == unsafe { libc::getuid() });
            if is_ours && pid.is_some_and(|p| unsafe { libc::kill(p, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(file: &Path, data: &[u8]) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, data).unwrap();
    }

    #[test]
    fn names_stay_inside() {
        assert!(is_inside("a/b.bin") && is_inside("..a"));
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "./x", "a\0"] {
            assert!(!is_inside(bad), "{bad}");
        }
    }

    #[test]
    fn a_disc_game_goes_over() {
        let (root, host) = crate::warm::tests::dirs("parcel-host");
        let (other_root, guest) = crate::warm::tests::dirs("parcel-guest");
        let (settings, progress) = (Settings::new(host.settings.clone()), Progress::default());
        write(&root.join("games/g.cue"), b"FILE \"g 1.bin\" BINARY\n  TRACK 01 MODE1/2352\nFILE \"g 2.bin\" BINARY\n  TRACK 02 AUDIO\n");
        write(&root.join("games/g 1.bin"), b"one");
        write(&root.join("games/g 2.bin"), b"two");
        write(&host.system.join("bios_CD_U.bin"), b"their bios");
        write(&guest.system.join("bios_CD_U.bin"), b"my bios");
        write(&guest.system.join("bios_CD_J.bin"), b"japan");
        write(&guest.system.join("sub/else"), b"x");
        let rom = root.join("games/g.cue");
        let (parcel, places) = pack(&host, &settings, [&rom, &rom], None, "segacd", "genesis_plus_gx", None, &progress).unwrap();
        assert_eq!(parcel.parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["g.cue", "g 1.bin", "g 2.bin", "bios_CD_U.bin"]);
        assert_eq!(Parcel::read(&serde_json::from_str(&parcel.json().to_string()).unwrap()), Some(parcel.clone()));
        // This one has another second track.
        let game = other_root.join("mine/other name.cue");
        write(&game, &std::fs::read(&rom).unwrap());
        write(&other_root.join("mine/g 1.bin"), b"one");
        write(&other_root.join("mine/g 2.bin"), b"TWO");
        let found = find(&parcel, std::slice::from_ref(&game), &guest, &progress);
        assert_eq!(found, [Some(game.clone()), Some(other_root.join("mine/g 1.bin")), None, None]);
        let session = other_root.join("session");
        let all: Vec<PathBuf> = found.into_iter().zip(&parcel.parts).zip(&places).map(|((f, part), from)| f.unwrap_or_else(|| {
            write(&place(&session, part), &std::fs::read(from).unwrap());
            place(&session, part)
        })).collect();
        let ready = assemble(&session, &parcel, &all, &guest).unwrap();
        assert_eq!((ready.game.as_path(), std::fs::read(ready.game.with_file_name("g 1.bin")).unwrap(), std::fs::read(ready.game.with_file_name("g 2.bin")).unwrap()), (session.join("game/g.cue").as_path(), b"one".to_vec(), b"two".to_vec()));
        let system = ready.system.unwrap();
        assert_eq!((std::fs::read(system.join("bios_CD_U.bin")).unwrap(), std::fs::read(system.join("sub/else")).unwrap()), (b"their bios".to_vec(), b"x".to_vec()));
        assert!(!system.join("bios_CD_J.bin").exists(), "the host does not have it");
        assert_eq!(std::fs::read(guest.system.join("bios_CD_U.bin")).unwrap(), b"my bios");
        for r in [root, other_root] {
            std::fs::remove_dir_all(r).unwrap();
        }
    }

    #[test]
    fn packed_or_not_is_the_same() {
        let (root, dirs) = crate::warm::tests::dirs("parcel-zip");
        let (zip, plain) = (root.join("a/g.zip"), root.join("b/x.nes"));
        write(&plain, b"a game");
        std::fs::create_dir_all(zip.parent().unwrap()).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        z.start_file("g.nes", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, b"a game").unwrap();
        z.finish().unwrap();
        for (host, guest) in [(&zip, &plain), (&plain, &zip)] {
            let progress = Progress::default();
            let (parcel, _) = pack(&dirs, &Settings::new(dirs.settings.clone()), [host, host], None, "nes", "fceumm", None, &progress).unwrap();
            assert_eq!(find(&parcel, &[root.join("none"), guest.clone()], &dirs, &progress), [Some(guest.clone())]);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
