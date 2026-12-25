//! Which libretro cores play a system, where they are kept, and downloading them from
//! RetroArch's build server.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

pub struct CoreInfo {
    /// File name without "_libretro.so".
    pub id: &'static str,
    pub name: &'static str,
    /// Something to know before choosing it, e.g. BIOS files it cannot do without.
    pub note: &'static str,
}

const fn c(id: &'static str, name: &'static str, note: &'static str) -> CoreInfo {
    CoreInfo { id, name, note }
}

/// Recommended core first. Cores that run without BIOS files are preferred.
pub fn for_system(system: &str) -> &'static [CoreInfo] {
    const GPGX: CoreInfo = c("genesis_plus_gx", "Genesis Plus GX", mark!("accurate"));
    const PICO: CoreInfo = c("picodrive", "PicoDrive", mark!("fast"));
    match system {
        "nes" => const { &[c("mesen", "Mesen", mark!("accurate")), c("fceumm", "FCEUmm", mark!("fast")), c("nestopia", "Nestopia UE", mark!("accurate"))] },
        "fds" => const { &[c("fceumm", "FCEUmm", mark!("needs BIOS disksys.rom")), c("mesen", "Mesen", mark!("needs BIOS disksys.rom")), c("nestopia", "Nestopia UE", mark!("needs BIOS disksys.rom"))] },
        "gb" => const { &[c("gambatte", "Gambatte", mark!("accurate, fast")), c("sameboy", "SameBoy", mark!("very accurate")), c("mgba", "mGBA", mark!("also GBA"))] },
        "gba" => const { &[c("mgba", "mGBA", mark!("accurate")), c("vbam", "VBA-M", ""), c("gpsp", "gpSP", mark!("very fast"))] },
        "nds" => const { &[c("melondsds", "melonDS DS", mark!("accurate")), c("desmume", "DeSmuME", "")] },
        "snes" => const { &[c("snes9x", "Snes9x", mark!("accurate, fast")), c("bsnes", "bsnes", mark!("very accurate, slower")), c("mesen-s", "Mesen-S", mark!("accurate"))] },
        "n64" => const { &[c("mupen64plus_next", "Mupen64Plus-Next", ""), c("parallel_n64", "ParaLLEl N64", "")] },
        "vb" => const { &[c("mednafen_vb", "Beetle VB", "")] },
        "pokemini" => const { &[c("pokemini", "PokeMini", "")] },
        "gc" | "wii" => const { &[c("dolphin", "Dolphin", mark!("demanding (CPU)"))] },
        "3ds" => const { &[c("azahar", "Azahar", mark!("decrypted games only")), c("citra", "Citra", mark!("decrypted games only"))] },
        "xbox" => const { &[c("xemu", "xemu", mark!("needs BIOS and hard disk image"))] },
        "32x" => const { &[PICO] },
        "megadrive" => const { &[GPGX, PICO, c("blastem", "BlastEm", mark!("very accurate"))] },
        "sms" | "gg" => const { &[GPGX, c("gearsystem", "Gearsystem", mark!("accurate")), c("smsplus", "SMS Plus GX", mark!("fast"))] },
        "sg1000" => const { &[GPGX, c("gearsystem", "Gearsystem", mark!("accurate"))] },
        "segacd" => const { &[c("genesis_plus_gx", "Genesis Plus GX", mark!("needs BIOS bios_CD_U/E/J.bin")), c("picodrive", "PicoDrive", mark!("needs BIOS bios_CD_U/E/J.bin"))] },
        "a2600" => const { &[c("stella", "Stella", mark!("accurate")), c("stella2014", "Stella 2014", mark!("fast"))] },
        "a7800" => const { &[c("prosystem", "ProSystem", "")] },
        "lynx" => const { &[c("handy", "Handy", mark!("no BIOS required")), c("mednafen_lynx", "Beetle Lynx", mark!("needs BIOS lynxboot.img"))] },
        "jaguar" => const { &[c("virtualjaguar", "Virtual Jaguar", "")] },
        "ws" => const { &[c("mednafen_wswan", "Beetle Cygne", "")] },
        "ngp" => const { &[c("mednafen_ngp", "Beetle NeoPop", ""), c("race", "RACE", "")] },
        "pce" => const { &[c("mednafen_pce", "Beetle PCE", mark!("accurate; CDs need syscard3.pce")), c("mednafen_pce_fast", "Beetle PCE Fast", mark!("fast; CDs need syscard3.pce"))] },
        "psx" => const { &[c("pcsx_rearmed", "PCSX ReARMed", mark!("no BIOS required")), c("swanstation", "SwanStation", mark!("needs a BIOS such as scph5501.bin")), c("mednafen_psx_hw", "Beetle PSX HW", mark!("needs BIOS scph5500/5501/5502.bin"))] },
        "ps2" => const { &[c("pcsx2", "LRPS2", mark!("needs a BIOS in pcsx2/bios")), c("play", "Play!", mark!("no BIOS required, low compatibility"))] },
        "psp" => const { &[c("ppsspp", "PPSSPP", "")] },
        "saturn" => const { &[c("mednafen_saturn", "Beetle Saturn", mark!("accurate; needs BIOS sega_101.bin, mpr-17933.bin")), c("yabause", "Yabause", mark!("no BIOS required")), c("kronos", "Kronos", mark!("demanding (GPU)"))] },
        "dreamcast" => const { &[c("flycast", "Flycast", mark!("no BIOS required"))] },
        "3do" => const { &[c("opera", "Opera", mark!("needs BIOS panafz10.bin"))] },
        "arcade" => const { &[c("fbneo", "FinalBurn Neo", mark!("recommended")), c("mame2003_plus", "MAME 2003-Plus", mark!("MAME 0.78 romsets")), c("mame", "MAME", mark!("current romsets, very large"))] },
        _ => &[],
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
fn bios(core: &str, system: &str, rom: &Path) -> &'static [Bios] {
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
        ("3do", _) => OPERA,
        ("xbox", _) => XBOX,
        _ => &[],
    }
}

/// $XDG_CONFIG_HOME/zanzodo and its folders.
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
        [&self.cores, &self.system, &self.saves, &self.states, &self.shaders].into_iter().try_for_each(std::fs::create_dir_all)
    }
}

fn xdg(var: &str, fallback: &str) -> Result<PathBuf, String> {
    // The specification says to ignore relative paths.
    let base = std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)));
    Ok(base.ok_or_else(|| t!("neither {var} nor HOME is set", var))?.join("zanzodo"))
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
        ("linux", "x86_64") => "x86_64",
        ("linux", "x86") => "x86",
        ("linux", "aarch64") => "aarch64",
        ("linux", "arm") => "armhf",
        (os, arch) => return Err(t!("no cores available for {os} {arch}", os, arch)),
    };
    Ok(format!("https://buildbot.libretro.com/nightly/linux/{arch}/latest"))
}

/// The CRC32 of the unpacked core, from lines of "date crc file.zip".
fn crc_in_index(index: &str, file: &str) -> Option<u32> {
    index.lines().find_map(|l| {
        let mut f = l.split_whitespace();
        let (_, crc, name) = (f.next()?, f.next()?, f.next()?);
        (name == file).then(|| u32::from_str_radix(crc, 16).ok()).flatten()
    })
}

/// Downloads, checks and installs a core. The file only appears under its name when complete.
pub fn download(core: &CoreInfo, dest: &Path, progress: &Progress) -> Result<(), String> {
    let server = server()?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(20)))
        .timeout_recv_response(Some(std::time::Duration::from_secs(30)))
        .tls_config(ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build().into();
    let get = |url: &str| agent.get(url).call().map_err(|e| format!("{url}: {e}"));

    let file = format!("{}_libretro.so.zip", core.id);
    let index = get(&format!("{server}/.index-extended"))?.body_mut().read_to_string().map_err(|e| t!("core list: {e}", e))?;
    let expected = crc_in_index(&index, &file).ok_or_else(|| t!("{file} not found on server", file))?;

    let mut response = get(&format!("{server}/{file}"))?;
    let length = response.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok());
    progress.total.store(length.unwrap_or(0), Relaxed);
    let mut packed = Vec::new();
    let mut reader = response.body_mut().with_config().limit(2 << 30).reader();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        if progress.cancel.load(Relaxed) {
            return Err(t!("cancelled").into());
        }
        let n = reader.read(&mut buf).map_err(|e| t!("download: {e}", e))?;
        if n == 0 {
            break;
        }
        packed.extend_from_slice(&buf[..n]);
        progress.done.store(packed.len() as u64, Relaxed);
    }

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(packed)).map_err(|e| format!("{file}: {e}"))?;
    let mut member = archive.by_name(file.trim_end_matches(".zip")).map_err(|e| format!("{file}: {e}"))?;
    let mut library = Vec::new();
    member.read_to_end(&mut library).map_err(|e| format!("{file}: {e}"))?;
    let actual = crc32fast::hash(&library);
    if actual != expected {
        return Err(t!("{file}: checksum mismatch ({actual}, expected {expected})", file, actual = format!("{actual:08x}"), expected = format!("{expected:08x}")));
    }
    write_atomic(dest, &library).map_err(|e| format!("{}: {e}", dest.display()))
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
    fn core_of_a_game() {
        let s = crate::settings::Settings::new(std::env::temp_dir().join(format!("zanzodo-cores-{}", std::process::id())));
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
    fn bios_files() {
        let system = std::env::temp_dir().join(format!("zanzodo-bios-{}", std::process::id()));
        let dirs = Dirs { cores: PathBuf::new(), system: system.clone(), saves: PathBuf::new(), secrets: PathBuf::new(), layouts: PathBuf::new(), mappings: PathBuf::new(), settings: PathBuf::new(), states: PathBuf::new(), shaders: PathBuf::new(), cache: PathBuf::new(), kept: PathBuf::new() };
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
    fn index_lines() {
        let index = "2026-12-23 8cad5f0a a_libretro.so.zip\n2026-12-23 521e6850 b_libretro.so.zip\n";
        assert_eq!(crc_in_index(index, "b_libretro.so.zip"), Some(0x521e6850));
        assert_eq!(crc_in_index(index, "libretro.so.zip"), None);
    }
}
