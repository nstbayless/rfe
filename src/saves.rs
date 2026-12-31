//! Save data and save states. Each set of patches that a game is played with has its own, told apart by the CRC32
//! of the patched ROM. The save data is in slots: A, B, and so on.
use crate::cores::{write_atomic, Dirs};
use crate::hacks::{self, Made};
use crate::settings::{game_key, Settings};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// How many states a set can have with each core
pub const STATES: usize = 5;

/// The state that the next game is to start with
pub static LOAD: Mutex<Option<PathBuf>> = Mutex::new(None);

/// What a game is played with. No CRC32: as it is
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Set {
    pub crc: Option<u32>,
    /// The ids of its patches and their CRC32s, in their order. None, if it is not known what it was.
    pub patches: Vec<(String, u32)>,
}

impl Set {
    pub fn of(made: &Made) -> Set {
        Set { crc: Some(made.result), patches: made.patches.clone() }
    }

    pub fn name(&self) -> String {
        let Some(crc) = self.crc else { return t!("Unpatched").into() };
        let stem = |id: &str| {
            let name = id.rsplit('/').next().unwrap_or_default();
            name.rsplit_once('.').map_or(name, |n| n.0).to_string()
        };
        if self.patches.is_empty() { format!("{crc:08X}") } else { self.patches.iter().map(|p| stem(&p.0)).collect::<Vec<_>>().join(" + ") }
    }

    /// The names of its patches' files
    pub fn files(&self) -> String {
        self.patches.iter().map(|p| p.0.rsplit('/').next().unwrap_or_default()).collect::<Vec<_>>().join(", ")
    }
}

/// Save data. `written`: size and time, unless the slot is empty
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub number: usize,
    pub written: Option<(u64, SystemTime)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub file: PathBuf,
    /// Its core's id
    pub core: String,
    pub number: usize,
    pub size: u64,
    pub time: SystemTime,
    /// The slot of the save data that was in use, if that is known
    pub slot: Option<usize>,
}

/// All that a game has with one set of patches
#[derive(Clone, Debug)]
pub struct Group {
    pub set: Set,
    /// "Save Slots", if there is nothing with patches to tell it from
    pub name: String,
    /// It is what is played now.
    pub enabled: bool,
    /// Those in use, and the first that is not
    pub slots: Vec<Slot>,
    /// The one that is played with next
    pub launch: usize,
    pub states: Vec<Saved>,
}

/// A, B, ... Z, AA, AB, ...
pub fn letters(mut n: usize) -> String {
    let mut out = String::new();
    loop {
        out.insert(0, (b'A' + (n % 26) as u8) as char);
        if n < 26 {
            return out;
        }
        n = n / 26 - 1;
    }
}

fn number(letters: &str) -> Option<usize> {
    if letters.is_empty() || letters.len() > 3 || !letters.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    Some(letters.bytes().fold(0, |n, b| n * 26 + (b - b'A') as usize + 1) - 1)
}

fn stem(rom: &Path) -> String {
    rom.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn named(rom: &Path, crc: Option<u32>) -> String {
    stem(rom) + &crc.map_or(String::new(), |c| format!(" ({c:08X})"))
}

/// The first slot of the game as it is has the name that it always had.
pub fn file(dirs: &Dirs, rom: &Path, crc: Option<u32>, slot: usize) -> PathBuf {
    let slot = if slot == 0 { String::new() } else { format!(" [{}]", letters(slot)) };
    dirs.saves.join(format!("{}{slot}.srm", named(rom, crc)))
}

/// A core's states, without what comes after ".state"
pub fn states(dirs: &Dirs, rom: &Path, crc: Option<u32>, core: &str) -> PathBuf {
    dirs.states.join(core).join(named(rom, crc))
}

pub fn state(states: &Path, number: usize) -> PathBuf {
    beside(states, &format!(".state{}", number + 1))
}

fn beside(file: &Path, end: &str) -> PathBuf {
    let mut path = file.as_os_str().to_owned();
    path.push(end);
    path.into()
}

/// What counted for achievements then
pub fn progress_of(state: &Path) -> PathBuf {
    beside(state, ".progress")
}

pub fn picture_of(state: &Path) -> PathBuf {
    beside(state, ".png")
}

fn about(state: &Path) -> PathBuf {
    beside(state, ".json")
}

fn gone(result: std::io::Result<()>, file: &Path) -> Result<(), String> {
    match result {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", file.display())),
        _ => Ok(()),
    }
}

fn store(file: &Path, data: &[u8]) -> Result<(), String> {
    write_atomic(file, data).map_err(|e| format!("{}: {e}", file.display()))
}

/// `slot`: that of the save data. `picture`: a PNG
pub fn store_state(state: &Path, data: &[u8], progress: &[u8], slot: usize, picture: Option<&[u8]>) -> Result<(), String> {
    state.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(|e| format!("{}: {e}", state.display()))?;
    store(state, data)?;
    // Those of the state that was there before must not stay.
    for (file, data) in [(progress_of(state), Some(progress).filter(|p| !p.is_empty())), (picture_of(state), picture)] {
        match data {
            Some(data) => store(&file, data)?,
            None => gone(std::fs::remove_file(&file), &file)?,
        }
    }
    store(&about(state), json!({"save": letters(slot)}).to_string().as_bytes())
}

fn slot_of(state: &Path) -> Option<usize> {
    let known: Value = serde_json::from_slice(&std::fs::read(about(state)).ok()?).ok()?;
    number(known["save"].as_str()?)
}

pub fn delete_state(state: &Path) -> Result<(), String> {
    [state.to_path_buf(), progress_of(state), picture_of(state), about(state)].iter().try_for_each(|f| gone(std::fs::remove_file(f), f))
}

/// What comes after a game's name: a set of patches, and the rest
fn split(rest: &str) -> (Option<u32>, &str) {
    let crc = rest.strip_prefix(" (").and_then(|r| r.split_once(')')).filter(|(c, _)| c.len() == 8 && c.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
    match crc.and_then(|(c, rest)| Some((u32::from_str_radix(c, 16).ok()?, rest))) {
        Some((crc, rest)) => (Some(crc), rest),
        None => (None, rest),
    }
}

fn files(folder: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
}

/// All save data of a game: the set of patches, the slot, size and time
fn all_data(dirs: &Dirs, rom: &Path) -> Vec<(Option<u32>, usize, u64, SystemTime)> {
    let stem = stem(rom);
    let mut all: Vec<_> = files(&dirs.saves).filter_map(|(name, path)| {
        let (crc, rest) = split(name.strip_prefix(&stem)?);
        let rest = rest.strip_suffix(".srm")?;
        let slot = if rest.is_empty() { 0 } else { number(rest.strip_prefix(" [")?.strip_suffix(']')?).filter(|n| *n > 0)? };
        let m = path.metadata().ok().filter(|m| m.is_file())?;
        Some((crc, slot, m.len(), m.modified().ok()?))
    }).collect();
    all.sort_by_key(|a| (a.0, a.1));
    all
}

fn all_states(dirs: &Dirs, rom: &Path) -> Vec<(Option<u32>, Saved)> {
    let stem = stem(rom);
    let mut all = Vec::new();
    for (core, folder) in files(&dirs.states) {
        for (name, file) in files(&folder) {
            let Some((crc, rest)) = name.strip_prefix(&stem).map(split) else { continue };
            let Some(number) = rest.strip_prefix(".state").and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=STATES).contains(n)) else { continue };
            let Some((size, time)) = file.metadata().ok().filter(|m| m.is_file()).and_then(|m| Some((m.len(), m.modified().ok()?))) else { continue };
            all.push((crc, Saved { slot: slot_of(&file), core: core.clone(), number: number - 1, size, time, file }));
        }
    }
    all.sort_by(|a, b| (a.0, &a.1.core, a.1.number).cmp(&(b.0, &b.1.core, b.1.number)));
    all
}

/// How much save data and how many states a game has
pub fn count(dirs: &Dirs, rom: &Path) -> (usize, usize) {
    (all_data(dirs, rom).len(), all_states(dirs, rom).len())
}

/// What the CRC32s stand for, by games
fn list(dirs: &Dirs) -> PathBuf {
    dirs.saves.with_file_name("patchsets.json")
}

fn known(dirs: &Dirs) -> Result<Map<String, Value>, String> {
    let file = list(dirs);
    match std::fs::read(&file) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

fn key(crc: Option<u32>) -> String {
    crc.map_or("unpatched".into(), |c| format!("{c:08X}"))
}

fn change(dirs: &Dirs, game: &str, crc: Option<u32>, change: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
    let mut all = known(dirs)?;
    let before = all.clone();
    let entry = |all: &mut Map<String, Value>| {
        let game = all.entry(game).or_insert_with(|| json!({})).as_object_mut()?;
        change(game.entry(key(crc)).or_insert_with(|| json!({})).as_object_mut()?);
        Some(())
    };
    entry(&mut all).ok_or_else(|| format!("{}: {game}", list(dirs).display()))?;
    if all == before {
        return Ok(());
    }
    store(&list(dirs), &serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?)
}

/// Takes note of what a CRC32 stands for.
pub fn record(dirs: &Dirs, game: &str, made: &Made) -> Result<(), String> {
    change(dirs, game, Some(made.result), |entry| {
        entry.insert("rom".into(), format!("{:08X}", made.rom).into());
        entry.insert("patches".into(), made.patches.iter().map(|(id, crc)| json!({"file": id, "crc32": format!("{crc:08X}")})).collect());
    })
}

/// Plays with this slot from now on.
pub fn set_slot(dirs: &Dirs, game: &str, crc: Option<u32>, slot: usize) -> Result<(), String> {
    change(dirs, game, crc, |entry| drop(entry.insert("slot".into(), letters(slot).into())))
}

/// All sets of patches that are known of a game
pub fn sets(dirs: &Dirs, game: &str) -> Vec<Set> {
    let known = known(dirs).map_err(|e| eprintln!("{e}")).unwrap_or_default();
    let hex = |v: &Value| u32::from_str_radix(v.as_str()?, 16).ok();
    known.get(game).and_then(Value::as_object).into_iter().flatten().filter_map(|(crc, entry)| {
        let patches = entry["patches"].as_array()?.iter().filter_map(|p| Some((p["file"].as_str()?.to_string(), hex(&p["crc32"])?))).collect();
        Some(Set { crc: Some(u32::from_str_radix(crc, 16).ok()?), patches })
    }).collect()
}

/// Which of the slots is played with, and those to be shown
fn arranged(chosen: Option<usize>, used: &[Slot]) -> (usize, Vec<Slot>) {
    let first = (0..).find(|n| !used.iter().any(|s| s.number == *n)).unwrap_or(0);
    let mut slots = used.to_vec();
    slots.push(Slot { number: first, written: None });
    slots.sort_by_key(|s| s.number);
    // An empty one is as good as another.
    let launch = chosen.map_or(0, |c| if slots.iter().any(|s| s.number == c) { c } else { first });
    (launch, slots)
}

fn chosen(dirs: &Dirs, game: &str, crc: Option<u32>) -> Option<usize> {
    number(known(dirs).ok()?.get(game)?[key(crc)]["slot"].as_str()?)
}

fn used(all: &[(Option<u32>, usize, u64, SystemTime)], crc: Option<u32>) -> Vec<Slot> {
    all.iter().filter(|a| a.0 == crc).map(|a| Slot { number: a.1, written: Some((a.2, a.3)) }).collect()
}

pub fn slot_to_play(dirs: &Dirs, system: &str, rom: &Path, crc: Option<u32>) -> usize {
    arranged(chosen(dirs, &game_key(system, rom), crc), &used(&all_data(dirs, rom), crc)).0
}

/// All that there is of a game: as it is first, then with patches. `enabled`: what is on now, if that is known
pub fn groups(dirs: &Dirs, system: &str, rom: &Path, enabled: Option<&Set>) -> Vec<Group> {
    let game = game_key(system, rom);
    let (data, states) = (all_data(dirs, rom), all_states(dirs, rom));
    let mut all = vec![Set::default()];
    all.extend(sets(dirs, &game));
    let found = data.iter().map(|d| d.0).chain(states.iter().map(|s| s.0)).map(|crc| Set { crc, patches: Vec::new() });
    for set in enabled.cloned().into_iter().chain(found) {
        if !all.iter().any(|s| s.crc == set.crc) {
            all.push(set);
        }
    }
    let alone = all.len() == 1;
    let mut all: Vec<Group> = all.into_iter().map(|set| {
        let (launch, slots) = arranged(chosen(dirs, &game, set.crc), &used(&data, set.crc));
        let states = states.iter().filter(|s| s.0 == set.crc).map(|s| s.1.clone()).collect();
        let name = if alone { t!("Save Slots").into() } else { set.name() };
        Group { name, enabled: enabled.is_some_and(|e| e.crc == set.crc), slots, launch, states, set }
    }).collect();
    all.sort_by_cached_key(|g| (g.set.crc.is_some(), !g.enabled, g.name.to_lowercase(), g.set.crc));
    all
}

/// What is on now, for `target`, the ROM on this machine. Discs are not read again if it is known what comes of them.
pub fn enabled(settings: &Settings, dirs: &Dirs, system: &str, rom: &Path, target: Option<&Path>) -> Result<Option<Set>, String> {
    let on = hacks::active(settings, dirs, system, rom);
    if on.is_empty() {
        return Ok(Some(Set::default()));
    }
    let size = target.and_then(|t| t.metadata().ok()).map_or(0, |m| m.len());
    if target.is_none() || size > 64 << 20 {
        let patches = hacks::checked(&on)?;
        let known = sets(dirs, &game_key(system, rom)).into_iter().find(|s| s.patches == patches);
        if target.is_none() || known.is_some() {
            return Ok(known);
        }
    }
    target.map(|t| hacks::made(system, t, &on).map(|m| Set::of(&m))).transpose()
}

/// Turns the patches of this set on, and all others off. `target` as in `enabled`
pub fn enable(settings: &Settings, dirs: &Dirs, system: &str, rom: &Path, set: &Set, target: Option<&Path>) -> Result<(), String> {
    if !hacks::has_any(system) {
        return Ok(());
    }
    if set.crc.is_some() && set.patches.is_empty() {
        return Err(t!("The patches of this save data are unknown.").into());
    }
    let ids: Vec<&str> = set.patches.iter().map(|p| p.0.as_str()).collect();
    let before = hacks::all(settings, dirs, system, rom, &[]);
    if let Some(id) = ids.iter().find(|id| !before.iter().any(|h| h.id == **id && h.file.is_some())) {
        return Err(t!("Patch not found: {name}", name = id));
    }
    let on: Vec<&str> = before.iter().filter(|h| h.on).map(|h| h.id.as_str()).collect();
    if on != ids {
        // In their order, in the places that they have
        let places: Vec<usize> = (0..before.len()).filter(|i| ids.contains(&before[*i].id.as_str())).collect();
        let mut new = before.clone();
        new.iter_mut().for_each(|h| h.on = false);
        for (place, id) in places.iter().zip(&ids) {
            if let Some(hack) = before.iter().find(|h| h.id == *id) {
                new[*place] = hack.clone();
                new[*place].on = true;
            }
        }
        hacks::save(settings, system, rom, &new)?;
    }
    // They may be other ones by now.
    match enabled(settings, dirs, system, rom, target) {
        Ok(Some(now)) if now.crc != set.crc => {
            hacks::save(settings, system, rom, &before)?;
            Err(t!("The ROM or its patches have changed since then. Copy the save data to the current patch set.").into())
        }
        Err(e) => {
            hacks::save(settings, system, rom, &before)?;
            Err(e)
        }
        _ => Ok(()),
    }
}

/// From one set and slot to another. What is there is replaced.
pub fn copy(dirs: &Dirs, rom: &Path, from: (Option<u32>, usize), to: (Option<u32>, usize)) -> Result<(), String> {
    let (from, to) = (file(dirs, rom, from.0, from.1), file(dirs, rom, to.0, to.1));
    if from == to {
        return Ok(());
    }
    let data = std::fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
    store(&to, &data)
}

pub fn delete(dirs: &Dirs, rom: &Path, crc: Option<u32>, slot: usize) -> Result<(), String> {
    let file = file(dirs, rom, crc, slot);
    std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))
}

/// Year, month, day and time, here
pub fn date(time: SystemTime) -> String {
    let seconds = time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs() as libc::time_t;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&seconds, &mut t) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min)
}

pub fn size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1048575 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1048576.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, read, write};

    #[test]
    fn naming_slots() {
        assert_eq!([0, 1, 25, 26, 27, 701, 702].map(letters), ["A", "B", "Z", "AA", "AB", "ZZ", "AAA"]);
        assert!((0..1500).all(|n| number(&letters(n)) == Some(n)));
        assert_eq!(["", "a", "A1", "AAAA"].map(number), [None; 4]);
        assert_eq!(split(" (E41C77B0) [B].srm"), (Some(0xE41C77B0), " [B].srm"));
        assert_eq!(split(" (USA).srm"), (None, " (USA).srm"));
        assert_eq!(split(" (e41c77b0).srm"), (None, " (e41c77b0).srm"));
    }

    #[test]
    fn one_empty_slot() {
        let slot = |n| Slot { number: n, written: Some((1, SystemTime::UNIX_EPOCH)) };
        let shown = |chosen, used: &[usize]| {
            let (launch, slots) = arranged(chosen, &used.iter().map(|n| slot(*n)).collect::<Vec<_>>());
            (letters(launch), slots.iter().map(|s| letters(s.number) + if s.written.is_some() { "+" } else { "" }).collect::<String>())
        };
        assert_eq!(shown(None, &[]), ("A".into(), "A".into()));
        assert_eq!(shown(None, &[0]), ("A".into(), "A+B".into()));
        assert_eq!(shown(Some(1), &[0, 1]), ("B".into(), "A+B+C".into()));
        // In a gap, and not where the deleted one was
        assert_eq!(shown(Some(2), &[1]), ("A".into(), "AB+".into()));
        assert_eq!(shown(Some(1), &[1]), ("B".into(), "AB+".into()));
    }

    #[test]
    fn sets_of_patches() {
        let root = hacks::tests::root("saves");
        let dirs = hacks::tests::dirs(&root);
        let rom = root.join("roms/G (USA).sfc");
        [dirs.saves.clone(), root.join("roms/G")].iter().for_each(|d| create_dir_all(d).unwrap());
        write(&rom, b"0123").unwrap();
        write(root.join("roms/G/a.ips"), b"PATCH\0\0\0\0\x01aEOF").unwrap();
        write(root.join("roms/G/b.ips"), b"PATCH\0\0\x01\0\x01bEOF").unwrap();
        let settings = Settings::new(dirs.settings.clone());
        let on = |ids: &[&str]| {
            let mut all = hacks::all(&settings, &dirs, "snes", &rom, &[]);
            all.iter_mut().for_each(|h| h.on = ids.contains(&h.name()));
            hacks::save(&settings, "snes", &rom, &all).unwrap();
            enabled(&settings, &dirs, "snes", &rom, Some(&rom)).unwrap().unwrap()
        };
        let game = game_key("snes", &rom);
        let both = on(&["a.ips", "b.ips"]);
        assert_eq!((both.crc, both.name(), both.files()), (Some(crc32fast::hash(b"ab23")), "a + b".to_string(), "a.ips, b.ips".to_string()));
        let one = on(&["b.ips"]);
        // What was played before is known; what is on now need not be.
        let made = hacks::made("snes", &rom, &hacks::active(&settings, &dirs, "snes", &rom)).unwrap();
        on(&["a.ips", "b.ips"]);
        record(&dirs, &game, &made).unwrap();
        let shown = |now: Option<&Set>| groups(&dirs, "snes", &rom, now).iter().map(|g| {
            let slots: String = g.slots.iter().map(|s| letters(s.number) + if s.written.is_some() { "+" } else { "" } + if s.number == g.launch { "!" } else { "" }).collect();
            format!("{}{} {slots} {}", g.name, if g.enabled { "*" } else { "" }, g.states.len())
        }).collect::<Vec<_>>().join(", ");
        assert_eq!(shown(Some(&both)), "Unpatched A! 0, a + b* A! 0, b A! 0");
        assert_eq!(groups(&dirs, "snes", &root.join("roms/H.sfc"), None).iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Save Slots"]);
        assert_eq!(count(&dirs, &rom), (0, 0));
        // The names; those of other games, and of what is not known
        write(dirs.saves.join("G (USA).srm"), b"old").unwrap();
        write(dirs.saves.join("G (USA) 2.srm"), b"x").unwrap();
        write(dirs.saves.join("G (USA) (0000ABCD) [B].srm"), b"x").unwrap();
        assert_eq!(file(&dirs, &rom, one.crc, 1).file_name().unwrap().to_str().unwrap(), format!("G (USA) ({:08X}) [B].srm", one.crc.unwrap()));
        copy(&dirs, &rom, (None, 0), (one.crc, 0)).unwrap();
        copy(&dirs, &rom, (None, 0), (one.crc, 1)).unwrap();
        set_slot(&dirs, &game, one.crc, 1).unwrap();
        assert_eq!(shown(None), "Unpatched A+!B 0, 0000ABCD A!B+ 0, b A+B+!C 0");
        assert_eq!((slot_to_play(&dirs, "snes", &rom, one.crc), slot_to_play(&dirs, "snes", &rom, None)), (1, 0));
        // The set's record is still there beside its slot.
        assert_eq!(sets(&dirs, &game), std::slice::from_ref(&one));
        delete(&dirs, &rom, one.crc, 1).unwrap();
        assert!(delete(&dirs, &rom, one.crc, 1).is_err());
        assert_eq!((read(file(&dirs, &rom, one.crc, 0)).unwrap(), read(file(&dirs, &rom, None, 0)).unwrap()), (b"old".to_vec(), b"old".to_vec()));
        // States
        let file = state(&states(&dirs, &rom, one.crc, "snes9x"), 2);
        store_state(&file, b"state", b"progress", 1, Some(b"png")).unwrap();
        let all = groups(&dirs, "snes", &rom, None);
        let saved = &all.iter().find(|g| g.set == one).unwrap().states;
        assert_eq!((saved.len(), saved[0].number, saved[0].slot, saved[0].core.as_str(), &saved[0].file), (1, 2, Some(1), "snes9x", &file));
        store_state(&file, b"state", b"", 0, None).unwrap();
        assert!(!progress_of(&file).exists() && !picture_of(&file).exists());
        assert_eq!(count(&dirs, &rom), (3, 1));
        delete_state(&file).unwrap();
        assert_eq!(file.parent().unwrap().read_dir().unwrap().count(), 0);
        // Turning a set on, unless it is not the same any more
        let now = || hacks::active(&settings, &dirs, "snes", &rom).into_iter().map(|h| h.0).collect::<Vec<_>>();
        enable(&settings, &dirs, "snes", &rom, &one, Some(&rom)).unwrap();
        assert_eq!(now(), ["G/b.ips"]);
        let turned = Set { crc: both.crc, patches: both.patches.iter().rev().cloned().collect() };
        enable(&settings, &dirs, "snes", &rom, &turned, Some(&rom)).unwrap();
        assert_eq!(now(), ["G/b.ips", "G/a.ips"]);
        enable(&settings, &dirs, "snes", &rom, &Set::default(), None).unwrap();
        assert!(now().is_empty());
        write(root.join("roms/G/b.ips"), b"PATCH\0\0\x01\0\x01cEOF").unwrap();
        assert!(enable(&settings, &dirs, "snes", &rom, &one, Some(&rom)).is_err() && now().is_empty());
        std::fs::remove_file(root.join("roms/G/b.ips")).unwrap();
        assert!(enable(&settings, &dirs, "snes", &rom, &one, Some(&rom)).unwrap_err().contains("b.ips"));
        // What cannot be read is not written over.
        write(list(&dirs), "{").unwrap();
        assert!(set_slot(&dirs, &game, None, 1).is_err() && read(list(&dirs)).unwrap() == b"{");
        std::fs::remove_dir_all(root).unwrap();
    }
}
