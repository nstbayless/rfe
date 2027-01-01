//! 3DS games as their cores want them: decrypted, and without the archive (.cia) around them. No copy is made. The core opens the
//! file, and gets each part of it decrypted as it reads that. On Android through libretro's file system (`vfs`); elsewhere Azahar
//! opens files by itself, so its library gets our functions in place of the system's (`give`).
//! rfe has no keys. They are read from a file in the BIOS folder, see `Keys`.
use crate::content::Content;
use crate::cores::Dirs;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use gamechecker::headers::Cia;
use gamechecker::readers::{FileSrc, Source};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

const UNIT: u64 = 0x200;
/// Which part of a file that is
const MANUAL: u16 = 1;
pub const KEY_FILE: &str = "aes_keys.txt";
/// Some later games have a further key of their own, a seed, that the console got from the shop. Only they need this.
pub const SEED_FILE: &str = "seeddb.bin";
/// Neither is larger than this.
pub const KEYS_SIZE: u64 = 1 << 20;

/// Which of the two files this is, by its name
pub fn kind(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?;
    [KEY_FILE, SEED_FILE].into_iter().find(|n| name.eq_ignore_ascii_case(n))
}

/// Puts one of them that was found among the games, here or on a server, into the BIOS folder. The user's own there stay.
pub fn save_keys(dirs: &Dirs, file: &str, keys: &[u8]) -> Result<(), String> {
    let to = dirs.system.join(file);
    let is_empty = if file == SEED_FILE { seeds(keys).is_empty() } else { Keys::of(&String::from_utf8_lossy(keys)).is_empty() };
    if to.is_file() || is_empty {
        return Ok(());
    }
    std::fs::create_dir_all(&dirs.system).and_then(|()| crate::cores::write_atomic(&to, keys)).map_err(|e| format!("{}: {e}", to.display()))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keys {
    /// KeyX, by slot
    slots: HashMap<u8, u128>,
    generator: Option<u128>,
    /// For the keys in tickets, by number
    common: HashMap<u8, u128>,
    /// By the game's number
    seeds: HashMap<u64, [u8; 16]>,
}

/// What is in such a file: how many there are, and for each the game's number, its seed and 8 bytes of nothing
fn seeds(file: &[u8]) -> HashMap<u64, [u8; 16]> {
    let count = file.get(..4).map_or(0, |n| le(n, 0)) as usize;
    file.get(16..).unwrap_or_default().chunks_exact(32).take(count).map(|s| (u64::from_le_bytes(s[..8].try_into().unwrap()), s[8..24].try_into().unwrap())).collect()
}

impl Keys {
    pub fn find(dirs: &Dirs) -> Keys {
        let read = |file: &str| std::fs::read(dirs.system.join(file)).unwrap_or_default();
        Keys { seeds: seeds(&read(SEED_FILE)), ..Keys::of(&String::from_utf8_lossy(&read(KEY_FILE))) }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty() || self.generator.is_none()
    }

    /// Lines as in Citra's file: slot0x2CKeyX=..., generator=..., common0=... That last one is half of a key, for slot0x3DKeyX;
    /// common0N is a whole one. What comes first counts: those of developers' consoles may follow, by the same names.
    fn of(text: &str) -> Keys {
        let number = |t: &str| u8::from_str_radix(t.trim_start_matches("0x"), 16).ok();
        let (mut keys, mut halves) = (Keys::default(), Vec::new());
        for (name, key) in text.lines().filter_map(|l| l.split_once('=')) {
            let (name, key) = (name.trim().to_lowercase(), key.trim());
            let Some(key) = Some(key).filter(|k| k.len() == 32).and_then(|k| u128::from_str_radix(k, 16).ok()) else { continue };
            if let Some(slot) = name.strip_prefix("slot").and_then(|n| number(n.strip_suffix("keyx")?)) {
                keys.slots.entry(slot).or_insert(key);
            } else if name == "generator" {
                keys.generator.get_or_insert(key);
            } else if let Some(n) = name.strip_prefix("common") {
                match n.strip_suffix('n') {
                    Some(n) => drop(number(n).map(|n| *keys.common.entry(n).or_insert(key))),
                    None => halves.extend(number(n).map(|n| (n, key))),
                }
            }
        }
        for (n, half) in halves {
            if let Some(key) = keys.key(0x3D, half) {
                keys.common.entry(n).or_insert(key);
            }
        }
        keys
    }

    /// As the console's hardware makes a key of two halves
    fn key(&self, slot: u8, y: u128) -> Option<u128> {
        Some((self.slots.get(&slot)?.rotate_left(2) ^ y).wrapping_add(self.generator?).rotate_left(87))
    }
}

/// A stretch that is encrypted by a counter, which is `counter` at `from`
struct Layer {
    from: u64,
    end: u64,
    key: Aes128,
    counter: u128,
}

/// A game's file as a core is to see it
pub struct Unlocked {
    file: File,
    path: PathBuf,
    /// A cartridge's image, with several parts
    is_card: bool,
    /// Where it begins in the file
    start: u64,
    size: u64,
    /// The archive's own encryption: each block goes by the one before, the first by this
    whole: Option<(Aes128, [u8; 16])>,
    layers: Vec<Layer>,
    /// Single bytes that are changed: in the headers it says that it is not encrypted.
    changes: Vec<(u64, u8)>,
}

fn aes(key: u128) -> Aes128 {
    Aes128::new(&GenericArray::from(key.to_be_bytes()))
}

fn le(data: &[u8], at: usize) -> u64 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as u64
}

impl Unlocked {
    /// Ok(None): cores can read the file as it is, or it is none of a 3DS.
    pub fn open(path: &Path, keys: impl FnOnce() -> Keys) -> Result<Option<Unlocked>, String> {
        Unlocked::part(path, 0, keys)
    }

    /// The manual that is in the game's file, in the console's own form (see `leaflet`)
    pub fn manual(path: &Path, keys: impl FnOnce() -> Keys) -> Option<Vec<u8>> {
        let part = Unlocked::part(path, MANUAL, keys).ok()??;
        let head = part.read(0, UNIT as usize).ok()?;
        let files = le(&head, 0x1B0) * UNIT;
        if files == 0 {
            return None;
        }
        // Its files (RomFS): after the checksums, in blocks, a header that says where the names and the contents are
        let top = part.read(files, 0x60).ok()?;
        let block = 1u64.checked_shl(le(&top, 0x4C) as u32).filter(|b| (16..=1 << 20).contains(b))?;
        let files = files + (0x60 + le(&top, 8)).next_multiple_of(block);
        let places = part.read(files, 0x28).ok()?;
        let (names, long, contents) = (files + le(&places, 0x1C), le(&places, 0x20), files + le(&places, 0x24));
        let names = part.read(names, long.min(1 << 16) as usize).ok()?;
        let mut at = 0;
        while at + 0x20 <= names.len() {
            let (from, size, name) = (le(&names, at + 8), le(&names, at + 16), le(&names, at + 28) as usize);
            let is: Vec<u8> = names.get(at + 32..at + 32 + name)?.iter().copied().filter(|b| *b != 0).collect();
            if is.eq_ignore_ascii_case(b"Manual.bcma") {
                return part.read(contents + from, usize::try_from(size).ok().filter(|s| *s < 1 << 28)?).ok();
            }
            at += 32 + name.next_multiple_of(4);
        }
        None
    }

    /// `number`: of a part of the file. 0 is the game, of a cartridge's image with all others.
    fn part(path: &Path, number: u16, keys: impl FnOnce() -> Keys) -> Result<Option<Unlocked>, String> {
        let failed = |e: io::Error| format!("{}: {e}", path.display());
        let source = FileSrc(path.into());
        let cia = Cia::of(&source);
        if cia.is_none() && number == 0 && !crate::cartridge::is_encrypted(&source) {
            return Ok(None);
        }
        let file = File::open(path).map_err(failed)?;
        let size = file.metadata().map_err(failed)?.len();
        let mut game = Unlocked { file, path: path.into(), is_card: false, start: 0, size, whole: None, layers: Vec::new(), changes: Vec::new() };
        let mut keys = Some(keys);
        let mut found = None;
        let mut keys = || found.get_or_insert_with(|| keys.take().map(|k| k()).unwrap_or_default()).clone();
        let cut = || t!("The file is damaged or incomplete.").to_string();
        if let Some(cia) = cia {
            let list = source.read_at(cia.tmd, 0xB04 + 0x30 * 64);
            if list.len() < 0xB34 {
                return Err(cut());
            }
            match u32::from_be_bytes(list[0x18C..0x190].try_into().unwrap()) {
                0x4000E => return Err(t!("This is an update for a game, not a game.").into()),
                0x4008C => return Err(t!("This is downloadable content for a game, not a game.").into()),
                _ => {}
            }
            let count = u16::from_be_bytes([list[0x1DE], list[0x1DF]]) as usize;
            let mut found = None;
            let mut start = cia.content;
            for item in list[0xB04..].chunks_exact(0x30).take(count) {
                let size = u64::from_be_bytes(item[8..16].try_into().unwrap());
                if item[4..6] == number.to_be_bytes() {
                    found = Some((start, size, item));
                    break;
                }
                start = start.checked_add(size).and_then(|s| s.checked_next_multiple_of(64)).ok_or_else(cut)?;
            }
            let Some((start, long, item)) = found else { return if number == 0 { Err(cut()) } else { Ok(None) } };
            (game.start, game.size) = (start, long);
            if game.start.checked_add(game.size).is_none_or(|end| size < end) || game.size < UNIT {
                return Err(cut());
            }
            // Some say that they are encrypted and are not.
            if item[7] & 1 != 0 && source.read_at(start + 0x100, 4) != b"NCCH" {
                let ticket = cia.tmd - ticket_size(&source);
                let t = source.read_at(ticket, 0x200);
                if t.len() < 0x200 {
                    return Err(cut());
                }
                let common = *keys().common.get(&t[0x1F1]).ok_or_else(no_keys)?;
                let mut title = GenericArray::clone_from_slice(&t[0x1BF..0x1CF]);
                aes(common).decrypt_block(&mut title);
                let mut key = u128::from_be_bytes(title.into());
                key ^= (u64::from_be_bytes(t[0x1DC..0x1E4].try_into().unwrap()) as u128) << 64;
                let mut first = [0; 16];
                first[..2].copy_from_slice(&item[4..6]);
                game.whole = Some((aes(key), first));
            }
            game.unlock_part(0, &mut keys)?;
        } else {
            let head = game.read(0, UNIT as usize).map_err(failed)?;
            if head[0x100..0x104] == *b"NCSD" {
                game.is_card = true;
                if number > 0 {
                    let n = number as usize * 8;
                    (game.start, game.size) = (le(&head, 0x120 + n) * UNIT, le(&head, 0x124 + n) * UNIT);
                    if game.size < UNIT || game.start + game.size > size {
                        return Ok(None);
                    }
                    game.unlock_part(0, &mut keys)?;
                    return Ok(Some(game));
                }
                for n in 0..8 {
                    let (at, long) = (le(&head, 0x120 + n * 8) * UNIT, le(&head, 0x124 + n * 8) * UNIT);
                    if at > 0 && long > 0 && at + UNIT <= size {
                        match game.unlock_part(at, &mut keys) {
                            // Without the manual or an update for the console it can still be played.
                            Err(e) if n == 0 => return Err(e),
                            _ => {}
                        }
                    }
                }
            } else if number > 0 {
                return Ok(None);
            } else {
                game.unlock_part(0, &mut keys)?;
            }
        }
        Ok(Some(game))
    }

    /// Finds out how the part (NCCH) that begins there is encrypted.
    fn unlock_part(&mut self, at: u64, keys: &mut dyn FnMut() -> Keys) -> Result<(), String> {
        let failed = |e: io::Error| e.to_string();
        let h = self.read(at, UNIT as usize).map_err(failed)?;
        if h[0x100..0x104] != *b"NCCH" {
            // With a wrong key this is noise.
            return Err(if self.whole.is_some() { wrong_keys() } else { t!("The file is damaged or incomplete.").to_string() });
        }
        if h[0x18F] & 4 != 0 {
            return Ok(());
        }
        let changes = [(at + 0x18B, 0), (at + 0x18F, h[0x18F] & !0x21 | 4)];
        let exefs = (at + le(&h, 0x1A0) * UNIT, le(&h, 0x1A4) * UNIT);
        let romfs = (at + le(&h, 0x1B0) * UNIT, le(&h, 0x1B4) * UNIT);
        // Some are decrypted but do not say so.
        if exefs.1 > 0 && [&b".code\0\0\0"[..], b"icon\0\0\0\0", b"banner\0\0"].contains(&&self.read(exefs.0, 8).map_err(failed)?[..]) {
            self.changes.extend(changes);
            return Ok(());
        }
        let (first, second) = if h[0x18F] & 1 != 0 {
            (0, 0)
        } else {
            let slot = match h[0x18B] { 0 => 0x2C, 1 => 0x25, 0xA => 0x18, 0xB => 0x1B, _ => return Err(t!("The encryption of this game is not known.").into()) };
            let (keys, y) = (keys(), u128::from_be_bytes(h[..16].try_into().unwrap()));
            let first = keys.key(0x2C, y).ok_or_else(no_keys)?;
            let mut other = y;
            if h[0x18F] & 0x20 != 0 {
                let seed = keys.seeds.get(&u64::from_le_bytes(h[0x118..0x120].try_into().unwrap())).ok_or_else(|| t!("This game needs a key of its own, which is not in the BIOS folder ({file}).", file = SEED_FILE))?;
                // The header tells whether it is the right one.
                if Sha256::new().chain_update(seed).chain_update(&h[0x118..0x120]).finalize()[..4] != h[0x114..0x118] {
                    return Err(wrong_keys());
                }
                other = u128::from_be_bytes(Sha256::new().chain_update(&h[..16]).chain_update(seed).finalize()[..16].try_into().unwrap());
            }
            (first, keys.key(slot, other).ok_or_else(no_keys)?)
        };
        if h[0x112] == 1 {
            return Err(t!("The encryption of this game is not known.").into());
        }
        let id = u64::from_le_bytes(h[0x108..0x110].try_into().unwrap()) as u128;
        let counter = |kind: u128| id << 64 | kind << 56;
        let mut layers = Vec::new();
        let mut add = |from: u64, long: u64, key: u128, counter: u128| layers.push(Layer { from, end: from + long, key: aes(key), counter });
        if le(&h, 0x180) > 0 {
            add(at + UNIT, 0x800, first, counter(1));
            // There is a checksum of it, by which a wrong key is known.
            let mut start = self.read(at + UNIT, 0x400).map_err(failed)?;
            apply(&aes(first), counter(1), &mut start);
            if Sha256::digest(&start)[..] != h[0x160..0x180] {
                return Err(wrong_keys());
            }
        }
        if exefs.1 > 0 {
            add(exefs.0, UNIT, first, counter(2));
            let mut table = self.read(exefs.0, UNIT as usize).map_err(failed)?;
            apply(&aes(first), counter(2), &mut table);
            // All but the pictures have the newer key. What lies between files is of no matter.
            for f in table[..0xA0].chunks_exact(16).filter(|f| f[0] != 0) {
                let (from, long) = (UNIT + le(f, 8), le(f, 12));
                if from % 16 != 0 || from + long > exefs.1 {
                    return Err(wrong_keys());
                }
                let key = if f.starts_with(b"icon\0") || f.starts_with(b"banner\0") { first } else { second };
                add(exefs.0 + from, long, key, counter(2) + from as u128 / 16);
            }
        }
        if romfs.1 > 0 {
            let mut start = self.read(romfs.0, 16).map_err(failed)?;
            if start[..4] != *b"IVFC" {
                apply(&aes(second), counter(3), &mut start);
                if start[..4] != *b"IVFC" {
                    return Err(wrong_keys());
                }
                add(romfs.0, romfs.1, second, counter(3));
            }
        }
        self.layers.extend(layers);
        self.changes.extend(changes);
        Ok(())
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    fn read(&self, at: u64, n: usize) -> io::Result<Vec<u8>> {
        let mut data = vec![0; n];
        if self.read_at(at, &mut data)? < n { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(data) }
    }

    fn write_to(&self, path: &Path) -> io::Result<()> {
        let mut to = File::create(path)?;
        let (mut data, mut at) = (vec![0; 4 << 20], 0);
        while at < self.size {
            let n = self.read_at(at, &mut data)?;
            io::Write::write_all(&mut to, &data[..n])?;
            at += n as u64;
        }
        Ok(())
    }

    /// As much of it as there is
    pub fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        let n = (out.len() as u64).min(self.size.saturating_sub(at)) as usize;
        if n == 0 {
            return Ok(0);
        }
        // Whole blocks, and for the archive's encryption the one before
        let from = at & !15;
        let end = (at + n as u64).next_multiple_of(16).min(self.size);
        let before = if self.whole.is_some() && from > 0 { 16 } else { 0 };
        let mut data = vec![0u8; (end - from) as usize + before];
        self.file.read_exact_at(&mut data, self.start + from - before as u64)?;
        if let Some((key, first)) = &self.whole {
            let mut last = if before > 0 { data[..16].try_into().unwrap() } else { *first };
            let old = data.clone();
            let whole = data.len() / 16 * 16;
            key.decrypt_blocks(blocks(&mut data[before..whole]));
            for (to, from) in data[before..whole].chunks_exact_mut(16).zip(old[before..].chunks_exact(16)) {
                to.iter_mut().zip(last).for_each(|(a, b)| *a ^= b);
                last = from.try_into().unwrap();
            }
        }
        let data = &mut data[before..];
        for l in self.layers.iter().filter(|l| l.from < end && l.end > from) {
            let (a, b) = (l.from.max(from), l.end.min(end));
            // All begin at a multiple of 16.
            apply(&l.key, l.counter.wrapping_add((a - l.from) as u128 / 16), &mut data[(a - from) as usize..(b - from) as usize]);
        }
        for (place, to) in self.changes.iter().filter(|c| (from..end).contains(&c.0)) {
            data[(place - from) as usize] = *to;
        }
        let skip = (at - from) as usize;
        out[..n].copy_from_slice(&data[skip..skip + n]);
        Ok(n)
    }
}

fn ticket_size(source: &dyn Source) -> u64 {
    le(&source.read_at(12, 4), 0).next_multiple_of(64)
}

fn wrong_keys() -> String {
    t!("The keys in the BIOS folder do not fit this game.").into()
}

fn no_keys() -> String {
    t!("This game is encrypted, and its keys are not in the BIOS folder ({file}).", file = KEY_FILE)
}

fn blocks(data: &mut [u8]) -> &mut [aes::Block] {
    // SAFETY: a block is 16 bytes, without any alignment.
    unsafe { std::slice::from_raw_parts_mut(data.as_mut_ptr().cast(), data.len() / 16) }
}

/// Encrypts or decrypts, which are the same.
fn apply(key: &Aes128, mut counter: u128, data: &mut [u8]) {
    let mut pad = [0u8; 4096];
    for part in data.chunks_mut(4096) {
        let n = part.len().next_multiple_of(16);
        for p in pad[..n].chunks_exact_mut(16) {
            p.copy_from_slice(&counter.to_be_bytes());
            counter = counter.wrapping_add(1);
        }
        key.encrypt_blocks(blocks(&mut pad[..n]));
        part.iter_mut().zip(&pad).for_each(|(a, b)| *a ^= b);
    }
}

/// Can this game be played? For one that is encrypted. Only as much of it is read and decrypted as tells whether the keys fit. If it is not here, keys are all that is known of.
pub fn can_open(dirs: &Dirs, game: &Path) -> bool {
    let keys = Keys::find(dirs);
    !keys.is_empty() && (!game.is_file() || Unlocked::open(game, || keys).is_ok())
}

/// The one that is being played
static NOW: Mutex<Option<Arc<Unlocked>>> = Mutex::new(None);

fn now() -> Option<Arc<Unlocked>> {
    NOW.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Before the core loads this. A core that does not read through here gets a decrypted copy, for as long as the game runs.
pub fn begin(dirs: &Dirs, core: &str, content: &mut Content) -> Result<(), String> {
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let Some(game) = Unlocked::open(&content.path, || Keys::find(dirs))? else { return Ok(()) };
    if is_for(core) {
        *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(game));
        return Ok(());
    }
    let name = Path::new(content.path.file_stem().unwrap_or_default()).as_os_str().to_owned();
    let mut to = content.place(&dirs.cache)?.join(name).into_os_string();
    to.push(if game.is_card { "-decrypted.cci" } else { "-decrypted.cxi" });
    game.write_to(Path::new(&to)).map_err(|e| format!("{}: {e}", Path::new(&to).display()))?;
    content.path = to.into();
    Ok(())
}

/// The next game may be one. It is only known for sure when its core is there, but the core asks for libretro's file system
/// as soon as it is.
static EXPECTED: AtomicBool = AtomicBool::new(false);

/// Before the core itself is loaded
pub fn expect(system: &str, rom: &Path) {
    let source = FileSrc(rom.into());
    let is_archive = || ["zip", "7z"].contains(&gamechecker::readers::ext_of(&rom.to_string_lossy()).as_str());
    EXPECTED.store(system == "3ds" && (is_archive() || Cia::of(&source).is_some() || crate::cartridge::is_encrypted(&source)), Relaxed);
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn is_active() -> bool {
    EXPECTED.load(Relaxed) || now().is_some()
}

pub fn find(path: &Path) -> Option<Arc<Unlocked>> {
    now().filter(|g| g.path == path)
}

fn is_for(core: &str) -> bool {
    ["azahar", "citra"].contains(&core)
}

/// Has a core that was just loaded open files here. `within`: anything in it
#[cfg(target_os = "android")]
pub fn give(_: *const std::ffi::c_void, _: &Path) {}

#[cfg(not(target_os = "android"))]
pub use hooks::give;

#[cfg(not(target_os = "android"))]
mod hooks {
    use super::*;
    use std::ffi::{c_char, c_int, c_void, CStr, OsStr};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;

    #[repr(C)]
    struct Functions {
        read: unsafe extern "C" fn(*mut c_void, *mut c_char, usize) -> isize,
        write: Option<unsafe extern "C" fn(*mut c_void, *const c_char, usize) -> isize>,
        seek: unsafe extern "C" fn(*mut c_void, *mut i64, c_int) -> c_int,
        close: unsafe extern "C" fn(*mut c_void) -> c_int,
    }

    extern "C" {
        fn fopencookie(cookie: *mut c_void, mode: *const c_char, functions: Functions) -> *mut libc::FILE;
    }

    struct Opened {
        game: Arc<Unlocked>,
        /// Only so that no other file has its number
        file: File,
        at: u64,
    }

    /// Those that are open: which `FILE` it is, its number, and the game
    static OPEN: Mutex<Vec<(usize, c_int, Arc<Unlocked>)>> = Mutex::new(Vec::new());

    pub fn give(within: *const c_void, library: &Path) {
        let name = library.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !["azahar", "citra"].iter().any(|c| name.starts_with(c)) {
            return;
        }
        // SAFETY: nothing of it runs yet, and these are called just as the functions they replace.
        let n = unsafe {
            crate::netplay::clock::replace_calls(within, |name| Some(match name {
                b"fopen" | b"fopen64" => fopen as *const c_void,
                b"fileno" => fileno as *const c_void,
                b"pread" | b"pread64" => pread as *const c_void,
                _ => return None,
            }))
        };
        if std::env::var_os("RFE_VERBOSE").is_some() {
            eprintln!("rfe: 3DS: {n} functions of the core open files here");
        }
    }

    unsafe extern "C" fn fopen(path: *const c_char, mode: *const c_char) -> *mut libc::FILE {
        let game = if path.is_null() || mode.is_null() { None } else { find(Path::new(OsStr::from_bytes(CStr::from_ptr(path).to_bytes()))) };
        let Some(game) = game else { return libc::fopen(path, mode) };
        // It is not written to.
        let Some(file) = game.file.try_clone().ok().filter(|_| !CStr::from_ptr(mode).to_bytes().iter().any(|b| b"wa+".contains(b))) else { return std::ptr::null_mut() };
        let number = file.as_raw_fd();
        let cookie = Box::into_raw(Box::new(Opened { game: game.clone(), file, at: 0 }));
        let stream = fopencookie(cookie.cast(), c"rb".as_ptr(), Functions { read, write: None, seek, close });
        if stream.is_null() {
            drop(Box::from_raw(cookie));
        } else {
            OPEN.lock().unwrap_or_else(|e| e.into_inner()).push((stream as usize, number, game));
        }
        stream
    }

    unsafe extern "C" fn read(cookie: *mut c_void, to: *mut c_char, n: usize) -> isize {
        let f = &mut *cookie.cast::<Opened>();
        match f.game.read_at(f.at, std::slice::from_raw_parts_mut(to.cast(), n)) {
            Ok(n) => {
                f.at += n as u64;
                n as isize
            }
            Err(_) => -1,
        }
    }

    unsafe extern "C" fn seek(cookie: *mut c_void, by: *mut i64, from: c_int) -> c_int {
        let f = &mut *cookie.cast::<Opened>();
        let base = match from { libc::SEEK_SET => 0, libc::SEEK_CUR => f.at, _ => f.game.size() };
        let Some(at) = base.checked_add_signed(*by) else { return -1 };
        (f.at, *by) = (at, at as i64);
        0
    }

    unsafe extern "C" fn close(cookie: *mut c_void) -> c_int {
        let f = Box::from_raw(cookie.cast::<Opened>());
        // Before its number is free again
        OPEN.lock().unwrap_or_else(|e| e.into_inner()).retain(|o| o.1 != f.file.as_raw_fd());
        0
    }

    unsafe extern "C" fn fileno(stream: *mut libc::FILE) -> c_int {
        let known = OPEN.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|o| o.0 == stream as usize).map(|o| o.1);
        known.unwrap_or_else(|| libc::fileno(stream))
    }

    unsafe extern "C" fn pread(number: c_int, to: *mut c_void, n: usize, at: i64) -> isize {
        let known = OPEN.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|o| o.1 == number).map(|o| o.2.clone());
        match known {
            Some(game) if at >= 0 => game.read_at(at as u64, std::slice::from_raw_parts_mut(to.cast(), n)).map_or(-1, |n| n as isize),
            _ => libc::pread64(number, to, n, at),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// As Azahar reads
        #[test]
        fn streams() {
            let path = std::env::temp_dir().join(format!("rfe-unlock-hooks-{}.cia", std::process::id()));
            let (locked, plain) = super::super::tests::cia(0xA);
            std::fs::write(&path, locked).unwrap();
            let game = Unlocked::open(&path, super::super::tests::keys).unwrap().unwrap();
            *NOW.lock().unwrap() = Some(Arc::new(game));
            let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            unsafe {
                assert!(fopen(name.as_ptr(), c"rb+".as_ptr()).is_null());
                let f = fopen(name.as_ptr(), c"rb".as_ptr());
                assert_eq!((libc::fseeko(f, 0, libc::SEEK_END), libc::ftello(f)), (0, plain.len() as i64));
                let mut some = vec![0u8; 777];
                assert_eq!((libc::fseeko(f, 0x1234, libc::SEEK_SET), libc::fread(some.as_mut_ptr().cast(), 1, 777, f)), (0, 777));
                assert!(some == plain[0x1234..0x1234 + 777]);
                assert_eq!(pread(fileno(f), some.as_mut_ptr().cast(), 777, 0x2345), 777);
                assert!(some == plain[0x2345..0x2345 + 777] && libc::ftello(f) == 0x1234 + 777);
                libc::fclose(f);
            }
            assert!(OPEN.lock().unwrap().is_empty());
            *NOW.lock().unwrap() = None;
            std::fs::remove_file(path).unwrap();
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const TITLE: u64 = 0x0004_0000_0012_5500;
    const SEED: [u8; 16] = *b"a seed of a game";
    /// Made up
    const KEYS: &str = "# a comment\nslot0x2CKeyX=000102030405060708090a0b0c0d0e0f\nslot0x18KeyX = 303132333435363738393A3B3C3D3E3F\r\nslot0x2CKeyY=00\n\
            generator=202122232425262728292a2b2c2d2e2f\ncommon1N=404142434445464748494A4B4C4D4E4F\ncommon0=50\n";

    pub fn keys() -> Keys {
        let file = [&2u32.to_le_bytes()[..], &[0; 12], &[7; 32], &TITLE.to_le_bytes(), &SEED, &[0; 8], &[9; 32]].concat();
        Keys { seeds: seeds(&file), ..Keys::of(KEYS) }
    }

    #[test]
    fn reads_keys() {
        let k = keys();
        assert_eq!((k.seeds.len(), k.seeds[&TITLE], seeds(b"").len(), seeds(&[9; 40]).len()), (2, SEED, 0, 0));
        let k = Keys { seeds: HashMap::new(), ..k };
        assert_eq!((k.slots[&0x2C] >> 96, k.slots[&0x18] >> 96, k.slots.len(), k.common[&1] >> 96, k.common.len()), (0x00010203, 0x30313233, 2, 0x40414243, 1));
        assert!(Keys::of("").is_empty() && Keys::of("slot0x2CKeyX=000102030405060708090a0b0c0d0e0f").is_empty() && !k.is_empty());
        let both = Keys::of(&["Retail 3DS\n", KEYS, "\n\nDev 3DS\n", &KEYS.replace("0c0d", "ffff").replace("3233", "ffff").replace("4647", "ffff")].concat());
        assert_eq!(both, k);
        // 0x3D makes a whole one of a half.
        let half = Keys::of("common2=00000000000000000000000000000001\nslot0x3DKeyX=00000000000000000000000000000000\ngenerator=00000000000000000000000000000000");
        assert_eq!(half.common[&2], 1 << 87);
    }

    /// Added to `method`: with a seed
    const SEEDED: u8 = 0x80;

    /// A game and how a core is to see it. `method`: 0, or that of newer games
    fn part(method: u8) -> (Vec<u8>, Vec<u8>) {
        let mut g: Vec<u8> = (0..0x6000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        let mut put = |at: usize, data: &[u8]| g[at..at + data.len()].copy_from_slice(data);
        put(0x100, b"NCCH");
        put(0x108, &0x0004_0000_0012_5500u64.to_le_bytes());
        put(0x112, &[2, 0]);
        for (at, n) in [(0x180, 0x400u32), (0x1A0, 8), (0x1A4, 9), (0x1B0, 0x18), (0x1B4, 0x10)] {
            put(at, &n.to_le_bytes());
        }
        put(0x188, &[0, 0, 0, 0, 1, 3, 0, 4]);
        put(0x1000, &[0; 0x200]);
        for (i, (name, at, long)) in [(&b".code"[..], 0u32, 0x345u32), (b"banner", 0x400, 0x100), (b"icon", 0x600, 0x200)].into_iter().enumerate() {
            put(0x1000 + i * 16, name);
            put(0x1008 + i * 16, &at.to_le_bytes());
            put(0x100C + i * 16, &long.to_le_bytes());
        }
        put(0x3000, b"IVFC");
        let sum = Sha256::digest(&g[0x200..0x600]);
        g[0x160..0x180].copy_from_slice(&sum);
        g[0x118..0x120].copy_from_slice(&TITLE.to_le_bytes());
        let seeded = method & SEEDED != 0;
        let method = method & !SEEDED;
        if seeded {
            let sum = Sha256::digest([&SEED[..], &TITLE.to_le_bytes()].concat());
            g[0x114..0x118].copy_from_slice(&sum[..4]);
        }
        let plain = g.clone();
        (g[0x18B], g[0x18F]) = (method, if seeded { 0x20 } else { 0 });
        let (k, y) = (keys(), u128::from_be_bytes(g[..16].try_into().unwrap()));
        let (first, second) = (aes(k.key(0x2C, y).unwrap()), aes(k.key(if method == 0 { 0x2C } else { 0x18 }, if seeded { u128::from_be_bytes(Sha256::digest([&g[..16], &SEED].concat())[..16].try_into().unwrap()) } else { y }).unwrap()));
        let counter = |kind: u128| 0x0004_0000_0012_5500 << 64 | kind << 56;
        apply(&first, counter(1), &mut g[0x200..0xA00]);
        apply(&first, counter(2), &mut g[0x1000..0x1200]);
        for (key, at, long) in [(&second, 0x1200, 0x345), (&first, 0x1600, 0x100), (&first, 0x1800, 0x200)] {
            apply(key, counter(2) + (at as u128 - 0x1000) / 16, &mut g[at..at + long]);
        }
        apply(&second, counter(3), &mut g[0x3000..0x5000]);
        (g, plain)
    }

    pub fn cia(method: u8) -> (Vec<u8>, Vec<u8>) {
        let (mut game, plain) = part(method);
        let (ticket, list) = (0x2040, 0x2040 + 0x380);
        let mut c = vec![0u8; list + 0xB40];
        for (at, n) in [(0, 0x2020u32), (12, 0x350), (16, 0xB34), (24, game.len() as u32)] {
            c[at..at + 4].copy_from_slice(&n.to_le_bytes());
        }
        let id = 0x0004_0000_0012_5500u64.to_be_bytes();
        let title = 0x0f0e0d0c0b0a09080706050403020100u128;
        let mut sealed = GenericArray::from((title ^ (u64::from_be_bytes(id) as u128) << 64).to_be_bytes());
        aes(keys().common[&1]).encrypt_block(&mut sealed);
        c[ticket + 0x1BF..ticket + 0x1CF].copy_from_slice(&sealed);
        c[ticket + 0x1DC..ticket + 0x1E4].copy_from_slice(&id);
        c[ticket + 0x1F1] = 1;
        c[list + 0x18C..list + 0x194].copy_from_slice(&id);
        c[list + 0x1DF] = 1;
        c[list + 0xB0B] = 1;
        c[list + 0xB0C..list + 0xB14].copy_from_slice(&(game.len() as u64).to_be_bytes());
        let mut last = [0u8; 16];
        for b in game.chunks_exact_mut(16) {
            b.iter_mut().zip(last).for_each(|(a, b)| *a ^= b);
            aes(title).encrypt_block(GenericArray::from_mut_slice(b));
            last = (&*b).try_into().unwrap();
        }
        c.extend(game);
        (c, plain)
    }

    #[test]
    fn is_expected() {
        let path = std::env::temp_dir().join(format!("rfe-unlock-expected-{}", std::process::id()));
        let of = |system: &str, data: &[u8]| {
            std::fs::write(&path, data).unwrap();
            expect(system, &path);
            EXPECTED.load(Relaxed)
        };
        let (locked, plain) = part(0);
        assert_eq!([of("3ds", &cia(0).0), of("3ds", &locked), of("3ds", &plain), of("nds", &locked)], [true, true, false, false]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn decrypts() {
        let path = std::env::temp_dir().join(format!("rfe-unlock-{}", std::process::id()));
        let open = |data: &[u8], keys: &dyn Fn() -> Keys| {
            std::fs::write(&path, data).unwrap();
            Unlocked::open(&path, keys)
        };
        for method in [0, 0xA, 0xA | SEEDED] {
            let (locked, plain) = part(method);
            assert!(open(&plain, &keys).unwrap().is_none());
            let mut card = vec![0u8; 0x4000];
            card[0x100..0x104].copy_from_slice(b"NCSD");
            (card[0x120], card[0x124]) = (0x20, 0x30);
            let whole = [&card[..], &plain].concat();
            for (file, wanted) in [(locked.clone(), &plain), (cia(method).0, &plain), ([&card[..], &locked].concat(), &whole)] {
                let game = open(&file, &keys).unwrap().unwrap();
                // What lies between the files of the program may be anything.
                let same = |from: usize, got: &[u8]| {
                    let shift = wanted.len() - plain.len();
                    got.iter().enumerate().all(|(i, b)| *b == wanted[from + i] || [0x1545..0x1600, 0x1700..0x1800, 0x1A00..0x2200].iter().any(|r| r.contains(&(from + i).wrapping_sub(shift))))
                };
                assert!(game.size() == wanted.len() as u64 && same(0, &game.read(0, wanted.len()).unwrap()));
                for (at, n) in [(0, 1), (0x18F, 1), (0x3001, 30), (0x1FF, 0x900), (0x13FF, 3), (0x2FF1, 0x1234), (0x5001, 0x1FF)] {
                    assert!(same(at, &game.read(at as u64, n).unwrap()), "{at:x} {n}");
                }
                let copy = path.with_extension("copy");
                game.write_to(&copy).unwrap();
                assert!(same(0, &std::fs::read(&copy).unwrap()) && !crate::cartridge::is_encrypted(&FileSrc(copy.clone())));
                std::fs::remove_file(copy).unwrap();
                assert!(game.read_at(game.size() - 5, &mut [0; 9]).unwrap() == 5 && game.read_at(game.size(), &mut [0; 9]).unwrap() == 0);
                assert!(open(&file, &Keys::default).is_err());
                let wrong = || Keys { generator: Some(5), common: [(1, 7)].into(), ..keys() };
                assert!(open(&file, &wrong).is_err());
            }
        }
        // Without its seed, and with a wrong one
        let (seeded, _) = part(0xA | SEEDED);
        assert!(open(&seeded, &|| Keys { seeds: HashMap::new(), ..keys() }).is_err_and(|e| e.contains(SEED_FILE)));
        assert!(open(&seeded, &|| Keys { seeds: [(TITLE, [1; 16])].into(), ..keys() }).is_err());
        // Cut off, and no game
        let (mut file, _) = cia(0);
        assert!(open(&file[..file.len() - 1], &keys).is_err());
        file[0x2040 + 0x380 + 0x18F] = 0xE;
        assert!(open(&file, &keys).is_err_and(|e| e.contains("update")));
        std::fs::remove_file(path).unwrap();
    }
}
