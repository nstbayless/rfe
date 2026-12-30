//! What rfe knows of libretro's cores, where they are kept, and downloading them from RetroArch's
//! build server. Which there are: see `catalog`.
use crate::catalog::NOTES;
pub use crate::catalog::{by_id, for_system, CoreInfo};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::LazyLock;

/// How a core reads discs through libretro's file system, so that they can be streamed
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Streams {
    Always,
    /// Only if the path has a scheme
    WithScheme,
}

/// None: not at all, or it is not known to work.
pub fn streams(core: &str) -> Option<Streams> {
    match NOTES["streams"][core].as_str()? {
        "always" => Some(Streams::Always),
        "with scheme" => Some(Streams::WithScheme),
        "android" => cfg!(target_os = "android").then_some(Streams::Always),
        _ => None,
    }
}

/// Err: no core starts files of this kind, though they are games. There are few of them, see notes.json; what
/// else a core does not list, it may still start.
pub fn can_start(system: &str, game: &Path) -> Result<(), String> {
    let ext = game.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let listed = NOTES["not started"][system].as_array().is_some_and(|l| l.iter().any(|e| *e == ext));
    if listed && !for_system(system).iter().any(|c| c.starts.split('|').any(|e| e == ext)) {
        return Err(t!("No core that can launch this file type (.{ext})", ext));
    }
    Ok(())
}

/// The core that plays a game, of those that are `there`: its own, else the one last used for its
/// system, else the recommended one
pub fn for_game(settings: &crate::settings::Settings, system: &str, key: &str, there: impl Fn(&CoreInfo) -> bool) -> Option<&'static CoreInfo> {
    let known = for_system(system);
    let named = |id: Option<String>| known.iter().find(|c| id.as_deref() == Some(c.id) && there(c));
    named(settings.of_game(key, "core")).or_else(|| named(settings.last_core(system))).or_else(|| known.iter().find(|c| there(c)))
}

/// Files of which one is enough, with what they are. A name ending in "/" is a folder that must
/// have something in it.
pub type Bios = &'static [(&'static str, &'static str)];

/// What a core has to do with BIOS files, for one console
#[derive(Clone, Copy, Default)]
struct Files {
    needed: &'static [Bios],
    useful: &'static [Bios],
    optional: &'static [Bios],
    only_discs: bool,
}

/// What notes.json says of these, in the user's language: `text::of`
#[allow(dead_code)]
const KINDS_OF_BIOS: [&str; 11] = [
    mark!("US"), mark!("Europe"), mark!("Japan"), mark!("US and Europe"), mark!("most games"), mark!("Lynx boot image"), mark!("from a PSP"), mark!("from a PS3"),
    mark!("any PlayStation 2 BIOS"), mark!("MCPX boot ROM"), mark!("flash BIOS"),
];

/// By console and core
static BIOS: LazyLock<HashMap<(&str, &str), Files>> = LazyLock::new(|| {
    let list = |all: &'static Value| -> &'static [Bios] {
        let file = |f: &'static Value| (f[0].as_str().unwrap_or_default(), f[1].as_str().unwrap_or_default());
        let groups: Vec<Bios> = all.as_array().into_iter().flatten().map(|g| &*g.as_array().into_iter().flatten().map(file).collect::<Vec<_>>().leak()).collect();
        groups.leak()
    };
    let cores = NOTES["bios"].as_object().into_iter().flatten().flat_map(|(system, cores)| cores.as_object().into_iter().flatten().map(move |(core, f)| (system, core, f)));
    cores.map(|(system, core, f)| ((system.as_str(), core.as_str()), Files { needed: list(&f["needed"]), useful: list(&f["useful"]), optional: list(&f["optional"]), only_discs: f["only discs"] == true })).collect()
});

/// What rfe knows of it, or else what libretro says
fn files(core: &str, system: &str) -> Files {
    BIOS.get(&(system, core)).or_else(|| BIOS.get(&(system, "*"))).copied()
        .or_else(|| by_id(core).map(|c| Files { needed: c.needed, optional: c.optional, ..Default::default() })).unwrap_or_default()
}

/// What a core cannot do without
pub fn bios(core: &str, system: &str, rom: &Path) -> &'static [Bios] {
    let disc = || rom.extension().is_some_and(|e| ["cue", "chd", "ccd", "toc", "iso", "m3u"].iter().any(|d| e.eq_ignore_ascii_case(d)));
    let files = files(core, system);
    if files.only_discs && !disc() { &[] } else { files.needed }
}

/// What a core runs better with. Without them it has its own replacement (HLE).
pub fn useful_bios(core: &str, system: &str) -> &'static [Bios] {
    files(core, system).useful
}

/// What a core uses if it is there, but games play the same without it: the console's own first screen, for
/// one. rfe says whether it is there, and does not look for it among the games.
pub fn spare_bios(core: &str, system: &str) -> &'static [Bios] {
    files(core, system).optional
}

/// $XDG_CONFIG_HOME/rfe and its folders.
#[derive(Clone)]
pub struct Dirs {
    pub cores: PathBuf,
    /// BIOS files.
    pub system: PathBuf,
    pub saves: PathBuf,
    pub secrets: PathBuf,
    pub layouts: PathBuf,
    /// The player's own, see `mappings`
    pub mappings: PathBuf,
    pub settings: PathBuf,
    /// Save states
    pub states: PathBuf,
    /// The user's own
    pub shaders: PathBuf,
    pub cache: PathBuf,
    /// Games from servers that the user wants to keep, see `warm`
    pub kept: PathBuf,
    /// The user's romhacks, see `hacks`
    pub hacks: PathBuf,
    /// See `manuals`
    pub manuals: PathBuf,
}

impl Dirs {
    pub fn from_env() -> Result<Dirs, String> {
        let config = xdg("XDG_CONFIG_HOME", ".config")?;
        Ok(Dirs {
            cores: config.join("cores"),
            system: config.join("system"),
            saves: config.join("saves"),
            secrets: config.join("secrets.json"),
            layouts: config.join("layouts.json"),
            mappings: config.join("mappings.json"),
            settings: config.join("settings.json"),
            states: config.join("states"),
            shaders: config.join("shaders"),
            cache: xdg("XDG_CACHE_HOME", ".cache")?,
            kept: xdg("XDG_DATA_HOME", ".local/share")?.join("kept"),
            hacks: xdg("XDG_DATA_HOME", ".local/share")?.join("hacks"),
            manuals: xdg("XDG_DATA_HOME", ".local/share")?.join("manuals"),
        })
    }

    pub fn core_path(&self, core: &CoreInfo) -> PathBuf {
        self.cores.join(format!("{}_libretro.so", core.id))
    }

    pub fn missing_bios(&self, core: &CoreInfo, system: &str, rom: &Path) -> Vec<Bios> {
        let there = |name: &str| {
            let path = self.system.join(name);
            if name.ends_with('/') { path.read_dir().is_ok_and(|mut d| d.next().is_some()) } else { path.is_file() }
        };
        bios(core.id, system, rom).iter().filter(|files| !files.iter().any(|f| there(f.0))).copied().collect()
    }

    pub fn create(&self) -> std::io::Result<()> {
        [&self.cores, &self.system, &self.saves, &self.states, &self.shaders, &self.hacks].into_iter().try_for_each(std::fs::create_dir_all)
    }
}

/// rfe's program, for processes of its own that do something beside it: with the same arguments as rfe.
pub fn program() -> std::io::Result<PathBuf> {
    #[cfg(target_os = "android")]
    return crate::android::helper_program();
    #[cfg(not(target_os = "android"))]
    std::env::current_exe()
}

/// What rfe was called at first. Its folders still have that name where it was used then.
const FORMER: &str = "zanzodo";

/// Renames the folders from then, and what refers to them.
pub fn take_over() -> Result<(), String> {
    let mut moved = Vec::new();
    for (var, fallback) in [("XDG_CONFIG_HOME", ".config"), ("XDG_CACHE_HOME", ".cache"), ("XDG_DATA_HOME", ".local/share")] {
        let new = xdg(var, fallback)?;
        let old = new.with_file_name(FORMER);
        if old.is_dir() && !new.exists() {
            std::fs::rename(&old, &new).map_err(|e| format!("{}: {e}", old.display()))?;
            moved.push((old, new));
        }
    }
    for (_, folder) in &moved {
        refer(folder, &moved);
    }
    Ok(())
}

/// Links and settings (also those of cores) with a whole path in them
fn refer(folder: &Path, moved: &[(PathBuf, PathBuf)]) {
    const TEXTS: [&str; 5] = ["json", "ini", "cfg", "opt", "toml"];
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, Ok(kind)) = (entry.path(), entry.file_type()) else { continue };
        if kind.is_symlink() {
            let Ok(target) = std::fs::read_link(&path) else { continue };
            if let Some(new) = moved.iter().find_map(|(old, new)| Some(new.join(target.strip_prefix(old).ok()?))) {
                let _ = std::fs::remove_file(&path).and_then(|()| std::os::unix::fs::symlink(new, &path));
            }
        } else if kind.is_dir() {
            refer(&path, moved);
        } else if path.extension().is_some_and(|e| TEXTS.iter().any(|t| e == *t)) {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let new = moved.iter().fold(text.clone(), |t, (old, new)| t.replace(&format!("{}/", old.display()), &format!("{}/", new.display())));
            if new != text {
                let mode = entry.metadata().map(|m| m.permissions());
                let done = write_atomic(&path, new.as_bytes()).and_then(|()| mode.and_then(|m| std::fs::set_permissions(&path, m)));
                if let Err(e) = done {
                    eprintln!("rfe: {}: {e}", path.display());
                }
            }
        }
    }
}

fn xdg(var: &str, fallback: &str) -> Result<PathBuf, String> {
    // The specification says to ignore relative paths.
    let base = std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)));
    Ok(base.ok_or_else(|| t!("neither {var} nor HOME is set", var))?.join("rfe"))
}

/// Shared between the download thread and the window.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    /// 0 while unknown.
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

/// For requests to websites
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(20)))
        .timeout_recv_response(Some(std::time::Duration::from_secs(30)))
        .tls_config(ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build().into()
}

/// All of the answer, of `limit` bytes at most
pub fn receive(mut response: ureq::http::Response<ureq::Body>, progress: &Progress, limit: u64) -> Result<Vec<u8>, String> {
    let length = response.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok());
    progress.total.store(length.unwrap_or(0), Relaxed);
    let mut data = Vec::new();
    let mut reader = response.body_mut().with_config().limit(limit).reader();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        if progress.cancel.load(Relaxed) {
            return Err(t!("cancelled").into());
        }
        let n = reader.read(&mut buf).map_err(|e| t!("download: {e}", e))?;
        if n == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&buf[..n]);
        progress.done.store(data.len() as u64, Relaxed);
    }
}

/// What libretro says about the version of a core that is on its server now, see `netplay::versions`
pub fn signature(core: &str) -> Result<Vec<u8>, String> {
    let file = format!("{}.sig", by_id(core).map_or(core, |c| c.file));
    let response = agent().get(format!("{}/{file}", crate::catalog::server()?)).call().map_err(|e| format!("{file}: {e}"))?;
    receive(response, &Progress::default(), 1 << 16)
}

/// Downloads, checks and installs a core. The file only appears under its name when complete.
pub fn download(core: &CoreInfo, dest: &Path, progress: &Progress) -> Result<(), String> {
    let (server, name) = (crate::catalog::server()?, core.file);
    let file = format!("{name}.zip");
    let response = match agent().get(format!("{server}/{file}")).call() {
        Err(ureq::Error::StatusCode(404)) => return Err(t!("{file} not found on server", file)),
        result => result.map_err(|e| format!("{file}: {e}"))?,
    };
    let packed = receive(response, progress, 2 << 30)?;

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(packed)).map_err(|e| format!("{file}: {e}"))?;
    let mut member = archive.by_name(name).map_err(|e| format!("{file}: {e}"))?;
    let mut library = Vec::new();
    // This checks the CRC32 in the archive. The one in the server's index (.index-extended) is not always that
    // of the core it has.
    member.read_to_end(&mut library).map_err(|e| format!("{file}: {e}"))?;
    // libretro signs its Android cores, and RetroArch for Android runs no other from its server. Kept
    // read-only, as Android wants of code that is loaded.
    #[cfg(target_os = "android")]
    {
        let sig = format!("{name}.sig");
        let response = agent().get(format!("{server}/{sig}")).call().map_err(|e| format!("{sig}: {e}"))?;
        crate::coresig::check(name, &library, &receive(response, &Progress::default(), 1 << 16)?)?;
        write_atomic_as(dest, &library, 0o444).map_err(|e| format!("{}: {e}", dest.display()))
    }
    #[cfg(not(target_os = "android"))]
    write_atomic(dest, &library).map_err(|e| format!("{}: {e}", dest.display()))
}

/// What a core needs besides itself and does not come with: an archive on the server, and the last of its files, which
/// is there if all of them are. Without them Dolphin has neither fonts nor what it knows about single games.
const SUPPORT: &[(&str, &str, &str)] = &[("dolphin", "Dolphin.zip", "dolphin-emu/Sys/codehandler.bin"), ("ppsspp", "PPSSPP.zip", "PPSSPP/ppge_atlas.zim")];

pub fn lacks_support(dirs: &Dirs, core: &str) -> bool {
    SUPPORT.iter().any(|s| s.0 == core && !dirs.system.join(s.2).is_file())
}

pub fn download_support(system: &Path, core: &str, progress: &Progress) -> Result<(), String> {
    let Some((_, file, last)) = SUPPORT.iter().find(|s| s.0 == core) else { return Ok(()) };
    let response = agent().get(format!("https://buildbot.libretro.com/assets/system/{file}")).call().map_err(|e| format!("{file}: {e}"))?;
    unpack_support(system, receive(response, progress, 256 << 20)?, last, progress).map_err(|e| format!("{file}: {e}"))
}

/// Files that are there already stay as they are.
fn unpack_support(system: &Path, packed: Vec<u8>, last: &str, progress: &Progress) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(packed)).map_err(|e| e.to_string())?;
    let folder = Path::new(last).iter().next().unwrap_or_default();
    let mut end = None;
    for i in 0..archive.len() {
        if progress.cancel.load(Relaxed) {
            return Err(t!("cancelled").into());
        }
        let mut member = archive.by_index(i).map_err(|e| e.to_string())?;
        // Nothing gets outside of its folder.
        let Some(name) = member.enclosed_name().filter(|n| n.starts_with(folder) && member.is_file()) else { continue };
        let to = system.join(&name);
        let is_last = name == Path::new(last);
        if to.exists() && !is_last {
            continue;
        }
        let mut data = Vec::new();
        (&mut member).take(256 << 20).read_to_end(&mut data).map_err(|e| e.to_string())?;
        if is_last {
            end = Some((to, data));
            continue;
        }
        let failed = |e: std::io::Error| format!("{}: {e}", to.display());
        std::fs::create_dir_all(to.parent().unwrap_or(system)).map_err(failed)?;
        // One that is only partly there must not count.
        let result = std::fs::write(&to, &data);
        if result.is_err() {
            let _ = std::fs::remove_file(&to);
        }
        result.map_err(failed)?;
    }
    let (to, data) = end.ok_or_else(|| format!("{last}?"))?;
    std::fs::create_dir_all(to.parent().unwrap_or(system)).and_then(|()| write_atomic(&to, &data)).map_err(|e| format!("{}: {e}", to.display()))
}

pub fn write_atomic(dest: &Path, data: &[u8]) -> std::io::Result<()> {
    write_atomic_as(dest, data, 0o644)
}

pub fn write_atomic_as(dest: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let result = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(mode).open(&part)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?; // it may have been left over
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&part, dest)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_files() {
        let system = std::env::temp_dir().join(format!("rfe-support-{}", std::process::id()));
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for name in ["A/last", "A/b/c", "A/mine", "../out", "other/x"] {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(name.as_bytes()).unwrap();
        }
        let packed = z.finish().unwrap().into_inner();
        std::fs::create_dir_all(system.join("A")).unwrap();
        std::fs::write(system.join("A/mine"), "mine").unwrap();
        unpack_support(&system, packed.clone(), "A/last", &Progress::default()).unwrap();
        let read = |name: &str| std::fs::read_to_string(system.join(name)).ok();
        assert_eq!((read("A/last"), read("A/b/c"), read("A/mine")), (Some("A/last".into()), Some("A/b/c".into()), Some("mine".into())));
        assert!(read("../out").is_none() && read("other/x").is_none());
        assert!(unpack_support(&system, packed, "A/none", &Progress::default()).is_err());
        std::fs::remove_dir_all(&system).unwrap();
    }

    #[test]
    fn core_of_a_game() {
        let s = crate::settings::Settings::new(std::env::temp_dir().join(format!("rfe-cores-{}", std::process::id())));
        let core = |game: &str, there: &[&str]| for_game(&s, "nes", game, |c| there.contains(&c.id)).map(|c| c.id);
        let all = ["mesen", "fceumm", "nestopia"];
        assert_eq!((core("a", &all), core("a", &["nestopia"]), core("a", &[])), (Some("mesen"), Some("nestopia"), None));
        s.started_with("nes", "a", "fceumm").unwrap();
        assert_eq!((core("a", &all), core("b", &all)), (Some("fceumm"), Some("fceumm")));
        // The first keeps its own.
        s.started_with("nes", "b", "nestopia").unwrap();
        assert_eq!((core("a", &all), core("b", &all), core("c", &all)), (Some("fceumm"), Some("nestopia"), Some("nestopia")));
        assert_eq!((core("a", &["mesen", "nestopia"]), core("c", &["mesen"])), (Some("nestopia"), Some("mesen")));
        // Set by hand, but not started yet
        s.set_of_game("c", "core", Some("mesen")).unwrap();
        assert_eq!((core("c", &all), core("d", &all)), (Some("mesen"), Some("nestopia")));
        assert_eq!(for_game(&s, "gb", "e", |_| true).map(|c| c.id), Some("sameboy"));
        std::fs::remove_file(&s.path).unwrap();
    }

    #[test]
    fn every_detectable_system_has_a_core() {
        for s in gamechecker::systems::SYSTEMS.iter() {
            assert!(!for_system(&s.id).is_empty(), "{}", s.id);
        }
    }

    #[test]
    fn files_that_no_core_starts() {
        assert!(can_start("3ds", Path::new("a.CIA")).is_err());
        assert!([("3ds", "a.3ds"), ("3ds", "a.cia.cci"), ("nes", "a.nes"), ("wii", "a.wad")].iter().all(|(s, f)| can_start(s, Path::new(f)).is_ok()));
    }

    #[test]
    fn notes_are_right() {
        let there = |system: &str, core: &str| core == "*" || for_system(system).iter().any(|c| c.id == core);
        for (system, core) in BIOS.keys() {
            assert!(there(system, core), "{system} {core}");
        }
        for (core, how) in NOTES["streams"].as_object().unwrap() {
            assert!(by_id(core).is_some() && (streams(core).is_some() || how == "android"), "{core}");
        }
        assert!(BIOS.values().flat_map(|f| f.needed.iter().chain(f.useful).chain(f.optional)).all(|g| !g.is_empty() && g.iter().all(|f| !f.0.is_empty())));
        // Those that rfe says nothing about: as libretro does
        assert_eq!(bios("yabasanshiro", "saturn", Path::new("a.cue")).len(), by_id("yabasanshiro").unwrap().needed.len());
    }

    #[test]
    fn bios_files() {
        let system = std::env::temp_dir().join(format!("rfe-bios-files-{}", std::process::id()));
        let dirs = Dirs { cores: PathBuf::new(), system: system.clone(), saves: PathBuf::new(), secrets: PathBuf::new(), layouts: PathBuf::new(), mappings: PathBuf::new(), settings: PathBuf::new(), states: PathBuf::new(), shaders: PathBuf::new(), cache: PathBuf::new(), kept: PathBuf::new(), hacks: PathBuf::new(), manuals: PathBuf::new() };
        let missing = |system: &str, core: &str, rom: &str| dirs.missing_bios(by_id(core).unwrap(), system, Path::new(rom)).len();
        std::fs::create_dir_all(system.join("pcsx2/bios")).unwrap();
        assert_eq!((missing("psx", "pcsx_rearmed", "a.cue"), missing("psx", "swanstation", "a.cue")), (0, 1));
        assert_eq!((missing("pce", "mednafen_pce", "a.pce"), missing("pce", "mednafen_pce", "a.CUE")), (0, 1));
        assert_eq!((missing("ps2", "pcsx2", "a.iso"), missing("xbox", "xemu", "a.iso")), (1, 2));
        // One region's is enough.
        std::fs::write(system.join("scph5502.bin"), "").unwrap();
        std::fs::write(system.join("pcsx2/bios/any.bin"), "").unwrap();
        assert_eq!((missing("psx", "swanstation", "a.cue"), missing("ps2", "pcsx2", "a.iso")), (0, 0));
        std::fs::remove_dir_all(system).unwrap();
    }

    #[test]
    fn former_folders() {
        let root = std::env::temp_dir().join(format!("rfe-former-{}", std::process::id()));
        let (old, new) = (root.join("config/zanzodo"), root.join("config/rfe"));
        let moved = [(old.clone(), new.clone()), (root.join("data/zanzodo"), root.join("data/rfe"))];
        std::fs::create_dir_all(new.join("system")).unwrap();
        std::fs::write(new.join("system/a.ini"), format!("Path = {}/saves/x\nOther = {}-old/y\n", old.display(), old.display())).unwrap();
        std::fs::write(new.join("system/b.bin"), format!("{}/saves", old.display())).unwrap();
        std::os::unix::fs::symlink(root.join("data/zanzodo/kept/bios.bin"), new.join("system/bios.bin")).unwrap();
        refer(&new, &moved);
        assert_eq!(std::fs::read_to_string(new.join("system/a.ini")).unwrap(), format!("Path = {}/saves/x\nOther = {}-old/y\n", new.display(), old.display()));
        assert_eq!(std::fs::read_to_string(new.join("system/b.bin")).unwrap(), format!("{}/saves", old.display()));
        assert_eq!(std::fs::read_link(new.join("system/bios.bin")).unwrap(), root.join("data/rfe/kept/bios.bin"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
