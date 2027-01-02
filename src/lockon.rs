//! Sonic & Knuckles, which has a slot for another cartridge on top: "Lock On" on its page. The two are played as one ROM,
//! which is only in memory (`Content::memory`). For all that is kept for a game it has a name like a file's, beside the game
//! on top: "Sonic the Hedgehog 3 LOCKON Sonic & Knuckles.md". There is no such file.
//!
//! Such a cartridge is known by the ROM of a second chip in it, a .bin file of 256 KiB with the same name. Sonic the
//! Hedgehog 2 is patched by that one.
use crate::content::{Content, Memory};
use crate::cores::Dirs;
use crate::hacks;
use crate::library::Entry;
use crate::remote::is_remote;
use crate::warm::Warm;
use gamechecker::readers;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub const SYSTEM: &str = "megadrive";
const BETWEEN: &str = " LOCKON ";
/// What `HOW` of such a game begins with; then where its parts are
pub const HOW: &str = "lock-on:";
const CHIP: u64 = 256 << 10;
/// The SHA-1 of the one in Sonic & Knuckles, which the databases take for a game
const KNOWN: &str = "70429f1d80503a0632f603bf762fe0bbaa881d22";
/// How much each of the cartridges has of the console's addresses
const ROOM: usize = 2 << 20;
/// Where the chip's are
const CHIP_AT: usize = 3 << 20;
/// Larger than any cartridge
const MOST: u64 = 16 << 20;

/// The name without what is in parentheses, and however "&" and "lock-on" are written
fn name_of(file: &Path) -> String {
    // "(Lock-on)" is in parentheses, or not.
    let name = hacks::base_of(file).to_lowercase().replace('&', " and ");
    let mut words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.ends_with(&["lock", "on"]) {
        words.truncate(words.len() - 2);
    } else if words.last() == Some(&"lockon") {
        words.pop();
    }
    words.concat()
}

fn says_so(file: &Path) -> bool {
    let name: String = file.file_stem().unwrap_or_default().to_string_lossy().to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    name.contains("lockon")
}

/// Could this file be a chip's? `signature`: as in the library, which begins with the size
pub fn may_be_chip(file: &Path, signature: &str) -> bool {
    readers::ext_of(&file.to_string_lossy()) == "bin" && signature.split('-').next().and_then(|s| s.parse().ok()) == Some(CHIP)
}

/// Finds out which of the games have one of these chips. Those are no games themselves.
pub fn mark(games: &mut Vec<Entry>, chips: &[PathBuf]) {
    if chips.is_empty() {
        return;
    }
    let named: Vec<(String, &PathBuf)> = chips.iter().map(|c| (name_of(c), c)).filter(|c| !c.0.is_empty()).collect();
    for game in games.iter_mut().filter(|g| g.system == SYSTEM && !chips.contains(&g.path)) {
        let name = name_of(&game.path);
        // Rather the one beside it
        game.chip = named.iter().filter(|c| c.0 == name).max_by_key(|c| c.1.parent() == game.path.parent()).map(|c| c.1.clone());
    }
    let used: Vec<PathBuf> = games.iter().filter_map(|g| g.chip.clone()).collect();
    games.retain(|g| !(chips.contains(&g.path) && (says_so(&g.path) || used.contains(&g.path) && g.sha1.as_deref().is_none_or(|s| s == KNOWN))));
}

fn is_roman(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|c| "IVXLC".contains(c))
}

/// What a cartridge adds to the name of the game on top: "Knuckles"
pub fn suffix(cart: &str) -> &str {
    cart.rsplit_once('&').map_or(cart, |c| c.1).trim()
}

/// Is this game one of those that the cartridge was made for? They begin like its name: "Sonic"
pub fn is_meant(cart: &str, game: &str) -> bool {
    let Some(own) = cart.rsplit_once('&').map(|c| c.0.trim().to_lowercase()).filter(|o| !o.is_empty()) else { return false };
    game.to_lowercase().strip_prefix(&own).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
}

/// "Sonic the Hedgehog 3" on "Sonic & Knuckles": "Sonic the Hedgehog & Knuckles 3"
pub fn title(game: &str, cart: &str) -> String {
    let below = suffix(cart);
    let (name, subtitle) = game.find(':').map_or((game, ""), |at| game.split_at(at));
    let (name, subtitle) = (name.trim_end(), subtitle);
    let number = name.rsplit_once(' ').filter(|(rest, last)| !rest.trim().is_empty() && (last.chars().all(|c| c.is_ascii_digit()) || is_roman(last)));
    match number {
        Some((rest, number)) => format!("{} & {below} {number}{subtitle}", rest.trim_end()),
        None => format!("{name} & {below}{subtitle}"),
    }
}

/// The two as one game
pub fn joined(dirs: &Dirs, game: &Entry, cart: &Entry) -> Entry {
    let stem = |e: &Entry| e.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let folder = game.path.parent().filter(|_| !is_remote(&game.path)).map_or_else(|| dirs.cache.join("lock-on"), Path::to_path_buf);
    let mut tags = game.tags.clone();
    tags.title = title(&game.tags.title, &cart.tags.title);
    Entry {
        path: folder.join(format!("{}{BETWEEN}{}.md", stem(game), stem(cart))), tags,
        sha1: None, original: String::new(), disc: None, chip: None, locked_on: Some(Box::new((game.clone(), cart.clone()))), ..game.clone()
    }
}

/// The name of such a game's file as a person would write it
pub fn spoken(name: &str) -> String {
    name.split_once(BETWEEN).map_or(name.into(), |(game, cart)| title(game, cart))
}

/// What such a game is called where others are called like their files
pub fn called(file: &Path) -> Option<String> {
    let name = hacks::base_of(file);
    name.contains(BETWEEN).then(|| spoken(&name))
}

/// The files that it is made of: the game, the cartridge below it, and its chip
pub fn parts(game: &Entry) -> Vec<PathBuf> {
    game.locked_on.iter().flat_map(|l| [Some(&l.0.path), Some(&l.1.path), l.1.chip.as_ref()]).flatten().cloned().collect()
}

pub fn how(game: &Entry) -> String {
    let parts: Vec<String> = parts(game).iter().map(|p| p.to_string_lossy().into_owned()).collect();
    format!("{HOW}{}", json!(parts))
}

pub fn parts_of(how: &str) -> Option<Vec<PathBuf>> {
    let all: Value = serde_json::from_str(how.strip_prefix(HOW)?).ok()?;
    Some(all.as_array()?.iter().filter_map(|p| p.as_str().map(PathBuf::from)).collect())
}

/// A cartridge's ROM, also from an archive or as copiers wrote it
fn read(file: &Path) -> Result<Vec<u8>, String> {
    let bad = || t!("cannot read {file}", file = file.display());
    let mut data = Vec::new();
    if let Some(all) = ["zip", "7z"].contains(&readers::ext_of(&file.to_string_lossy()).as_str()).then(|| readers::archive_entries(file).ok_or_else(bad)).transpose()? {
        let is_rom = |name: &str| ["md", "gen", "bin", "smd", "68k"].contains(&readers::ext_of(name).as_str());
        let rom = all.iter().filter(|e| is_rom(&e.name) && e.size <= MOST).max_by_key(|e| e.size).ok_or_else(bad)?;
        rom.stream(&mut |b| data.extend_from_slice(b)).map_err(|e| format!("{}: {e}", file.display()))?;
    } else if file.metadata().is_ok_and(|m| m.len() > MOST) {
        return Err(bad());
    } else {
        data = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(plain(data))
}

/// .smd: a header of 512 bytes, then blocks with the odd bytes before the even ones
fn plain(data: Vec<u8>) -> Vec<u8> {
    if data.len() % 1024 != 512 || data.get(0x100..0x104) == Some(b"SEGA") {
        return data;
    }
    data[512..].chunks(16 << 10).flat_map(|block| {
        let (odd, even) = block.split_at(block.len() / 2);
        even.iter().zip(odd).flat_map(|(e, o)| [*e, *o]).collect::<Vec<u8>>()
    }).collect()
}

/// What the console sees with both in its slot
fn image(mut game: Vec<u8>, mut cart: Vec<u8>, chip: &[u8]) -> Vec<u8> {
    cart.resize(ROOM, 0xff);
    game.truncate(ROOM);
    // By its serial number, as Sonic & Knuckles does it
    let is_second = game.get(0x180..0x18e).is_some_and(|s| s.windows(8).any(|w| w == b"00001051"));
    cart.extend(game);
    if is_second && !chip.is_empty() {
        cart.resize(CHIP_AT, 0xff);
        cart.extend_from_slice(chip);
    }
    cart
}

/// From files that are here, in the order of `parts`
pub fn join(files: &[PathBuf]) -> Result<Vec<u8>, String> {
    let [game, cart, rest @ ..] = files else { return Err(t!("A part of the game is missing.").into()) };
    let chip = rest.first().map(|c| std::fs::read(c).map_err(|e| format!("{}: {e}", c.display()))).transpose()?;
    Ok(image(read(game)?, read(cart)?, &chip.unwrap_or_default()))
}

/// The files of `parts` on this device. None: not all of them are here.
pub fn here(dirs: &Dirs, game: &Entry) -> Option<Vec<PathBuf>> {
    let warm = Warm::new(dirs, 0);
    parts(game).into_iter().map(|p| if is_remote(&p) { warm.as_it_is(&p) } else { Some(p).filter(|p| p.is_file()) }).collect()
}

/// The two that are one now: what that is called, and what it is
static NOW: Mutex<Option<(PathBuf, Memory)>> = Mutex::new(None);

fn now() -> MutexGuard<'static, Option<(PathBuf, Memory)>> {
    NOW.lock().unwrap_or_else(|e| e.into_inner())
}

/// From now on `find` has the game with this name. `files`: as in `parts`, on this device
pub fn begin(name: &Path, files: &[PathBuf]) -> Result<(), String> {
    begin_with(name, Memory::of(&join(files)?)?);
    Ok(())
}

/// The same with what is in memory already: in netplay all have the host's.
pub fn begin_with(name: &Path, both: Memory) {
    *now() = Some((name.into(), both));
}

pub fn end() {
    *now() = None;
}

pub fn find(name: &Path) -> Option<Content> {
    Some(Content::memory(now().as_ref().filter(|n| n.0 == name)?.1.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Tags;

    fn game(path: &str, title: &str) -> Entry {
        Entry { path: path.into(), system: SYSTEM.into(), tags: Tags { title: title.into(), ..Default::default() }, ..Default::default() }
    }

    #[test]
    fn meant() {
        let of = |game| is_meant("Sonic & Knuckles", game);
        assert!(of("Sonic The Hedgehog 3") && of("sonic 3D Blast") && of("Sonic & Knuckles") && !of("Sonica") && !of("Dr. Robotnik") && !is_meant("Cart", "Cart 2"));
    }

    #[test]
    fn titles() {
        for (on_top, both) in [
            ("Sonic the Hedgehog 3", "Sonic the Hedgehog & Knuckles 3"), ("Sonic the Hedgehog", "Sonic the Hedgehog & Knuckles"),
            ("Phantasy Star IV: The End of the Millennium", "Phantasy Star & Knuckles IV: The End of the Millennium"), ("Ecco: The Tides of Time", "Ecco & Knuckles: The Tides of Time"),
            ("Sonic & Knuckles", "Sonic & Knuckles & Knuckles"), ("1942", "1942 & Knuckles"), ("Columns III", "Columns & Knuckles III"), ("Sonic 3D Blast", "Sonic 3D Blast & Knuckles"),
        ] {
            assert_eq!(title(on_top, "Sonic & Knuckles"), both);
        }
        assert_eq!(title("A 2", "Other Game"), "A & Other Game 2");
    }

    #[test]
    fn chips() {
        let chip = |p: &str| PathBuf::from(p);
        for name in ["/a/Sonic & Knuckles (World) (Lock-on).bin", "/a/Sonic and Knuckles lock-on.bin", "/a/sonic & knuckles lockon [!].bin", "/a/Sonic & Knuckles.bin"] {
            let mut games = vec![game("/a/Sonic & Knuckles (World).md", "Sonic & Knuckles"), game("/a/Sonic 3.md", "Sonic 3"), game(name, "")];
            mark(&mut games, &[chip(name)]);
            assert_eq!(games.iter().map(|g| g.chip.is_some()).collect::<Vec<_>>(), [true, false], "{name}");
        }
        // Whatever the databases say
        let mut games = vec![game("/a/S.md", "S"), Entry { sha1: Some(KNOWN.into()), ..game("/a/S.bin", "S") }];
        mark(&mut games, &[chip("/a/S.bin")]);
        assert!(games.len() == 1 && games[0].chip.is_some());
        // One of another console, and a game of that size in two releases
        let mut games = vec![Entry { system: "sms".into(), ..game("/a/X.sms", "X") }, game("/a/Y (USA).bin", "Y"), game("/a/Y (Japan).bin", "Y")];
        mark(&mut games, &[chip("/a/X.bin"), chip("/a/Y (USA).bin"), chip("/a/Y (Japan).bin")]);
        assert!(games.len() == 3 && games.iter().all(|g| g.chip.is_none()));
        assert!(may_be_chip(Path::new("/a.bin"), "262144-5") && !may_be_chip(Path::new("/a.md"), "262144-5") && !may_be_chip(Path::new("/a.bin"), "262145-5"));
    }

    #[test]
    fn names() {
        let dirs = hacks::tests::dirs(Path::new("/r"));
        let cart = Entry { chip: Some("/b/c.bin".into()), ..game("/b/Sonic & Knuckles (World).md", "Sonic & Knuckles") };
        let both = joined(&dirs, &game("/a/Sonic the Hedgehog 3 (USA).zip", "Sonic the Hedgehog 3"), &cart);
        assert_eq!(both.path, Path::new("/a/Sonic the Hedgehog 3 (USA) LOCKON Sonic & Knuckles (World).md"));
        assert_eq!((hacks::base_of(&both.path).as_str(), both.tags.title.as_str()), ("Sonic the Hedgehog 3 LOCKON Sonic & Knuckles", "Sonic the Hedgehog & Knuckles 3"));
        assert_eq!(parts_of(&how(&both)), Some(vec!["/a/Sonic the Hedgehog 3 (USA).zip".into(), "/b/Sonic & Knuckles (World).md".into(), "/b/c.bin".into()]));
        assert_eq!((called(&both.path).as_deref(), called(&cart.path)), (Some("Sonic the Hedgehog & Knuckles 3"), None));
        assert!(!crate::remote::is_remote(&joined(&dirs, &game("sftp://h/a/S.md", "S"), &cart).path));
    }

    #[test]
    fn in_memory() {
        let root = std::env::temp_dir().join(format!("rfe-lockon-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let files = [root.join("a.md"), root.join("b.md")];
        files.iter().zip([7u8, 8]).for_each(|(f, b)| std::fs::write(f, vec![b; 1024]).unwrap());
        let name = root.join("a LOCKON b.md");
        begin(&name, &files).unwrap();
        let both = find(&name).unwrap();
        end();
        assert!(find(&name).is_none() && !name.exists());
        // Twice: each reads it from its start.
        for _ in 0..2 {
            let data = std::fs::read(&both.path).unwrap();
            assert_eq!((data.len(), data[0], data[1024], data[ROOM]), (ROOM + 1024, 8, 0xff, 7));
        }
        let path = both.path.clone();
        drop(both);
        // Another test may have opened something of that number by now.
        assert!(!std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == ROOM as u64 + 1024));
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(spoken("Sonic the Hedgehog 3 LOCKON Sonic & Knuckles"), "Sonic the Hedgehog & Knuckles 3");
    }

    #[test]
    fn images() {
        let mut second = vec![2; 1 << 20];
        second[0x180..0x18e].copy_from_slice(b"GM 00001051-02");
        let (cart, chip) = (vec![1; ROOM], vec![3; CHIP as usize]);
        let both = image(second, cart.clone(), &chip);
        assert_eq!((both.len(), both[0], both[ROOM], both[CHIP_AT]), (0x340000, 1, 2, 3));
        assert_eq!(image(vec![4; 512 << 10], cart.clone(), &chip).len(), ROOM + (512 << 10));
        // Only half of a large one is in sight.
        assert_eq!(image(vec![4; 4 << 20], cart, &chip).len(), 2 * ROOM);
        let mut copied = vec![0; 512];
        copied.extend((0..32768u32).map(|i| if i % 16384 < 8192 { 5 } else { 6 }));
        assert!(plain(copied).chunks(2).all(|w| w == [6, 5]));
    }
}
