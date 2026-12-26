//! Cheat codes: those that libretro's database has for a game, the user's own, and which of them are on.
use crate::cores::{Dirs, Progress};
use crate::settings::{game_key, Settings};
use gamechecker::names;
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The two kinds there are pages for
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Device {
    /// Changes what a cartridge is read as
    GameGenie,
    /// Writes to memory; it is not called that for all systems.
    ActionReplay,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cheat {
    pub name: String,
    pub code: String,
    pub on: bool,
    /// Entered by the user
    pub own: bool,
}

const DATABASE: &str = "https://buildbot.libretro.com/assets/frontend/cheats.zip";
const CHEATS: &str = "cheats";
/// Cores put codes in room of this size, and don't check it.
const LONGEST: usize = 250;
const LONGEST_LIST: usize = 1000;

/// Its folders in the database
fn folders(system: &str) -> &'static [&'static str] {
    match system {
        "nes" => &["Nintendo - Nintendo Entertainment System"],
        "fds" => &["Nintendo - Family Computer Disk System"],
        "gb" => &["Nintendo - Game Boy", "Nintendo - Game Boy Color"],
        "gba" => &["Nintendo - Game Boy Advance"],
        "nds" => &["Nintendo - Nintendo DS"],
        "snes" => &["Nintendo - Super Nintendo Entertainment System", "Nintendo - Satellaview"],
        "n64" => &["Nintendo - Nintendo 64", "Nintendo - Nintendo 64 (Unreleased)", "Nintendo - Nintendo 64 (iQue)"],
        "megadrive" => &["Sega - Mega Drive - Genesis"],
        "segacd" => &["Sega - Mega-CD - Sega CD"],
        "32x" => &["Sega - 32X"],
        "sms" => &["Sega - Master System - Mark III"],
        "gg" => &["Sega - Game Gear"],
        "sg1000" => &["Sega - SG-1000"],
        "saturn" => &["Sega - Saturn"],
        "pce" => &["NEC - PC Engine - TurboGrafx 16", "NEC - PC Engine CD - TurboGrafx-CD", "NEC - PC Engine SuperGrafx"],
        "psx" => &["Sony - PlayStation"],
        "psp" => &["Sony - PlayStation Portable"],
        _ => &[],
    }
}

/// Which pages a system has. Empty: no cheats at all
pub fn devices(system: &str) -> &'static [Device] {
    match system {
        "nes" | "snes" | "gb" | "megadrive" | "gg" | "sms" | "32x" => &[Device::GameGenie, Device::ActionReplay],
        _ if folders(system).is_empty() => &[],
        _ => &[Device::ActionReplay],
    }
}

/// What it is called there
pub fn device_name(device: Device, system: &str) -> &'static str {
    match (device, system) {
        (Device::GameGenie, _) => "Game Genie",
        (_, "gb" | "n64" | "psx") => "GameShark",
        (_, "psp") => "CWCheat",
        (_, "nes" | "fds" | "pce" | "sg1000") => t!("Memory Codes"),
        _ => "Action Replay",
    }
}

/// How such a code looks
pub fn example(device: Device, system: &str) -> &'static str {
    match (device, system) {
        (Device::GameGenie, "nes") => "SXIOPO",
        (Device::GameGenie, "gb" | "gg" | "sms") => "00A-17B-C49",
        (Device::GameGenie, "snes") => "C288-C5A7",
        (Device::GameGenie, _) => "ATBT-AA32",
        (_, "nes" | "fds") => "0025:63",
        (_, "snes") => "7E09C205",
        (_, "gb") => "010138CD",
        (_, "sms" | "gg" | "sg1000") => "00C4-2200",
        (_, "megadrive" | "segacd" | "32x") => "FFFE20:0063",
        (_, "psp") => "_L 0x20000000 0x00000063",
        _ => "8011A5F0 0063",
    }
}

/// These have nothing behind libretro's function for that.
const WITHOUT: [&str; 9] = ["sameboy", "blastem", "smsplus", "flycast", "opera", "prosystem", "stella", "mednafen_ngp", "race"];

pub fn does_cheats(core: &str) -> bool {
    !WITHOUT.contains(&core)
}

/// None: it is for neither of them, or not complete (often a value is left open).
fn device(system: &str, code: &str) -> Option<Device> {
    let list = is_list(system);
    if code.len() > if list { LONGEST_LIST } else { LONGEST * 40 } {
        return None;
    }
    if system == "psp" {
        return (code.starts_with("_L ") && code.split_whitespace().all(|w| w == "_L" || w.strip_prefix("0x").is_some_and(is_hex))).then_some(Device::ActionReplay);
    }
    let parts: Vec<&str> = code.split(['+', ' ']).filter(|p| !p.is_empty()).collect();
    if list {
        return (parts.len() >= 2 && parts.iter().all(|p| is_hex(p) && p.len() <= 12) || parts.len() == 1 && is_hex(parts[0]) && parts[0].len() >= 12).then_some(Device::ActionReplay);
    }
    let kind = |p: &str| {
        let shape: Vec<usize> = p.split('-').map(str::len).collect();
        let hex = p.split(['-', ':']).all(is_hex);
        let genie = match system {
            "nes" => matches!(p.len(), 6 | 8) && p.chars().all(|c| "APZLGITYEOXUKSVN".contains(c.to_ascii_uppercase())),
            "gb" | "gg" | "sms" => hex && matches!(shape[..], [3, 3] | [3, 3, 3]),
            "snes" => hex && shape == [4, 4],
            "megadrive" | "32x" => shape == [4, 4] && p.chars().all(|c| c == '-' || "ABCDEFGHJKLMNPRSTVWXYZ0123456789".contains(c.to_ascii_uppercase())),
            _ => false,
        };
        let colon = p.split_once(':').map(|c| (c.0.len(), c.1.len()));
        let replay = hex && match system {
            "nes" | "fds" => colon == Some((4, 2)),
            "gb" => p.len() == 8 && colon.is_none() && shape.len() == 1,
            "snes" => p.len() == 8 && colon.is_none() && shape.len() == 1 || colon == Some((6, 2)),
            "sms" | "gg" | "sg1000" => shape == [4, 4] || colon == Some((4, 2)),
            "megadrive" | "segacd" | "32x" => matches!(colon, Some((6, 4) | (6, 2))),
            _ => !p.contains('-'),
        };
        if genie { Some(Device::GameGenie) } else { replay.then_some(Device::ActionReplay) }
    };
    let first = kind(parts.first()?)?;
    parts.iter().all(|p| kind(p) == Some(first)).then_some(first)
}

fn is_hex(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// Do the parts of a code belong together, as addresses and values? Otherwise each is one by itself.
fn is_list(system: &str) -> bool {
    matches!(system, "gba" | "nds" | "n64" | "psx" | "psp" | "saturn")
}

/// Letters and digits only, for comparing
fn plain(title: &str) -> String {
    let title = names::title(title);
    // "Legend of Zelda, The - ..."
    let title = match title.split_once(", The") {
        Some((name, rest)) if rest.is_empty() || rest.starts_with(' ') => format!("The {name}{rest}"),
        _ => title,
    };
    title.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// name = "value" lines
fn parse(text: &str) -> Vec<(String, String)> {
    let mut cheats: Vec<(String, String, String)> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let Some((number, what)) = key.trim().strip_prefix("cheat").and_then(|k| k.split_once('_')) else { continue };
        if what != "desc" && what != "code" || !number.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let value = value.trim().trim_matches('"').trim().to_string();
        let at = cheats.iter().rposition(|c| c.0 == number).unwrap_or_else(|| {
            cheats.push((number.into(), String::new(), String::new()));
            cheats.len() - 1
        });
        if what == "desc" { cheats[at].1 = value } else { cheats[at].2 = value }
    }
    cheats.into_iter().filter(|c| !c.2.is_empty()).map(|c| (c.1, c.2)).collect()
}

pub fn database(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("cheats.zip")
}

pub fn download(dirs: &Dirs, progress: &Progress) -> Result<(), String> {
    let response = crate::cores::agent().get(DATABASE).call().map_err(|e| t!("download: {e}", e))?;
    let data = crate::cores::receive(response, progress, 400 << 20)?;
    zip::ZipArchive::new(std::io::Cursor::new(&data)).map_err(|e| t!("download: {e}", e))?;
    let file = database(dirs);
    crate::cores::write_atomic(&file, &data).map_err(|e| format!("{}: {e}", file.display()))
}

/// What the database has for a game: names and codes of both kinds. `names`: what the game is called
pub fn known(database: &Path, system: &str, names: &[String], region: &str) -> Result<Vec<(Device, String, String)>, String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", database.display());
    let file = std::fs::File::open(database).map_err(|e| fail(&e))?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| fail(&e))?;
    let wanted: Vec<String> = names.iter().map(|n| plain(n)).filter(|n| !n.is_empty()).collect();
    let ours: Vec<String> = names.iter().map(|n| names::regions(n)).find(|r| !r.is_empty()).unwrap_or_else(|| names::regions(&format!("x ({region})")));
    let found: Vec<String> = archive.file_names().filter_map(|n| Some(n.ok()?.into_owned())).filter(|n| {
        let Some((folder, name)) = n.split_once('/') else { return false };
        folders(system).contains(&folder) && name.strip_suffix(".cht").is_some_and(|name| wanted.contains(&plain(name)))
    }).collect();
    // Game Genie codes in particular are for one version only.
    let fits = |n: &String| {
        let theirs = names::regions(n);
        theirs.is_empty() || theirs.iter().any(|r| r == "World" || ours.contains(r)) || ours.iter().any(|r| r == "World")
    };
    let mut files: Vec<String> = if ours.is_empty() { found.clone() } else { found.iter().filter(|n| fits(n)).cloned().collect() };
    if files.is_empty() {
        files = found;
    }
    files.sort();
    let mut all: Vec<(Device, String, String)> = Vec::new();
    for name in files {
        let mut text = Vec::new();
        archive.by_name(&name).map_err(|e| fail(&e))?.take(16 << 20).read_to_end(&mut text).map_err(|e| fail(&e))?;
        for (name, code) in parse(&String::from_utf8_lossy(&text)) {
            let Some(device) = device(system, &code) else { continue };
            if !all.iter().any(|a| a.2.eq_ignore_ascii_case(&code)) {
                all.push((device, if name.is_empty() { code.clone() } else { name }, code));
            }
        }
    }
    Ok(all)
}

/// As the user has typed it. Err: it is not a code of this kind.
pub fn read(kind: Device, system: &str, typed: &str) -> Result<String, String> {
    let code = typed.trim().split([',', ';', '\n']).map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("+");
    let code = if system == "psp" { code } else { code.to_uppercase() };
    if device(system, &code) == Some(kind) {
        return Ok(code);
    }
    Err(t!("Invalid {device} code. Example: {example}", device = device_name(kind, system), example = example(kind, system)))
}

/// Those that are on, and the user's own
fn chosen(settings: &Settings, key: &str) -> Vec<Cheat> {
    let text = |v: &Value| v.as_str().map(String::from);
    settings.list_of_game(key, CHEATS).iter().filter_map(|c| {
        Some(Cheat { name: text(&c["name"])?, code: text(&c["code"])?, on: c["on"].as_bool()?, own: c["own"].as_bool().unwrap_or(false) })
    }).collect()
}

/// All of one kind: the user's own first
pub fn all(settings: &Settings, system: &str, rom: &Path, kind: Device, known: &[(Device, String, String)]) -> Vec<Cheat> {
    let mut all: Vec<Cheat> = chosen(settings, &game_key(system, rom)).into_iter().filter(|c| device(system, &c.code) == Some(kind)).collect();
    let on: Vec<String> = all.iter().filter(|c| !c.own).map(|c| c.code.clone()).collect();
    // One that has gone from the database stays while it is on.
    all.retain(|c| c.own || !known.iter().any(|k| k.2 == c.code));
    all.extend(known.iter().filter(|k| k.0 == kind).map(|k| Cheat { name: k.1.clone(), code: k.2.clone(), on: on.contains(&k.2), own: false }));
    all
}

/// Puts these in the place of those of the same kind.
pub fn save(settings: &Settings, system: &str, rom: &Path, kind: Device, cheats: &[Cheat]) -> Result<(), String> {
    let key = game_key(system, rom);
    let others = chosen(settings, &key).into_iter().filter(|c| device(system, &c.code) != Some(kind));
    let list = others.chain(cheats.iter().filter(|c| c.on || c.own).cloned()).map(|c| json!({"name": c.name, "code": c.code, "on": c.on, "own": c.own})).collect();
    settings.set_list_of_game(&key, CHEATS, list)
}

/// How many of a kind are on
pub fn count(settings: &Settings, system: &str, rom: &Path, kind: Device) -> usize {
    chosen(settings, &game_key(system, rom)).iter().filter(|c| c.on && device(system, &c.code) == Some(kind)).count()
}

/// The codes that are on, one by one as cores take them
pub fn active(settings: &Settings, system: &str, rom: &Path) -> Vec<String> {
    let on = chosen(settings, &game_key(system, rom)).into_iter().filter(|c| c.on && device(system, &c.code).is_some()).map(|c| c.code);
    if is_list(system) { on.collect() } else { on.flat_map(|c| c.split(['+', ' ']).filter(|p| !p.is_empty()).map(String::from).collect::<Vec<_>>()).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn kinds() {
        use Device::*;
        for (system, code, kind) in [
            ("nes", "SXIOPO", Some(GameGenie)), ("nes", "PASIOALE+PEIGPN", Some(GameGenie)), ("nes", "0025:63", Some(ActionReplay)), ("nes", "0007C507", None),
            ("snes", "C288-C5A7", Some(GameGenie)), ("snes", "7E09C2DB+7E09C305", Some(ActionReplay)), ("snes", "7E9292??", None), ("snes", "7E0221:FF", Some(ActionReplay)),
            ("gb", "012-17F-F7E", Some(GameGenie)), ("gb", "1CF-35E", Some(GameGenie)), ("gb", "011F68C0", Some(ActionReplay)), ("gb", "01??DCC4", None),
            ("megadrive", "ATBT-AA32", Some(GameGenie)), ("megadrive", "FFFFD0:0100", Some(ActionReplay)), ("sms", "00DF-CE99", Some(ActionReplay)), ("gg", "006-46F-F7A", Some(GameGenie)),
            ("psx", "8005FA8A+3C00", Some(ActionReplay)), ("psx", "D00B7328+????", None), ("n64", "813AD894 42C8", Some(ActionReplay)), ("psp", "_L 0x208A1504 0x0098967F", Some(ActionReplay)),
            ("nds", "master+00000000", None), ("snes", "", None), ("snes", "C288-C5A7+7E09C2DB", None),
        ] {
            assert_eq!(device(system, code), kind, "{system} {code}");
        }
        assert_eq!(read(GameGenie, "snes", " c288-c5a7, C28A-C9D7 "), Ok("C288-C5A7+C28A-C9D7".into()));
        assert!(read(ActionReplay, "snes", "C288-C5A7").is_err());
        for system in ["nes", "fds", "gb", "gba", "nds", "snes", "n64", "megadrive", "segacd", "32x", "sms", "gg", "sg1000", "saturn", "pce", "psx", "psp"] {
            for kind in devices(system) {
                assert!(read(*kind, system, example(*kind, system)).is_ok(), "{system} {kind:?}");
            }
        }
        assert!(devices("arcade").is_empty());
    }

    #[test]
    fn choosing() {
        let root = std::env::temp_dir().join(format!("rfe-cheats-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let folder = "Nintendo - Super Nintendo Entertainment System";
        for (name, text) in [
            ("Tale of Mana, The - II (USA) (Game Genie).cht", "cheats = 2\r\n\r\ncheat0_desc = \"Life = 9\"\r\ncheat0_code = \"C288-C5A7\"\r\ncheat0_enable = false\r\ncheat1_desc = \"Open\"\ncheat1_code = \"7E9292??\"\n"),
            ("Tale of Mana, The - II (USA) (Action Replay).cht", "cheat0_desc = \"Money\"\ncheat0_code = \"7E09C2DB+7E09C305\"\ncheat1_desc = \"None\"\ncheat1_code = \"\"\n"),
            ("Tale of Mana, The - II (Japan).cht", "cheat0_desc = \"Other\"\ncheat0_code = \"C28A-C9D7\"\n"),
            ("Tale of Mana, The (USA).cht", "cheat0_desc = \"First\"\ncheat0_code = \"C28A-C9D8\"\n"),
        ] {
            z.start_file(format!("{folder}/{name}"), zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(text.as_bytes()).unwrap();
        }
        let file = root.join("cheats.zip");
        std::fs::write(&file, z.finish().unwrap().into_inner()).unwrap();
        let names = |n: &str| known(&file, "snes", &[n.to_string()], "").unwrap().into_iter().map(|c| c.1).collect::<Vec<_>>();
        assert_eq!(names("The Tale of Mana - II (USA) [!]"), ["Money", "Life = 9"]);
        assert_eq!(names("Tale of Mana, The - II (Japan)"), ["Other"]);
        // None for that version: better these than none
        assert_eq!(names("Tale of Mana, The - II (Europe)").len(), 3);
        assert!(names("Mana").is_empty());

        let (settings, rom) = (Settings::new(root.join("settings.json")), root.join("t.sfc"));
        let known = known(&file, "snes", &["Tale of Mana, The - II (USA)".into()], "").unwrap();
        let mut replay = all(&settings, "snes", &rom, Device::ActionReplay, &known);
        replay[0].on = true;
        save(&settings, "snes", &rom, Device::ActionReplay, &replay).unwrap();
        let mut genie = all(&settings, "snes", &rom, Device::GameGenie, &known);
        genie.push(Cheat { name: "Mine".into(), code: "C28A-C9D7".into(), on: false, own: true });
        save(&settings, "snes", &rom, Device::GameGenie, &genie).unwrap();
        let genie = all(&settings, "snes", &rom, Device::GameGenie, &known);
        assert_eq!(genie.iter().map(|c| (c.name.as_str(), c.on, c.own)).collect::<Vec<_>>(), [("Mine", false, true), ("Life = 9", false, false)]);
        assert_eq!((count(&settings, "snes", &rom, Device::ActionReplay), count(&settings, "snes", &rom, Device::GameGenie)), (1, 0));
        // The database may be gone.
        assert_eq!(all(&settings, "snes", &rom, Device::ActionReplay, &[]).len(), 1);
        assert_eq!(active(&settings, "snes", &rom), ["7E09C2DB", "7E09C305"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
