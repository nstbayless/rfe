//! Which libretro cores play a system, where they are kept, and downloading them from
//! RetroArch's build server.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::LazyLock;

pub struct CoreInfo {
    /// File name without "_libretro.so".
    pub id: &'static str,
    pub name: &'static str,
}

const fn c(id: &'static str, name: &'static str) -> CoreInfo {
    CoreInfo { id, name }
}

/// What libretro says of a core. It is in English only.
pub fn about(core: &str) -> &'static str {
    static ALL: LazyLock<HashMap<String, String>> = LazyLock::new(|| serde_json::from_str(include_str!("../assets/cores/descriptions.json")).expect("it is checked by a test"));
    ALL.get(core).map_or("", String::as_str)
}

/// Recommended core first. Cores that run without BIOS files are preferred.
pub fn for_system(system: &str) -> &'static [CoreInfo] {
    const GPGX: CoreInfo = c("genesis_plus_gx", "Genesis Plus GX");
    const PICO: CoreInfo = c("picodrive", "PicoDrive");
    match system {
        "nes" => const { &[c("mesen", "Mesen"), c("fceumm", "FCEUmm"), c("nestopia", "Nestopia UE")] },
        "fds" => const { &[c("fceumm", "FCEUmm"), c("mesen", "Mesen"), c("nestopia", "Nestopia UE")] },
        "gb" => const { &[c("gambatte", "Gambatte"), c("sameboy", "SameBoy"), c("mgba", "mGBA")] },
        "gba" => const { &[c("mgba", "mGBA"), c("vbam", "VBA-M"), c("gpsp", "gpSP")] },
        "nds" => const { &[c("melondsds", "melonDS DS"), c("desmume", "DeSmuME")] },
        "snes" => const { &[c("snes9x", "Snes9x"), c("bsnes", "bsnes"), c("mesen-s", "Mesen-S")] },
        "n64" => const { &[c("mupen64plus_next", "Mupen64Plus-Next"), c("parallel_n64", "ParaLLEl N64")] },
        "vb" => const { &[c("mednafen_vb", "Beetle VB")] },
        "pokemini" => const { &[c("pokemini", "PokeMini")] },
        "gc" | "wii" => const { &[c("dolphin", "Dolphin")] },
        "3ds" => const { &[c("azahar", "Azahar"), c("citra", "Citra")] },
        "xbox" => const { &[c("xemu", "xemu")] },
        "32x" => const { &[PICO] },
        "megadrive" => const { &[GPGX, PICO, c("blastem", "BlastEm")] },
        "sms" | "gg" => const { &[GPGX, c("gearsystem", "Gearsystem"), c("smsplus", "SMS Plus GX")] },
        "sg1000" => const { &[GPGX, c("gearsystem", "Gearsystem")] },
        "segacd" => const { &[c("genesis_plus_gx", "Genesis Plus GX"), c("picodrive", "PicoDrive")] },
        "a2600" => const { &[c("stella", "Stella"), c("stella2014", "Stella 2014")] },
        "a7800" => const { &[c("prosystem", "ProSystem")] },
        "lynx" => const { &[c("handy", "Handy"), c("mednafen_lynx", "Beetle Lynx")] },
        "jaguar" => const { &[c("virtualjaguar", "Virtual Jaguar")] },
        "ws" => const { &[c("mednafen_wswan", "Beetle Cygne")] },
        "ngp" => const { &[c("mednafen_ngp", "Beetle NeoPop"), c("race", "RACE")] },
        "pce" => const { &[c("mednafen_pce", "Beetle PCE"), c("mednafen_pce_fast", "Beetle PCE Fast")] },
        "psx" => const { &[c("pcsx_rearmed", "PCSX ReARMed"), c("swanstation", "SwanStation"), c("mednafen_psx_hw", "Beetle PSX HW")] },
        "ps2" => const { &[c("pcsx2", "LRPS2"), c("play", "Play!")] },
        "psp" => const { &[c("ppsspp", "PPSSPP")] },
        "saturn" => const { &[c("mednafen_saturn", "Beetle Saturn"), c("yabause", "Yabause"), c("kronos", "Kronos")] },
        "dreamcast" => const { &[c("flycast", "Flycast")] },
        "3do" => const { &[c("opera", "Opera")] },
        "arcade" => const { &[c("fbneo", "FinalBurn Neo"), c("mame2003_plus", "MAME 2003-Plus"), c("mame", "MAME")] },
        _ => &[],
    }
}

pub fn by_id(id: &str) -> Option<&'static CoreInfo> {
    gamechecker::systems::SYSTEMS.iter().find_map(|s| for_system(&s.id).iter().find(|c| c.id == id))
}

/// How a core reads discs through libretro's file system, so that they can be streamed
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Streams {
    Always,
    /// Only if the path has a scheme
    WithScheme,
}

/// None: not at all, or it is not known to work.
pub fn streams(core: &str) -> Option<Streams> {
    match core {
        "dolphin" | "genesis_plus_gx" | "picodrive" | "flycast" | "mednafen_pce" | "mednafen_pce_fast" | "pcsx_rearmed" | "ppsspp" | "opera" => Some(Streams::Always),
        "mednafen_saturn" | "mednafen_psx_hw" | "swanstation" | "pcsx2" => Some(Streams::WithScheme),
        _ => None,
    }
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

/// What a core cannot do without, under the names RetroArch's core information gives. (That also
/// says which are optional, but not reliably.)
pub fn bios(core: &str, system: &str, rom: &Path) -> &'static [Bios] {
    const FDS: &[Bios] = &[&[("disksys.rom", "Famicom Disk System")]];
    const SEGA_CD: &[Bios] = &[&[("bios_CD_U.bin", mark!("US")), ("bios_CD_E.bin", mark!("Europe")), ("bios_CD_J.bin", mark!("Japan"))]];
    const PC_ENGINE_CD: &[Bios] = &[&[("syscard3.pce", mark!("most games")), ("syscard2.pce", ""), ("syscard1.pce", ""), ("gexpress.pce", "Game Express")]];
    const LYNX: &[Bios] = &[&[("lynxboot.img", mark!("Lynx boot image"))]];
    const PLAYSTATION: &[Bios] = &[&[
        ("scph5501.bin", mark!("US")), ("scph5502.bin", mark!("Europe")), ("scph5500.bin", mark!("Japan")), ("psxonpsp660.bin", mark!("from a PSP")), ("ps1_rom.bin", mark!("from a PS3")),
    ]];
    const BEETLE_PLAYSTATION: &[Bios] = &[&[
        ("scph5501.bin", mark!("US")), ("scph5502.bin", mark!("Europe")), ("scph5500.bin", mark!("Japan")), ("psxonpsp660.bin", mark!("from a PSP")), ("ps1_rom.bin", mark!("from a PS3")),
        ("openbios.bin", "OpenBIOS"),
    ]];
    const PLAYSTATION_2: &[Bios] = &[&[("pcsx2/bios/", mark!("any PlayStation 2 BIOS"))]];
    const SATURN: &[Bios] = &[&[("mpr-17933.bin", mark!("US and Europe")), ("sega_101.bin", mark!("Japan"))]];
    const KRONOS: &[Bios] = &[&[("mpr-17933.bin", mark!("US and Europe")), ("sega_101.bin", mark!("Japan")), ("saturn_bios.bin", "")]];
    const OPERA: &[Bios] = &[&[
        ("panafz10.bin", "Panasonic FZ-10"), ("panafz1.bin", "Panasonic FZ-1"), ("goldstar.bin", "Goldstar"), ("sanyotry.bin", "Sanyo"), ("panafz1j.bin", mark!("Japan")),
        ("panafz10-norsa.bin", ""), ("panafz10e-anvil.bin", ""), ("panafz10e-anvil-norsa.bin", ""), ("panafz1j-norsa.bin", ""),
    ]];
    const XBOX: &[Bios] = &[&[("xemu/mcpx_1.0.bin", mark!("MCPX boot ROM"))], &[("xemu/Complex_4627v1.03.bin", mark!("flash BIOS"))]];
    let disc = || rom.extension().is_some_and(|e| ["cue", "chd", "ccd", "toc", "iso", "m3u"].iter().any(|d| e.eq_ignore_ascii_case(d)));
    match (system, core) {
        ("fds", _) => FDS,
        ("segacd", _) => SEGA_CD,
        ("pce", _) if disc() => PC_ENGINE_CD,
        ("lynx", "mednafen_lynx") => LYNX,
        ("psx", "swanstation") => PLAYSTATION,
        ("psx", "mednafen_psx_hw") => BEETLE_PLAYSTATION,
        ("ps2", "pcsx2") => PLAYSTATION_2,
        ("saturn", "mednafen_saturn") => SATURN,
        // It says that its replacement for one is not to be used any more.
        ("saturn", "kronos") => KRONOS,
        ("3do", _) => OPERA,
        ("xbox", _) => XBOX,
        _ => &[],
    }
}

/// What a core runs better with. Without them it has its own replacement (HLE).
pub fn useful_bios(core: &str, system: &str) -> &'static [Bios] {
    const PLAYSTATION: &[Bios] = &[&[("scph5501.bin", "US"), ("scph5502.bin", "Europe"), ("scph5500.bin", "Japan"), ("psxonpsp660.bin", ""), ("ps1_rom.bin", "")]];
    match (system, core) {
        ("psx", "pcsx_rearmed") => PLAYSTATION,
        ("pokemini", "pokemini") => &[&[("bios.min", "")]],
        ("gba", "mgba" | "vbam" | "gpsp") => &[&[("gba_bios.bin", "")]],
        ("lynx", "handy") => &[&[("lynxboot.img", "")]],
        ("saturn", "yabause") => &[&[("saturn_bios.bin", "")]],
        ("dreamcast", "flycast") => &[&[("dc/dc_boot.bin", "")]],
        _ => &[],
    }
}

/// What a core uses if it is there, but games play the same without it: the console's own first screen, for
/// one. rfe says whether it is there, and does not look for it among the games.
pub fn spare_bios(core: &str, system: &str) -> &'static [Bios] {
    match (system, core) {
        ("gb", "gambatte" | "mgba") => &[&[("gb_bios.bin", "")], &[("gbc_bios.bin", "")]],
        ("gb", "sameboy") => &[&[("dmg_boot.bin", "")], &[("cgb_boot.bin", "")]],
        ("nds", "melondsds" | "desmume") => &[&[("bios7.bin", "")], &[("bios9.bin", "")], &[("firmware.bin", "")]],
        ("gc", "dolphin") => &[&[("dolphin-emu/Sys/GC/USA/IPL.bin", "")], &[("dolphin-emu/Sys/GC/EUR/IPL.bin", "")], &[("dolphin-emu/Sys/GC/JAP/IPL.bin", "")]],
        ("megadrive", "genesis_plus_gx" | "blastem") => &[&[("bios_MD.bin", "")]],
        ("sms", "genesis_plus_gx") => &[&[("bios_U.sms", "")], &[("bios_E.sms", "")], &[("bios_J.sms", "")]],
        ("sms", "gearsystem" | "smsplus") => &[&[("bios.sms", "")]],
        ("gg", "genesis_plus_gx" | "gearsystem") => &[&[("bios.gg", "")]],
        ("a7800", "prosystem") => &[&[("7800 BIOS (U).rom", "")]],
        _ => &[],
    }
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

/// RetroArch's DEFAULT_BUILDBOT_SERVER_URL, by architecture.
fn server() -> Result<String, String> {
    let arch = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("android", "aarch64") => return Ok("https://buildbot.libretro.com/nightly/android/latest/arm64-v8a".into()),
        ("android", "x86_64") => return Ok("https://buildbot.libretro.com/nightly/android/latest/x86_64".into()),
        ("linux", "x86_64") => "x86_64",
        ("linux", "x86") => "x86",
        ("linux", "aarch64") => "aarch64",
        ("linux", "arm") => "armhf",
        (os, arch) => return Err(t!("no cores available for {os} {arch}", os, arch)),
    };
    Ok(format!("https://buildbot.libretro.com/nightly/linux/{arch}/latest"))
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
    let file = format!("{}.sig", server_name(core));
    let response = agent().get(format!("{}/{file}", server()?)).call().map_err(|e| format!("{file}: {e}"))?;
    receive(response, &Progress::default(), 1 << 16)
}

/// What a core's file is called on the server. Android's have another name there, which their signatures name too.
fn server_name(core: &str) -> String {
    format!("{core}_libretro{}.so", if cfg!(target_os = "android") { "_android" } else { "" })
}

/// Downloads, checks and installs a core. The file only appears under its name when complete.
pub fn download(core: &CoreInfo, dest: &Path, progress: &Progress) -> Result<(), String> {
    let server = server()?;
    let name = server_name(core.id);
    let file = format!("{name}.zip");
    let response = match agent().get(format!("{server}/{file}")).call() {
        Err(ureq::Error::StatusCode(404)) => return Err(t!("{file} not found on server", file)),
        result => result.map_err(|e| format!("{file}: {e}"))?,
    };
    let packed = receive(response, progress, 2 << 30)?;

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(packed)).map_err(|e| format!("{file}: {e}"))?;
    let mut member = archive.by_name(&name).map_err(|e| format!("{file}: {e}"))?;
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
        crate::coresig::check(&name, &library, &receive(response, &Progress::default(), 1 << 16)?)?;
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
        assert_eq!(for_game(&s, "gb", "e", |_| true).map(|c| c.id), Some("gambatte"));
        std::fs::remove_file(&s.path).unwrap();
    }

    #[test]
    fn every_detectable_system_has_a_core() {
        for s in gamechecker::systems::SYSTEMS.iter() {
            assert!(!for_system(&s.id).is_empty(), "{}", s.id);
        }
    }

    #[test]
    fn all_are_described() {
        let all = gamechecker::systems::SYSTEMS.iter().flat_map(|s| for_system(&s.id));
        assert!(all.clone().count() > 40);
        all.for_each(|c| assert!(!about(c.id).is_empty(), "{}", c.id));
    }

    #[test]
    fn bios_files() {
        let system = std::env::temp_dir().join(format!("rfe-bios-files-{}", std::process::id()));
        let dirs = Dirs { cores: PathBuf::new(), system: system.clone(), saves: PathBuf::new(), secrets: PathBuf::new(), layouts: PathBuf::new(), mappings: PathBuf::new(), settings: PathBuf::new(), states: PathBuf::new(), shaders: PathBuf::new(), cache: PathBuf::new(), kept: PathBuf::new(), hacks: PathBuf::new(), manuals: PathBuf::new() };
        let missing = |system: &str, core: usize, rom: &str| dirs.missing_bios(&for_system(system)[core], system, Path::new(rom)).len();
        std::fs::create_dir_all(system.join("pcsx2/bios")).unwrap();
        assert_eq!((missing("psx", 0, "a.cue"), missing("psx", 1, "a.cue")), (0, 1));
        assert_eq!((missing("pce", 0, "a.pce"), missing("pce", 0, "a.CUE")), (0, 1));
        assert_eq!((missing("ps2", 0, "a.iso"), missing("xbox", 0, "a.iso")), (1, 2));
        // One region's is enough.
        std::fs::write(system.join("scph5502.bin"), "").unwrap();
        std::fs::write(system.join("pcsx2/bios/any.bin"), "").unwrap();
        assert_eq!((missing("psx", 1, "a.cue"), missing("ps2", 0, "a.iso")), (0, 0));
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
