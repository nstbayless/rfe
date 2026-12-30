//! Which cores there are for this kind of device, and what is said of them: from libretro's server, whose list of
//! files and .info files are kept in the cache folder. Until rfe has asked for them, those in assets/cores count. What
//! the server does not say, such as which core is recommended, is in assets/cores/notes.json.
use crate::cores::{agent, receive, write_atomic, Bios, Dirs, Progress};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

pub struct CoreInfo {
    /// The same on all devices: its file's name without "_libretro.so"
    pub id: &'static str,
    pub name: &'static str,
    /// What libretro says of it. It is in English only.
    pub about: &'static str,
    /// On the server
    pub file: &'static str,
    /// What it calls its version, and when the server's was built: "2026-12-30". Either may be empty.
    pub version: &'static str,
    pub date: &'static str,
    pub experimental: bool,
    /// Files in the BIOS folder, as libretro says: see `cores::bios`
    pub needed: &'static [Bios],
    pub optional: &'static [Bios],
}

/// By system
type Cores = HashMap<String, &'static [CoreInfo]>;

const SERVER: &str = "https://buildbot.libretro.com";
static INFO: &[u8] = include_bytes!("../assets/cores/info.zip");
static LISTS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../assets/cores/lists.json")).expect("it is checked by a test"));
pub static NOTES: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../assets/cores/notes.json")).expect("it is checked by a test"));
/// What was asked for once stays, as cores are referred to everywhere. It is asked for once a day at most.
static NOW: LazyLock<RwLock<&'static Cores>> = LazyLock::new(|| RwLock::new(load()));

/// Recommended cores first
pub fn for_system(system: &str) -> &'static [CoreInfo] {
    let now: &'static Cores = *NOW.read().unwrap_or_else(|e| e.into_inner());
    now.get(system).copied().unwrap_or_default()
}

pub fn by_id(id: &str) -> Option<&'static CoreInfo> {
    let now: &'static Cores = *NOW.read().unwrap_or_else(|e| e.into_inner());
    now.values().find_map(|all| all.iter().find(|c| c.id == id))
}

/// Where the server has the cores for this kind of device: RetroArch's DEFAULT_BUILDBOT_SERVER_URL
fn place() -> Result<&'static str, String> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("android", "aarch64") => "android/latest/arm64-v8a",
        ("android", "x86_64") => "android/latest/x86_64",
        ("linux", "x86_64") => "linux/x86_64/latest",
        ("linux", "x86") => "linux/x86/latest",
        ("linux", "aarch64") => "linux/aarch64/latest",
        ("linux", "arm") => "linux/armhf/latest",
        (os, arch) => return Err(t!("no cores available for {os} {arch}", os, arch)),
    })
}

pub fn server() -> Result<String, String> {
    Ok(format!("{SERVER}/nightly/{}", place()?))
}

/// The files of cores in a list of the server's, or a line of lists.json, and the date before each
fn files(list: &str) -> Vec<(String, String)> {
    let is_date = |word: &str| word.len() == 10 && word.char_indices().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() });
    let (mut date, mut all) = ("", Vec::new());
    for word in list.split_whitespace() {
        if is_date(word) {
            date = word;
        } else if let Some(file) = word.strip_suffix(".zip").filter(|f| f.contains("_libretro") && f.ends_with(".so") && !f.contains('/')) {
            all.push((file.into(), std::mem::take(&mut date).into()));
        }
    }
    all
}

/// All .info files, by name
fn infos(packed: &[u8]) -> Result<HashMap<String, HashMap<String, String>>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(packed)).map_err(|e| e.to_string())?;
    let mut all = HashMap::new();
    for i in 0..archive.len() {
        let mut member = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(name) = member.name().map_err(|e| e.to_string())?.rsplit('/').next().and_then(|n| n.strip_suffix("_libretro.info")).map(String::from) else { continue };
        let mut text = Vec::new();
        (&mut member).take(1 << 20).read_to_end(&mut text).map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&text);
        let lines = text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('='));
        all.insert(name, lines.map(|(key, value)| (key.trim().into(), value.trim().trim_matches('"').trim().into())).collect());
    }
    Ok(all)
}

/// Its name in .info files, and in all of rfe
fn id_of(file: &str) -> &str {
    file.strip_suffix(".so").and_then(|f| f.strip_suffix("_android").unwrap_or(f).strip_suffix("_libretro")).unwrap_or(file)
}

fn keep(text: &str) -> &'static str {
    Box::leak(text.to_string().into_boxed_str())
}

/// `here`: files of cores on this device, which stay even if the server has them no more
fn put_together(files: Vec<(String, String)>, here: Vec<String>, infos: &HashMap<String, HashMap<String, String>>) -> Cores {
    let recommended = NOTES["recommended"].as_object().expect("it is there");
    let mut seen = HashSet::new();
    let mut all: HashMap<String, Vec<CoreInfo>> = HashMap::new();
    for (file, date) in files.into_iter().chain(here.into_iter().map(|f| (f, String::new()))) {
        let own = id_of(&file);
        if NOTES["left out"].as_array().is_some_and(|l| l.iter().any(|n| n == own)) {
            continue;
        }
        let id = NOTES["same"][own].as_str().unwrap_or(own);
        let Some(info) = infos.get(id).or_else(|| infos.get(own)).filter(|_| seen.insert(id.to_string())) else { continue };
        let of = |key: &str| info.get(key).map_or("", String::as_str);
        if !of("categories").split('|').any(|c| c == "Emulator") {
            continue;
        }
        let systems: HashSet<String> = of("database").split('|').filter(|d| !d.is_empty()).map(gamechecker::database::system_ids).filter(|s| gamechecker::systems::SYSTEMS.iter().any(|k| k.id == *s)).collect();
        let files = |optional: bool| -> &'static [Bios] {
            let all = (0..of("firmware_count").parse().unwrap_or(0)).filter(|n| (of(&format!("firmware{n}_opt")) == "true") == optional).map(|n| keep(of(&format!("firmware{n}_path"))));
            all.filter(|p| !p.is_empty()).map(|p| &*vec![(p, "")].leak()).collect::<Vec<Bios>>().leak()
        };
        let (needed, optional) = (files(false), files(true));
        let name = [of("corename"), of("display_name"), id].into_iter().find(|n| !n.is_empty()).unwrap_or(id);
        let (id, name, about, file, version, date) = (keep(id), keep(name), keep(of("description")), keep(&file), keep(of("display_version")), keep(&date));
        for system in systems {
            all.entry(system).or_default().push(CoreInfo { id, name, about, file, version, date, experimental: of("is_experimental") == "true", needed, optional });
        }
    }
    all.into_iter().map(|(system, mut cores)| {
        let first = |c: &CoreInfo| recommended.get(&system).and_then(|r| r.as_array()?.iter().position(|i| i == c.id)).unwrap_or(usize::MAX);
        cores.sort_by_key(|c| (first(c), c.experimental, c.name.to_lowercase()));
        (system, &*cores.leak())
    }).collect()
}

/// The list and the .info files that were asked for
fn kept(dirs: &Dirs) -> [PathBuf; 2] {
    ["list", "info.zip"].map(|f| dirs.cache.join("cores").join(f))
}

fn built_in() -> Vec<(String, String)> {
    place().map_or_else(|_| Vec::new(), |p| files(LISTS[p].as_str().unwrap_or_default()))
}

/// Tests go by what is built in.
fn load() -> &'static Cores {
    let dirs = if cfg!(test) { None } else { Dirs::from_env().ok() };
    let here = dirs.iter().flat_map(|d| d.cores.read_dir().into_iter().flatten().flatten()).filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.ends_with("_libretro.so")).collect::<Vec<_>>();
    let asked = dirs.and_then(|d| {
        let [list, info] = kept(&d);
        Some((files(&std::fs::read_to_string(list).ok()?), infos(&std::fs::read(info).ok()?).ok()?)).filter(|(l, _)| !l.is_empty())
    });
    let (list, infos) = asked.unwrap_or_else(|| (built_in(), infos(INFO).expect("it is checked by a test")));
    Box::leak(Box::new(put_together(list, here, &infos)))
}

/// Is it time to ask the server again? After a failure not for a while.
pub fn is_old(dirs: &Dirs) -> bool {
    static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
    let day = Duration::from_secs(24 * 60 * 60);
    let new = |f: &Path| f.metadata().and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|d| d < day));
    if kept(dirs).iter().all(|f| new(f)) {
        return false;
    }
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if asked.is_some_and(|a| a.elapsed() < Duration::from_secs(600)) {
        return false;
    }
    *asked = Some(Instant::now());
    true
}

/// Asks the server. If that fails, all stays as it was.
pub fn refresh(dirs: &Dirs, progress: &Progress) -> Result<(), String> {
    let get = |address: String| {
        let answer = agent().get(&address).config().timeout_global(Some(Duration::from_secs(30))).build().call().map_err(|e| format!("{address}: {e}"))?;
        receive(answer, progress, 32 << 20)
    };
    let list = get(format!("{}/.index-extended", server()?))?;
    let info = get(format!("{SERVER}/assets/frontend/info.zip"))?;
    // Something else, such as the page of a hotel's network, does not count.
    if files(&String::from_utf8_lossy(&list)).len() < 20 || infos(&info)?.len() < 20 {
        return Err(t!("The server's list of cores cannot be read.").into());
    }
    for (file, data) in kept(dirs).iter().zip([list, info]) {
        std::fs::create_dir_all(file.parent().unwrap_or(&dirs.cache)).and_then(|()| write_atomic(file, &data)).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    *NOW.write().unwrap_or_else(|e| e.into_inner()) = load();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(place: &str) -> Cores {
        put_together(files(LISTS[place].as_str().unwrap()), Vec::new(), &infos(INFO).unwrap())
    }

    #[test]
    fn what_is_built_in() {
        for (place, _) in LISTS.as_object().unwrap() {
            let all = of(place);
            assert!(all.values().map(|c| c.len()).sum::<usize>() > 60, "{place}");
        }
        for place in ["android/latest/arm64-v8a", "linux/x86_64/latest"] {
            let all = of(place);
            for system in gamechecker::systems::SYSTEMS.iter() {
                assert!(all.get(&system.id).is_some_and(|c| !c[0].name.is_empty() && !c[0].about.is_empty()), "{place} {}", system.id);
            }
            // rfe's notes are about cores that there are, and those come first.
            for (system, ids) in NOTES["recommended"].as_object().unwrap() {
                let there: Vec<&str> = all[system].iter().map(|c| c.id).collect();
                let wanted: Vec<&str> = ids.as_array().unwrap().iter().filter_map(Value::as_str).filter(|i| there.contains(i)).collect();
                assert!(!wanted.is_empty() && there.starts_with(&wanted), "{place} {system}");
                assert!(place.starts_with("android") || wanted.len() == ids.as_array().unwrap().len(), "{system}");
            }
        }
    }

    #[test]
    fn names() {
        let (pc, android) = (of("linux/x86_64/latest"), of("android/latest/arm64-v8a"));
        let file = |all: &Cores, system: &str, id: &str| all[system].iter().find(|c| c.id == id).map(|c| c.file);
        // Whatever they are called there
        assert_eq!((file(&pc, "3ds", "azahar"), file(&android, "3ds", "azahar")), (Some("azahar_libretro.so"), Some("azahar_libretro.so")));
        assert_eq!((file(&pc, "n64", "mupen64plus_next"), file(&android, "n64", "mupen64plus_next")), (Some("mupen64plus_next_libretro.so"), Some("mupen64plus_next_gles3_libretro_android.so")));
        assert!(!android["n64"].iter().any(|c| c.id.contains("gles")));
        assert_eq!((file(&pc, "saturn", "kronos").is_some(), file(&android, "saturn", "kronos")), (true, None));
        assert!(pc["snes"].len() > 10 && pc["snes"].iter().skip_while(|c| !c.experimental).all(|c| c.experimental));
        // One that is here, and not on the server any more
        let here = put_together(Vec::new(), vec!["kronos_libretro.so".into(), "unheard-of_libretro.so".into()], &infos(INFO).unwrap());
        assert_eq!(here.iter().map(|(s, c)| (s.as_str(), c.len())).collect::<Vec<_>>(), [("saturn", 1)]);
        let file = |name: &str, date: &str| (name.to_string(), date.to_string());
        assert_eq!(files("2026-12-30 0 .zip\n2026-12-29 1 a_libretro.so.zip\nb_libretro.so.zip\n<html>"), [file("a_libretro.so", "2026-12-29"), file("b_libretro.so", "")]);
        let azahar = pc["3ds"].iter().find(|c| c.id == "azahar").unwrap();
        assert!(azahar.date.starts_with("20") && !pc["psx"].iter().find(|c| c.id == "pcsx_rearmed").unwrap().version.is_empty());
    }
}
