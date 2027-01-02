//! Copies of games that are on servers, in the cache folder. A core needs files, so a game is copied
//! before it starts, whatever its size. When it is over, there may be more than the limit: then the ones
//! not played for the longest go. Games that the user keeps are in a folder of their own instead, laid out
//! the same way, from which nothing goes by itself, and which does not count toward the limit. Also `Skeleton`: a server's folder as empty files, for all that looks at names and sheets.
use crate::cores::{Dirs, Progress};
use crate::packed::{self, Wish};
use crate::partial::{self, Partial};
use crate::remote::{self, Address, Failure, Item, Server, Trouble};
use gamechecker::readers;
use std::collections::{HashMap, HashSet};
use std::fs::{File, FileTimes};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Sizes are told and set in units of 1024.
pub const MIB: f64 = 1048576.0;
pub const GIB: f64 = 1024.0 * MIB;

/// Sheets are small. Something larger is not one.
pub const SHEET: u64 = 1 << 20;
const SHEETS: [&str; 4] = ["m3u", "cue", "gdi", "ccd"];
/// What a disc may have beside it that nothing names: subchannels, and what copy protections need
const DISCS: [&str; 5] = ["cue", "ccd", "mdf", "img", "bin"];
const BESIDE: [&str; 3] = ["sub", "mds", "sbi"];
/// Arcade games may need the chips of the machine that they were for.
const MACHINES: &[&str] = &[
    "neogeo", "pgm", "qsound", "qsound_hle", "decocass", "isgsm", "skns", "nmk004", "ym2608", "cchip", "bubsys", "midssio", "coleco", "fdsbios", "ngp", "channelf",
    "spec128", "spectrum", "msx", "namcoc69", "namcoc70", "namcoc75", "naomi", "naomi2", "awbios", "hikaru", "stvbios", "konamigx", "cpzn1", "cpzn2", "taitofx1", "acpsx",
];

fn ext(path: &str) -> String {
    readers::ext_of(path)
}

/// A new name each time
pub fn unique(what: &str) -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    format!("{what}-{}-{}", std::process::id(), COUNT.fetch_add(1, Relaxed))
}

/// The files that the sheet or playlist `path` names, if they are there
fn named(path: &Path) -> Vec<PathBuf> {
    let base = path.parent().unwrap_or(Path::new(""));
    let mut all = Vec::new();
    match ext(&path.to_string_lossy()).as_str() {
        "cue" | "ccd" => {
            let text = readers::sheet(path).unwrap_or_default();
            all.extend(readers::cue_tracks(&text, &|n| Some(readers::resolve_ci(base, n))).into_iter().filter_map(|t| t.file));
        }
        "gdi" => all.extend(readers::parse_gdi(path).into_iter().map(|t| t.file)),
        "m3u" => {
            let text = std::fs::read(path).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            // A playlist of playlists could go round in circles.
            let lines = text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && ext(l) != "m3u");
            all.extend(lines.map(|l| readers::resolve_ci(base, l)));
        }
        _ => {}
    }
    let mut seen = HashSet::new();
    all.retain(|p| p != path && seen.insert(p.clone()));
    all
}

/// Without "..", which `PathBuf` leaves alone
fn plain(path: &Path) -> PathBuf {
    let mut all = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(all.pop()),
            Component::CurDir => {}
            part => all.push(part),
        }
    }
    all
}

// --------------------------------------------------------------------------

/// Removed when it is dropped.
pub struct Skeleton {
    root: PathBuf,
    /// Contents of sheets that have been read before
    sheets: PathBuf,
    pub items: HashMap<String, Item>,
    folders: HashSet<String>,
    read: HashSet<String>,
}

impl Drop for Skeleton {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn here(e: std::io::Error) -> Failure {
    Failure { lost: true, text: t!("cannot access the cache folder: {e}", e) }
}

/// What `Skeleton::list_all` is at
pub enum Visit<'a> {
    /// The one that all others are in. With: how many it has
    Top(&'a str, usize),
    /// It was listed. With: how many are in it
    Folder(&'a str, usize),
    /// It cannot be read.
    Closed(&'a str, &'a Failure),
    Sheet(&'a str),
}

impl Skeleton {
    pub fn new(dirs: &Dirs) -> Result<Skeleton, Failure> {
        let (root, sheets) = (dirs.cache.join(unique("skeleton")), dirs.cache.join("sheets"));
        std::fs::create_dir_all(&root).and_then(|()| std::fs::create_dir_all(&sheets)).map_err(here)?;
        Ok(Skeleton { root, sheets, items: HashMap::new(), folders: HashSet::new(), read: HashSet::new() })
    }

    /// Where a server's file is in it
    pub fn local(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    /// The other way round
    pub fn remote(&self, local: &Path) -> Option<String> {
        Some(format!("/{}", plain(local).strip_prefix(&self.root).ok()?.to_str()?))
    }

    fn blank(&self, path: &str, size: u64) -> std::io::Result<()> {
        File::create(self.local(path))?.set_len(size)
    }

    /// Adds what is in a folder.
    pub fn list(&mut self, server: &mut dyn Server, folder: &str) -> Result<Vec<String>, Failure> {
        if self.folders.contains(folder) {
            return Ok(Vec::new());
        }
        let items = server.list(folder)?;
        self.add(folder, items)
    }

    /// Returns the folders in it.
    fn add(&mut self, folder: &str, items: Vec<Item>) -> Result<Vec<String>, Failure> {
        self.folders.insert(folder.into());
        std::fs::create_dir_all(self.local(folder)).map_err(here)?;
        let mut folders = Vec::new();
        for item in items {
            let path = remote::join(folder, &item.name);
            if item.folder {
                folders.push(path);
            } else if let Err(e) = self.blank(&path, item.size) {
                // A size that no file can have
                eprintln!("rfe: {path}: {e}");
            } else {
                self.items.insert(path, item);
            }
        }
        Ok(folders)
    }

    /// Everything in a folder, with the sheets. Returns the folders that cannot be read. `at` is told how far
    /// it is, from 0 to 1. How deep the folders go is not known before the end: each level is taken for this
    /// part of what is left. `visit` is told of each folder and sheet.
    pub fn list_all(&mut self, server: &mut dyn Server, folder: &str, stop: &dyn Fn() -> bool, at: &dyn Fn(f64), visit: &dyn Fn(Visit)) -> Result<Vec<String>, Failure> {
        const LEVEL: f64 = 0.3;
        // For the first of them
        const FIRST: f64 = 0.15;
        // Links can go round in circles.
        const DEEPEST: usize = 16;
        // So many between two looks at whether to stop
        const AT_ONCE: usize = 50;
        let mut level = self.list(server, folder)?;
        visit(Visit::Top(folder, level.len()));
        let mut closed = Vec::new();
        let mut done = FIRST;
        at(done);
        for _ in 0..DEEPEST {
            let mut deeper = Vec::new();
            if level.is_empty() {
                break;
            }
            let long = (1.0 - done) * LEVEL;
            for some in level.chunks(AT_ONCE) {
                if stop() {
                    return Ok(closed);
                }
                for (folder, items) in some.iter().zip(server.list_many(some)?) {
                    match items {
                        Ok(items) => {
                            let inside = self.add(folder, items)?;
                            visit(Visit::Folder(folder, inside.len()));
                            deeper.extend(inside);
                        }
                        Err(e) => {
                            visit(Visit::Closed(folder, &e));
                            closed.push(folder.clone());
                        }
                    }
                }
                done += long * some.len() as f64 / level.len() as f64;
                at(done);
            }
            level = deeper;
        }
        let mut sheets: Vec<String> = self.items.keys().filter(|p| SHEETS.contains(&ext(p).as_str())).cloned().collect();
        sheets.sort();
        let count = sheets.len() as f64;
        for (i, path) in sheets.into_iter().enumerate() {
            if stop() {
                break;
            }
            at(done + (1.0 - done) * i as f64 / count);
            visit(Visit::Sheet(&path));
            self.sheet(server, &path)?;
        }
        Ok(closed)
    }

    /// Puts a sheet's text into its file. The same version of it is only read once.
    fn sheet(&mut self, server: &mut dyn Server, path: &str) -> Result<(), Failure> {
        let Some(item) = self.items.get(path).filter(|i| i.size <= SHEET && SHEETS.contains(&ext(path).as_str())) else { return Ok(()) };
        if !self.read.insert(path.into()) {
            return Ok(());
        }
        let kept = self.sheets.join(format!("{:08x}-{}", crc32fast::hash(path.as_bytes()), item.signature()));
        let text = match std::fs::read(&kept) {
            Ok(text) => {
                // It says when this was last of use.
                let _ = File::options().write(true).open(&kept).and_then(|f| f.set_modified(SystemTime::now()));
                text
            }
            Err(_) => {
                let mut text = Vec::new();
                match server.read(path, 0, SHEET, &mut |b| { text.extend_from_slice(b); true }) {
                    Err(e) if e.lost => return Err(e),
                    Err(_) => return Ok(()),
                    Ok(()) => {}
                }
                let _ = crate::cores::write_atomic(&kept, &text);
                text
            }
        };
        std::fs::write(self.local(path), text).map_err(here)
    }

    /// The files that a game is made of: first itself, then those that it names.
    pub fn parts(&mut self, server: &mut dyn Server, path: &str) -> Result<Vec<String>, Failure> {
        let mut all = Vec::new();
        self.collect(server, path, &mut all)?;
        Ok(all)
    }

    fn collect(&mut self, server: &mut dyn Server, path: &str, all: &mut Vec<String>) -> Result<(), Failure> {
        if all.iter().any(|p| p == path) || !self.items.contains_key(path) {
            return Ok(());
        }
        all.push(path.into());
        let kind = ext(path);
        if SHEETS.contains(&kind.as_str()) {
            self.sheet(server, path)?;
            // They may be in other folders, which then have to be known first.
            let local = self.local(path);
            for folder in named(&local).iter().filter_map(|p| self.remote(p.parent()?)).collect::<HashSet<_>>() {
                if !self.folders.contains(&folder) {
                    match self.list(server, &folder) {
                        Err(e) if e.lost => return Err(e),
                        _ => {}
                    }
                }
            }
            for part in named(&local).iter().filter_map(|p| self.remote(p)).collect::<Vec<_>>() {
                self.collect(server, &part, all)?;
            }
        }
        if DISCS.contains(&kind.as_str()) {
            let stem = &path[..path.len() - kind.len()];
            let beside: Vec<String> = self.items.keys().filter(|p| p.strip_prefix(stem).is_some_and(|e| BESIDE.contains(&e.to_lowercase().as_str()))).cloned().collect();
            all.extend(beside.into_iter().filter(|p| !all.contains(p)).collect::<Vec<_>>());
        }
        Ok(())
    }

    /// Those of an arcade game's folder that belong to its machine
    fn machines(&self, folder: &str) -> Vec<String> {
        let mut all: Vec<String> = MACHINES.iter().flat_map(|m| [format!("{m}.zip"), format!("{m}.7z")]).map(|n| remote::join(folder, &n)).filter(|p| self.items.contains_key(p)).collect();
        all.sort();
        all
    }

    /// Reads all of a file into it, or only its two ends.
    pub fn fill(&self, server: &mut dyn Server, path: &str, ends: Option<(u64, u64)>) -> Result<(), Failure> {
        let size = self.items.get(path).map_or(0, |i| i.size);
        if self.read.contains(path) {
            return Ok(());
        }
        let ranges = match ends {
            Some((head, tail)) if head + tail < size => vec![(0, head), (size - tail, tail)],
            _ => vec![(0, size)],
        };
        let mut file = File::options().write(true).open(self.local(path)).map_err(here)?;
        for (from, len) in ranges {
            file.seek(SeekFrom::Start(from)).map_err(here)?;
            let mut written = Ok(());
            server.read(path, from, len, &mut |b| {
                written = file.write_all(b);
                written.is_ok()
            })?;
            written.map_err(here)?;
        }
        Ok(())
    }

    /// PlayStation discs and UMDs say what they are in a file that can be anywhere. This finds it by the
    /// disc's list of files, and reads it. The start has to be there already.
    pub fn fill_boot(&self, server: &mut dyn Server, path: &str) -> Result<(), Failure> {
        const SECTOR: u64 = 2048;
        let Ok(file) = File::options().read(true).write(true).open(self.local(path)) else { return Ok(()) };
        let size = self.items.get(path).map_or(0, |i| i.size);
        let get = |at: u64, len: usize| {
            let mut data = vec![0; len];
            file.read_exact_at(&mut data, at).ok().map(|()| data)
        };
        // Sectors as they are on the disc have more around the data.
        let layouts = [(2048, 0), (2352, 16), (2352, 24), (2448, 16), (2448, 24)];
        let Some((stride, offset)) = layouts.into_iter().find(|(stride, offset)| get(16 * stride + offset, 6).is_some_and(|d| &d == b"\x01CD001")) else { return Ok(()) };
        let number = |d: &[u8]| u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
        let mut fetch = |sector: u32| -> Result<Vec<u8>, Failure> {
            let mut data = Vec::new();
            // With what is around the data, as that says how to read it
            let start = sector as u64 * stride;
            if start + stride <= size {
                server.read(path, start, stride, &mut |b| { data.extend_from_slice(b); true })?;
                file.write_all_at(&data, start).map_err(here)?;
            }
            data.drain(..data.len().min(offset as usize));
            data.truncate(SECTOR as usize);
            Ok(data)
        };
        let Some(root) = get(16 * stride + offset + 156, 34) else { return Ok(()) };
        let (first, length) = (number(&root[2..]), number(&root[10..]));
        for sector in 0..length.div_ceil(SECTOR as u32).min(8) {
            let list = fetch(first.saturating_add(sector))?;
            let mut rest = &list[..];
            while let Some(record) = rest.first().map(|n| *n as usize).filter(|n| *n > 33).and_then(|n| rest.get(..n)) {
                let name = record.get(33..33 + record[32] as usize).unwrap_or_default();
                if [&b"SYSTEM.CNF;1"[..], b"SYSTEM.CNF", b"UMD_DATA.BIN", b"UMD_DATA.BIN;1"].contains(&name) {
                    return fetch(number(&record[2..])).map(|_| ());
                }
                rest = &rest[record.len()..];
            }
        }
        Ok(())
    }

    /// Makes a file empty again, so that not all of them take room at once.
    pub fn clear(&self, path: &str) {
        if let Some(item) = self.items.get(path).filter(|_| !self.read.contains(path)) {
            let _ = self.blank(path, item.size);
        }
    }
}

// --------------------------------------------------------------------------

/// How much copies may take, in bytes. It holds when nothing is played. With 0 in all, only the game that
/// was played or fetched last stays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub all: u64,
    /// Files below the size `small` have this much of it for themselves, so that one disc does not push
    /// out a hundred cartridges. They may also have more, if there is room.
    pub reserve: u64,
    pub small: u64,
}

impl From<u64> for Limits {
    fn from(all: u64) -> Limits {
        Limits { all, reserve: 100_000_000, small: 4_000_000 }
    }
}

/// The disk is never filled further than to this.
const LEAVE: u64 = 500_000_000;

/// How much more there is room for, without anything having to go
pub struct Room {
    all: u64,
    large: u64,
    small: u64,
}

impl Room {
    pub fn is_for(&self, size: u64) -> bool {
        size <= if size < self.small { self.all } else { self.all.min(self.large) }
    }

    pub fn take(&mut self, size: u64) {
        self.all = self.all.saturating_sub(size);
        if size >= self.small {
            self.large = self.large.saturating_sub(size);
        }
    }
}

/// Where a game is. The numbers are known to qt.cpp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Whereabouts {
    /// Among the user's own files
    Own,
    /// On a server, with a copy in the cache, which may go again
    Cached,
    /// Only on a server
    Server,
    /// On a server, with a copy that stays
    Kept,
}

pub struct Warm {
    root: PathBuf,
    kept: PathBuf,
    limits: Limits,
    /// For tests: instead of what the disk has left
    free: Option<u64>,
    /// The same for whether both folders are on one disk
    one_disk: Option<bool>,
}

fn time(item: &Item) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(item.time)
}

impl Warm {
    pub fn new(dirs: &Dirs, limits: impl Into<Limits>) -> Warm {
        Warm { root: dirs.cache.join("remote"), kept: dirs.kept.clone(), limits: limits.into(), free: None, one_disk: None }
    }

    /// Where a whole copy of it would be
    fn whole_in(root: &Path, address: &Address) -> PathBuf {
        let server = address.server();
        let readable: String = server.chars().map(|c| if c.is_alphanumeric() || "@.-".contains(c) { c } else { '_' }).take(100).collect();
        root.join(format!("{readable}-{:08x}", crc32fast::hash(server.as_bytes()))).join(address.path.trim_start_matches('/'))
    }

    /// Where its copy is, or would be. Of a .7z that may be a zip with what is needed of it.
    fn place_in(root: &Path, address: &Address) -> PathBuf {
        Warm::as_zip(Warm::whole_in(root, address))
    }

    fn as_zip(whole: PathBuf) -> PathBuf {
        let zip = whole.with_extension("zip");
        if ext(&whole.to_string_lossy()) == "7z" && !whole.is_file() && packed::part_of(&zip).is_some_and(|p| p.1) { zip } else { whole }
    }

    /// Where a new copy of it is to go, if it is whole
    pub fn place_for_whole(&self, address: &Address) -> PathBuf {
        Warm::whole_in(self.root_for(address), address)
    }

    /// The folder that all of a game is in, or would be
    fn root_for(&self, game: &Address) -> &Path {
        if Warm::place_in(&self.kept, game).is_file() { &self.kept } else { &self.root }
    }

    /// Which of the two a copy is in
    fn root_of(&self, copy: &Path) -> &Path {
        if copy.starts_with(&self.kept) { &self.kept } else { &self.root }
    }

    /// Where the copy of a file is, or would be. The names stay, as saves are named like the games.
    pub fn place(&self, address: &Address) -> PathBuf {
        Warm::place_in(self.root_for(address), address)
    }

    /// Is there a copy of this version of it? A file only gets its name when it is complete.
    pub fn has(&self, address: &Address, item: &Item) -> bool {
        Warm::is_version(&self.place(address), item)
    }

    /// The same for a part of this game, which is where the game is
    pub fn has_beside(&self, game: &Path, part: &Address, item: &Item) -> bool {
        Address::of(game).is_some_and(|g| Warm::is_version(&Warm::place_in(self.root_for(&g), part), item))
    }

    /// The copy of a game, whatever its version. It is played now.
    pub fn as_it_is(&self, game: &Path) -> Option<PathBuf> {
        let files = self.complete(self.place(&Address::of(game)?))?;
        files.iter().for_each(|f| self.touch(f, true));
        files.into_iter().next()
    }

    fn is_version(copy: &Path, item: &Item) -> bool {
        copy.metadata().is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|t| t == time(item)) && (m.len() == item.size || packed::part_of(copy).is_some_and(|p| p.0 == item.size)))
    }

    pub fn is_kept(&self, game: &Path) -> bool {
        Address::of(game).is_some_and(|a| self.root_for(&a) == self.kept)
    }

    pub fn whereabouts(&self, game: &Path) -> Whereabouts {
        match Address::of(game) {
            None => Whereabouts::Own,
            Some(_) if self.is_here(game) => if self.is_kept(game) { Whereabouts::Kept } else { Whereabouts::Cached },
            Some(_) => Whereabouts::Server,
        }
    }

    /// Can this game be played without fetching it? One that is not on a server always can.
    pub fn is_here(&self, game: &Path) -> bool {
        Address::of(game).is_none_or(|a| self.complete(self.place(&a)).is_some())
    }

    /// The size of the largest file of a game that is in the cache
    pub fn size(&self, game: &Path) -> Option<u64> {
        let parts = self.complete(Warm::place_in(&self.root, &Address::of(game)?))?;
        parts.iter().filter_map(|p| Some(p.metadata().ok()?.len())).max()
    }

    /// All that is there: its size and when it was last played
    fn all(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        Warm::all_in(&self.root)
    }

    /// Files of which there are only parts
    fn partial(&self) -> Vec<(PathBuf, u64)> {
        partial::all(self.root.parent().unwrap_or(&self.root))
    }

    fn all_in(root: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
        let mut all = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(folder) = stack.pop() {
            for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                match e.metadata() {
                    Ok(m) if m.is_dir() => stack.push(e.path()),
                    Ok(m) => all.push((e.path(), m.len(), m.accessed().unwrap_or(UNIX_EPOCH))),
                    Err(_) => {}
                }
            }
        }
        all
    }

    /// What large files leave to small ones
    fn reserve(&self) -> u64 {
        self.limits.reserve.min(self.limits.all / 2)
    }

    /// How much the disk has left, for what is not needed right now
    fn free(&self) -> u64 {
        // Unknown: writing will tell.
        self.free.unwrap_or_else(|| remote::free_space(self.root.parent().unwrap_or(&self.root)).unwrap_or(u64::MAX)).saturating_sub(LEAVE)
    }

    pub fn room(&self) -> Room {
        let mut room = Room { all: self.limits.all, large: self.limits.all - self.reserve(), small: self.limits.small };
        self.all().iter().for_each(|f| room.take(f.1));
        room.all = room.all.min(self.free());
        room
    }

    /// Can files of these sizes stay when they are not played?
    fn fits(&self, sizes: &[u64]) -> bool {
        let large: u64 = sizes.iter().filter(|s| **s >= self.limits.small).sum();
        large <= self.limits.all - self.reserve() && sizes.iter().sum::<u64>() <= self.limits.all
    }

    fn sizes(files: &[PathBuf]) -> Vec<u64> {
        files.iter().filter_map(|p| Some(p.metadata().ok()?.len())).collect()
    }

    /// Is this game more than the cache may ever hold? Then its copy goes at the next opportunity, unless
    /// it is kept.
    pub fn is_too_large(&self, game: &Path) -> bool {
        let parts = Address::of(game).and_then(|a| self.complete(self.place(&a)));
        self.limits.all > 0 && parts.is_some_and(|p| !self.fits(&Warm::sizes(&p)))
    }

    /// Would the copy of a game that is kept be gone if it were not kept any more? Not if there is only no room
    /// for it beside others right now.
    pub fn needs_keeping(&self, game: &Path) -> bool {
        Address::of(game).is_some_and(|a| self.copy_needs_keeping(&Warm::place_in(&self.kept, &a)))
    }

    /// The same for one of `copies`
    pub fn copy_needs_keeping(&self, copy: &Path) -> bool {
        let sizes = self.complete(copy.into()).map_or(Vec::new(), |parts| Warm::sizes(&parts));
        !sizes.is_empty() && (self.is_too_much(&sizes) || !self.keeps_at_once() && sizes.iter().sum::<u64>() > self.free())
    }

    /// Files of these sizes, which are not here yet
    pub fn is_too_much(&self, sizes: &[u64]) -> bool {
        !self.fits(sizes)
    }

    /// Deletes a copy, and the folders that are empty then.
    fn delete(&self, path: &Path) -> bool {
        let root = self.root_of(path);
        let done = std::fs::remove_file(path).is_ok();
        let mut folder = path.parent().filter(|_| done);
        while let Some(f) = folder.filter(|f| *f != root && std::fs::remove_dir(f).is_ok()) {
            folder = f.parent();
        }
        done
    }

    /// Gets below the limit again: first what can never stay goes, then what was not played for the
    /// longest.
    pub fn clean(&self) {
        let mut all = self.all();
        // What was only read in part goes before any game.
        let mut both = all.iter().map(|f| f.1).chain(self.partial().into_iter().map(|p| p.1)).sum::<u64>();
        for (part, size) in self.partial() {
            if both > self.limits.all && partial::remove(&part) {
                both -= size;
            }
        }
        if self.limits.all == 0 {
            // Only reading a sheet may count as using it, so what it names has to be as new.
            let times: HashMap<&PathBuf, SystemTime> = all.iter().map(|f| (&f.0, f.2)).collect();
            let played = |f: &(PathBuf, u64, SystemTime)| self.complete(f.0.clone()).into_iter().flatten().filter_map(|p| times.get(&p).copied()).chain([f.2]).min();
            let Some(last) = all.iter().max_by_key(|f| played(f)).map(|f| f.0.clone()) else { return };
            // With all of the game that it is of
            let games = all.iter().filter_map(|f| self.complete(f.0.clone())).filter(|parts| parts.contains(&last));
            let keep: HashSet<PathBuf> = games.flatten().chain([last.clone()]).collect();
            all.iter().filter(|f| !keep.contains(&f.0)).for_each(|f| {
                self.delete(&f.0);
            });
            return;
        }
        // Also games of which only all files together are too much: a part of one is of no use.
        let sheets = all.iter().filter(|f| SHEETS.contains(&ext(&f.0.to_string_lossy()).as_str()));
        let never: HashSet<PathBuf> = sheets.filter_map(|f| self.complete(f.0.clone())).filter(|parts| !self.fits(&Warm::sizes(parts))).flatten().collect();
        all.sort_by_key(|f| (self.fits(&[f.1]) && !never.contains(&f.0), f.2));
        // Of small and of large ones
        let mut used = [0u64; 2];
        all.iter().for_each(|f| used[(f.1 >= self.limits.small) as usize] += f.1);
        for (path, size, _) in all {
            let large = size >= self.limits.small;
            let full = used[0] + used[1] > self.limits.all;
            let goes = if large { full || used[1] > self.limits.all - self.reserve() } else { full && used[0] > self.reserve() };
            if (goes || never.contains(&path)) && self.delete(&path) {
                used[large as usize] -= size;
            }
        }
    }

    /// What is there of the game itself takes no more room.
    fn free_for(&self, game: &Path) -> u64 {
        let own = partial::of_game(self.root.parent().unwrap_or(&self.root), game);
        self.free() + self.partial().iter().filter(|p| own.contains(&p.0)).map(|p| p.1).sum::<u64>()
    }

    /// A game is played whatever the limit says, but the disk has to have room for it. If need be
    /// others go for that now. Err: how much there would be
    fn make_room(&self, need: u64, keep: &HashSet<PathBuf>, game: &Path) -> Result<(), u64> {
        let own = partial::of_game(self.root.parent().unwrap_or(&self.root), game);
        let mut free = self.free_for(game);
        for (part, size) in self.partial() {
            if free < need && !own.contains(&part) && partial::remove(&part) {
                free += size;
            }
        }
        let mut all = self.all();
        all.retain(|f| !keep.contains(&f.0));
        let most = free.saturating_add(all.iter().map(|f| f.1).sum());
        if most < need {
            return Err(most);
        }
        all.sort_by_key(|f| f.2);
        for (path, size, _) in all {
            if free >= need {
                break;
            }
            if self.delete(&path) {
                free += size;
            }
        }
        Ok(())
    }

    /// The game `file` has been played.
    pub fn close(&self, file: &Path) {
        let parts = self.complete(file.into()).unwrap_or_default();
        if self.limits.all > 0 && file.starts_with(&self.root) && !self.fits(&Warm::sizes(&parts)) {
            parts.iter().for_each(|p| {
                self.delete(p);
            });
        }
        self.clean();
    }

    /// Takes over a complete file. `played`: now; otherwise it is among the first to go.
    pub fn adopt(&self, from: &Path, to: &Path, item: &Item, played: bool) -> std::io::Result<()> {
        std::fs::create_dir_all(to.parent().unwrap_or(&self.root))?;
        let accessed = if played { SystemTime::now() } else { UNIX_EPOCH };
        File::options().write(true).open(from)?.set_times(FileTimes::new().set_modified(time(item)).set_accessed(accessed))?;
        // There is either all of a .7z or a zip of it.
        let other = match ext(&to.to_string_lossy()).as_str() {
            "7z" => Some(to.with_extension("zip")).filter(|z| packed::part_of(z).is_some_and(|p| p.1)),
            "zip" if packed::part_of(from).is_some_and(|p| p.1) => Some(to.with_extension("7z")),
            _ => None,
        };
        // The folder for those that are kept may be on another disk.
        let done = std::fs::rename(from, to).or_else(|_| {
            self.put(from, to).or_else(|e| {
                // On that disk there may be no room for both.
                if e.kind() != std::io::ErrorKind::StorageFull || std::fs::remove_file(to).is_err() {
                    return Err(e);
                }
                self.put(from, to)
            })?;
            std::fs::remove_file(from)
        });
        if let (Ok(()), Some(other)) = (&done, other) {
            let _ = std::fs::remove_file(other);
        }
        done
    }

    /// Makes a copy there too, in the place of any older one. On the same disk it takes no more room.
    fn put(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to.parent().unwrap_or(&self.root))?;
        let near = if to.starts_with(&self.kept) { &self.kept } else { self.root.parent().unwrap_or(&self.root) };
        let part = near.join(unique("fetching"));
        let done = std::fs::hard_link(from, &part).or_else(|_| {
            std::fs::copy(from, &part)?;
            let now = from.metadata()?;
            let file = File::options().write(true).open(&part)?;
            file.set_times(FileTimes::new().set_modified(now.modified()?).set_accessed(now.accessed()?))?;
            file.sync_all()
        }).and_then(|()| std::fs::rename(&part, to));
        // It is still there if that failed, or if both were the same file already.
        let _ = std::fs::remove_file(&part);
        done
    }

    /// It is played, or (`now` is false) was only looked at.
    pub fn touch(&self, file: &Path, now: bool) {
        self.set_played(file, if now { SystemTime::now() } else { UNIX_EPOCH });
    }

    fn set_played(&self, file: &Path, accessed: SystemTime) {
        let _ = File::open(file).and_then(|f| f.set_times(FileTimes::new().set_accessed(accessed)));
    }

    /// The copy of a game with all that it names; None if any of it is missing
    fn complete(&self, file: PathBuf) -> Option<Vec<PathBuf>> {
        let root = self.root_of(&file).to_path_buf();
        complete_in(&root, file)
    }

    /// What there is of a copy that is not complete
    fn present(&self, file: &Path) -> Vec<PathBuf> {
        let mut all = vec![file.to_path_buf()];
        let mut at = 0;
        while at < all.len() && at < 1000 {
            let more: Vec<_> = named(&all[at]).iter().map(|p| plain(p)).filter(|p| p.starts_with(self.root_of(file)) && p.is_file() && !all.contains(p)).collect();
            all.extend(more);
            at += 1;
        }
        all
    }

    /// The places of a game's copy: in the cache, and where kept ones are
    pub fn places(&self, game: &Path) -> impl Iterator<Item = PathBuf> {
        let address = Address::of(game);
        let places = address.map(|a| [&self.root, &self.kept].map(|r| Warm::place_in(r, &a)));
        places.into_iter().flatten()
    }

    /// All games that are in the cache, or kept. Every file belongs to one of them only.
    pub fn copies(&self, kept: bool) -> Vec<Copy> {
        let mut all = Warm::all_in(if kept { &self.kept } else { &self.root });
        // Lists of discs first, then the discs, then what nothing names
        all.sort_by_cached_key(|f| (SHEETS.iter().position(|s| *s == ext(&f.0.to_string_lossy())).unwrap_or(SHEETS.len()), f.0.clone()));
        let files: HashMap<&PathBuf, (u64, SystemTime)> = all.iter().map(|f| (&f.0, (f.1, f.2))).collect();
        let mut taken: HashSet<PathBuf> = HashSet::new();
        let mut copies = Vec::new();
        for (file, ..) in &all {
            if taken.contains(file) {
                continue;
            }
            let parts: Vec<PathBuf> = self.complete(file.clone()).unwrap_or_else(|| vec![file.clone()]).into_iter().filter(|p| !taken.contains(p)).collect();
            let known = || parts.iter().filter_map(|p| files.get(p));
            copies.push(Copy { file: file.clone(), size: known().map(|f| f.0).sum(), played: known().all(|f| f.1 > UNIX_EPOCH + Duration::from_secs(86400)) });
            taken.extend(parts);
        }
        copies
    }

    /// Those of these files that no other game in this folder needs are deleted.
    fn delete_unneeded(&self, from: &Path, files: &[PathBuf]) {
        let others: Vec<PathBuf> = Warm::all_in(from).into_iter().map(|f| f.0).filter(|p| !files.contains(p)).collect();
        let needed: HashSet<PathBuf> = others.into_iter().flat_map(|o| {
            let machines = machines(&o);
            self.complete(o).unwrap_or_default().into_iter().chain(machines)
        }).collect();
        files.iter().filter(|f| !needed.contains(*f)).for_each(|f| {
            self.delete(f);
        });
    }

    /// Is anything of this game from its server here?
    pub fn has_any(&self, game: &Path) -> bool {
        self.places(game).any(|p| p.is_file()) || Address::of(game).is_some() && !partial::of_game(self.root.parent().unwrap_or(&self.root), game).is_empty()
    }

    /// Deletes all of that. Saves are not among it.
    pub fn forget(&self, game: &Path) -> Result<(), String> {
        for copy in self.places(game).filter(|p| p.is_file()) {
            self.remove(&copy)?;
        }
        let parts = partial::of_game(self.root.parent().unwrap_or(&self.root), game);
        if parts.iter().all(|p| partial::remove(p)) { Ok(()) } else { Err(t!("Cannot delete the file.").into()) }
    }

    /// Deletes one of `copies`.
    pub fn remove(&self, copy: &Path) -> Result<(), String> {
        if !copy.starts_with(&self.root) && !copy.starts_with(&self.kept) {
            return Err(format!("{} is no copy", copy.display()));
        }
        let files = self.complete(copy.into()).unwrap_or_else(|| self.present(copy));
        let machine = machines(copy).is_empty();
        self.delete_unneeded(self.root_of(copy), &files);
        // A machine that others need goes too if it was asked for.
        if machine && copy.exists() && !self.delete(copy) {
            return Err(t!("Cannot delete the file.").into());
        }
        if copy.exists() { Err(t!("Cannot delete the file.").into()) } else { Ok(()) }
    }

    /// Moves one of `copies` that is kept to the cache, see `keep`.
    pub fn unkeep(&self, copy: &Path) -> Result<(), String> {
        self.move_copy(copy.into(), false)
    }

    /// Moves the copy of a game from the cache to those that are kept, or back. Back there it is as old as
    /// when it was last played, so it does not push out what was played since. Nothing goes right now, even
    /// if that is over the limit, so that the user can still change their mind; `clean` sees to it later.
    /// Only if it would have to be copied to another disk for that, and cannot stay there, it is deleted.
    pub fn keep(&self, game: &Path, on: bool) -> Result<(), String> {
        let address = Address::of(game).ok_or(t!("Not a remote game."))?;
        self.move_copy(Warm::place_in(if on { &self.root } else { &self.kept }, &address), on)
    }

    fn move_copy(&self, first: PathBuf, on: bool) -> Result<(), String> {
        let (from, to) = if on { (&self.root, &self.kept) } else { (&self.kept, &self.root) };
        let mut files = match self.complete(first.clone()) {
            Some(files) => files,
            None if on => return Err(t!("Incomplete download.").into()),
            None => vec![first],
        };
        files.extend(machines(&files[0]));
        let played = |p: &Path| p.metadata().and_then(|m| m.accessed()).ok();
        // A sheet may only have been read, see `clean`.
        let last = files.iter().filter_map(|f| played(f)).min().unwrap_or(UNIX_EPOCH);
        let sizes = Warm::sizes(&files);
        let moves = on || self.keeps_at_once() || (self.fits(&sizes) && sizes.iter().sum::<u64>() <= self.free());
        let mut new: Vec<PathBuf> = Vec::new();
        // The game itself last, so that it is only there with all that it needs
        for file in files.iter().rev().filter(|_| moves) {
            let place = to.join(file.strip_prefix(from).map_err(|e| e.to_string())?);
            let was_there = place.exists();
            // Another game there may need it, too.
            let last = played(&place).map_or(last, |t| t.max(last));
            if let Err(e) = self.put(file, &place) {
                new.iter().for_each(|p| {
                    self.delete(p);
                });
                return Err(format!("{}: {e}", place.display()));
            }
            if !on {
                self.set_played(&place, last);
            }
            if !was_there {
                new.push(place);
            }
        }
        // What others there need too stays with them as well.
        self.delete_unneeded(from, &files);
        Ok(())
    }

    /// Can one be kept without copying it to another disk?
    pub fn keeps_at_once(&self) -> bool {
        use std::os::unix::fs::MetadataExt;
        let disk = |p: &Path| p.ancestors().find_map(|p| p.metadata().ok()).map(|m| m.dev());
        self.one_disk.unwrap_or_else(|| disk(&self.root) == disk(&self.kept))
    }

    /// Removes what was left behind by a rfe that was stopped, or that went on to start a game.
    /// This has to come before this one makes any of it.
    pub fn tidy(dirs: &Dirs) {
        let old = |m: &std::fs::Metadata, days: u64| m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t > Duration::from_secs(days * 86400));
        for e in [&dirs.cache, &dirs.kept].into_iter().flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten()) {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(process) = name.strip_prefix("skeleton-").or(name.strip_prefix("fetching-")).and_then(|n| n.split('-').next()) else { continue };
            if process == std::process::id().to_string() || !Path::new("/proc").join(process).exists() {
                let _ = if e.path().is_dir() { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
            }
        }
        for e in std::fs::read_dir(dirs.cache.join("sheets")).into_iter().flatten().flatten() {
            if e.metadata().is_ok_and(|m| old(&m, 90)) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// A game that was copied from a server
#[derive(Clone, Debug)]
pub struct Copy {
    pub file: PathBuf,
    /// With all that belongs to it
    pub size: u64,
    pub played: bool,
}

/// All files of a game of the user's own, as far as they are there
pub fn parts_of(game: &Path) -> Vec<PathBuf> {
    complete_in(Path::new("/"), game.into()).unwrap_or_else(|| vec![game.into()])
}

fn complete_in(root: &Path, file: PathBuf) -> Option<Vec<PathBuf>> {
    let mut all = vec![file];
    let mut at = 0;
    while at < all.len() {
        if !all[at].is_file() || all.len() > 1000 {
            return None;
        }
        for part in named(&all[at]) {
            let part = plain(&part);
            if part.starts_with(root) && !all.contains(&part) {
                all.push(part);
            }
        }
        at += 1;
    }
    let beside: Vec<PathBuf> = all.iter().filter(|p| DISCS.contains(&ext(&p.to_string_lossy()).as_str())).flat_map(|p| BESIDE.map(|e| p.with_extension(e))).filter(|p| p.is_file()).collect();
    all.extend(beside);
    let mut seen = HashSet::new();
    all.retain(|p| seen.insert(p.clone()));
    Some(all)
}

/// The machines beside an arcade game. (Whether an archive is one is not looked at.)
fn machines(game: &Path) -> Vec<PathBuf> {
    let is_one = |p: &Path| p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| MACHINES.contains(&s));
    if !["zip", "7z"].contains(&ext(&game.to_string_lossy()).as_str()) || is_one(game) {
        return Vec::new();
    }
    MACHINES.iter().flat_map(|m| ["zip", "7z"].map(|e| game.with_file_name(format!("{m}.{e}")))).filter(|p| p.is_file()).collect()
}

/// What the library knows about a game
#[derive(Default)]
pub struct Known {
    pub signature: Option<String>,
    pub arcade: bool,
    /// If it is an archive
    pub wish: Wish,
}

/// The copy of a game to play, first itself and then all that belongs to it, which is fetched if it is not there or not the newest. Ok(None): it
/// was cancelled. `connect` is only called if need be.
pub fn bring(
    dirs: &Dirs, limits: Limits, address: &Address, known: &Known, progress: &Progress, connect: &mut dyn FnMut() -> Result<Box<dyn Server>, Trouble>,
) -> Result<Option<Vec<PathBuf>>, Trouble> {
    let warm = Warm::new(dirs, limits);
    let mut copy = warm.complete(warm.place(address));
    if let Some(files) = copy.as_mut().filter(|_| known.arcade) {
        files.extend(machines(&files[0]));
    }
    let newest = |file: &Path| {
        let now = file.metadata().ok().and_then(|m| Some(format!("{}-{}", packed::part_of(file).map_or(m.len(), |p| p.0), m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs())));
        known.signature.is_some() && now == known.signature && !crate::updates::is_outdated(dirs, &address.to_path())
    };
    let play = |files: &[PathBuf]| {
        files.iter().for_each(|f| warm.touch(f, true));
        Ok(Some(files.to_vec()))
    };
    if let Some(files) = copy.as_ref().filter(|f| newest(&f[0])) {
        return play(files);
    }
    let mut server = match (connect(), &copy) {
        (Ok(server), _) => server,
        // Better an older one than none
        (Err(_), Some(files)) => return play(files),
        (Err(e), None) => return Err(e),
    };
    let result = fetch(dirs, &warm, address, known, progress, server.as_mut());
    match (result, &copy) {
        (Err(e), Some(files)) if e.lost => play(files),
        (Err(e), _) => Err(Trouble::Other(e.text)),
        (Ok(None), _) => Ok(None),
        (Ok(Some(files)), _) => play(&files),
    }
}

/// What a game is made of
pub struct Plan {
    /// Where all of it is, or will be. First the game itself
    pub places: Vec<PathBuf>,
    /// Which of it is to be fetched, from where to where. The game itself is last: if it is there, so is what it names.
    pub wanted: Vec<(String, Item, PathBuf)>,
    /// Each .7z beside which there is a zip with the same name
    twins: HashSet<String>,
}

fn refused(text: String) -> Failure {
    Failure { lost: false, text }
}

/// Also makes room for it.
pub fn plan(dirs: &Dirs, warm: &Warm, address: &Address, arcade: bool, server: &mut dyn Server) -> Result<Plan, Failure> {
    let mut skeleton = Skeleton::new(dirs)?;
    let folder = remote::parent(&address.path);
    skeleton.list(server, folder)?;
    let mut parts = skeleton.parts(server, &address.path)?;
    if parts.is_empty() {
        return Err(refused(t!("{address} not found", address)));
    }
    if arcade {
        parts.extend(skeleton.machines(folder).into_iter().filter(|p| !parts.contains(p)).collect::<Vec<_>>());
    }
    let places: Vec<PathBuf> = parts.iter().map(|p| Warm::whole_in(warm.root_for(address), &address.at(p))).collect();
    let twins = parts.iter().filter(|p| ext(p) == "7z" && skeleton.items.contains_key(&format!("{}zip", &p[..p.len() - 2]))).cloned().collect();
    let wanted: Vec<_> = parts.into_iter().zip(&places).map(|(p, to)| (skeleton.items[&p].clone(), p, to.clone())).map(|(i, p, to)| (p, i, to)).filter(|(_, i, to)| !Warm::is_version(&Warm::as_zip(to.clone()), i)).rev().collect();
    let need: u64 = wanted.iter().map(|w| w.1.size).sum();
    let gib = |n: u64| n as f64 / GIB;
    // Without room for both, the older version goes first, before any other game does.
    // But not for nothing, if that is still not enough.
    let free = warm.free_for(&address.to_path());
    let old: u64 = wanted.iter().filter_map(|w| Some(w.2.metadata().ok()?.len())).sum();
    let others: u64 = warm.all().iter().filter(|f| !places.contains(&f.0)).map(|f| f.1).sum::<u64>() + warm.partial().iter().map(|p| p.1).sum::<u64>();
    if free < need && free.saturating_add(old + others) >= need {
        wanted.iter().for_each(|w| {
            warm.delete(&w.2);
        });
    }
    warm.make_room(need, &places.iter().cloned().chain(places.iter().cloned().map(Warm::as_zip)).collect(), &address.to_path())
        .map_err(|most| refused(t!("Not enough disk space: {need} GiB required, {free} GiB available.", need = format!("{:.1}", gib(need)), free = format!("{:.1}", gib(most)))))?;
    Ok(Plan { places, wanted, twins })
}

/// Gets one file of a plan, but does not put it into its place yet. None: it was cancelled.
pub fn complete_file(dirs: &Dirs, address: &Address, path: &str, item: &Item, progress: &Progress, server: &mut dyn Server) -> Result<Option<Partial>, Failure> {
    // Some of it may be there already. If another is at it right now, it is not looked at.
    let mut part = Partial::open(dirs, &address.at(path), item, address).or_else(|_| Partial::fresh(dirs.cache.join(unique("fetching")), item.size)).map_err(here)?;
    progress.done.fetch_add(part.there(), Relaxed);
    let all = part.complete(server, path, &mut |n| {
        progress.done.fetch_add(n, Relaxed);
        !progress.cancel.load(Relaxed)
    })?;
    if !all || progress.cancel.load(Relaxed) {
        return Ok(None);
    }
    Ok(Some(part))
}

fn store(warm: &Warm, part: Partial, item: &Item, to: &Path) -> Result<(), Failure> {
    let part = part.take();
    warm.adopt(&part, to, item, true).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        refused(t!("cannot store the game: {e}", e))
    })
}

/// Gets one file of a plan. False: it was cancelled.
pub fn bring_file(dirs: &Dirs, warm: &Warm, address: &Address, (path, item, to): (&str, &Item, &Path), progress: &Progress, server: &mut dyn Server) -> Result<bool, Failure> {
    let part = complete_file(dirs, address, path, item, progress, server)?;
    part.map_or(Ok(false), |p| store(warm, p, item, to).map(|()| true))
}

/// Gets only what is needed of an archive, as a new one. None: all of it is to be fetched, or it was cancelled.
fn part_of_archive(dirs: &Dirs, address: &Address, (path, item): (&str, &Item), wish: &Wish, progress: &Progress, server: &mut dyn Server) -> Result<Option<Partial>, Failure> {
    if *wish == Wish::Whole || !["zip", "7z"].contains(&ext(path).as_str()) {
        return Ok(None);
    }
    // If another is at it right now, that one gets all.
    let Ok(mut part) = Partial::open(dirs, &address.at(path), item, address) else { return Ok(None) };
    let file = part.path.clone();
    let cancelled = || progress.cancel.load(Relaxed);
    let mut fetched = 0;
    let mut get = |part: &mut Partial, from: u64, len: u64| {
        let blocks = (from / partial::BLOCK, (from + len).div_ceil(partial::BLOCK));
        while let Some((first, count)) = part.missing_in(blocks.0, blocks.1) {
            let go = part.fetch(server, path, first, count, &mut |n| {
                fetched += n;
                progress.done.fetch_add(n, Relaxed);
                !cancelled()
            })?;
            if !go || part.missing_in(first, first + count).is_some() {
                return Err(refused(t!("{path}: incomplete transfer ({size} of {all} bytes)", path, size = part.there(), all = item.size)));
            }
        }
        Ok(())
    };
    let name = Path::new(path);
    let choice = packed::choose(name, &file, item.size, wish, &mut |from, len| {
        get(&mut part, from, len)?;
        part.read(from, len as usize).map_err(here)
    });
    let mut new = None;
    let choice = match choice {
        Err(_) if cancelled() => return Ok(None),
        choice => choice?,
    };
    if let Some(choice) = choice {
        // What is left out does not come.
        let all: u64 = choice.ranges.iter().map(|r| r.1 - r.0).sum();
        let less = item.size.saturating_sub(all);
        progress.total.fetch_sub(less, Relaxed);
        for (from, to) in &choice.ranges {
            match get(&mut part, *from, to - from) {
                Err(_) if cancelled() => return Ok(None),
                got => got?,
            }
        }
        let to = dirs.cache.join(unique("fetching") + ".zip");
        match packed::build(&choice, name, &file, item.size, &to, &|| !cancelled()).and_then(|()| to.metadata()) {
            // A .7z may be smaller than what is needed of it in a zip.
            Ok(m) if m.len() < item.size => new = Some(Partial::made(to, m.len()).map_err(here)?),
            result => {
                if let (Err(e), false) = (result, cancelled()) {
                    eprintln!("rfe: {path}: {e}");
                }
                let _ = std::fs::remove_file(&to);
                progress.total.fetch_add(less, Relaxed);
            }
        }
    }
    if new.is_some() {
        let _ = std::fs::remove_file(part.take());
    } else {
        // It is counted again with the rest.
        progress.done.fetch_sub(fetched, Relaxed);
    }
    Ok(new)
}

fn fetch(dirs: &Dirs, warm: &Warm, address: &Address, known: &Known, progress: &Progress, server: &mut dyn Server) -> Result<Option<Vec<PathBuf>>, Failure> {
    let plan = plan(dirs, warm, address, known.arcade, server)?;
    progress.total.store(plan.wanted.iter().map(|w| w.1.size).sum(), Relaxed);
    // An older version stays until all of the new one is here.
    let mut parts = Vec::new();
    for (path, item, _) in &plan.wanted {
        let wish = if plan.twins.contains(path) { &Wish::Whole } else { &known.wish };
        let part = part_of_archive(dirs, address, (path, item), wish, progress, server)?;
        match part.map_or_else(|| complete_file(dirs, address, path, item, progress, server), |p| Ok(Some(p)))? {
            Some(part) => parts.push(part),
            None => return Ok(None),
        }
    }
    for (part, (_, item, to)) in parts.into_iter().zip(&plan.wanted) {
        let is_zip = part.is_made() && ext(&to.to_string_lossy()) == "7z";
        store(warm, part, item, &if is_zip { to.with_extension("zip") } else { to.clone() })?;
    }
    Ok(Some(plan.places.into_iter().map(Warm::as_zip).collect()))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::remote::tests::Fake;

    pub fn dirs(name: &str) -> (PathBuf, Dirs) {
        let root = std::env::temp_dir().join(format!("rfe-{name}-{}", std::process::id()));
        let p = |name: &str| root.join(name);
        let dirs = Dirs {
            cores: p("cores"), system: p("system"), saves: p("saves"), secrets: p("secrets"), layouts: p("layouts"), mappings: p("mappings"),
            settings: p("settings"), states: p("states"), shaders: p("shaders"), cache: p("cache"), kept: p("kept"), hacks: p("patches"), manuals: p("manuals"),
        };
        std::fs::create_dir_all(&dirs.cache).unwrap();
        (root, dirs)
    }

    #[test]
    fn small_ones_have_their_own_room() {
        let (root, dirs) = dirs("room");
        let warm = Warm::new(&dirs, 400_000_000);
        std::fs::create_dir_all(root.join("cache/remote")).unwrap();
        // Oldest first; without data they take no room on the disk.
        let put = |name: &str, size: u64, played: u64| {
            let f = File::create(root.join("cache/remote").join(name)).unwrap();
            f.set_len(size).unwrap();
            f.set_times(FileTimes::new().set_accessed(UNIX_EPOCH + Duration::from_secs(played))).unwrap();
        };
        let there = || { let mut n: Vec<_> = warm.all().iter().map(|f| f.0.file_name().unwrap().to_str().unwrap().to_string()).collect(); n.sort(); n.join(" ") };
        (0..30).for_each(|i| put(&format!("s{i:02}"), 3_000_000, i));
        put("x", 150_000_000, 100);
        put("y", 140_000_000, 101);
        assert!(warm.room().is_for(3_000_000) && !warm.room().is_for(15_000_000));
        // The small ones are older, but only a large one goes for another.
        put("z", 100_000_000, 102);
        warm.clean();
        assert!(there().starts_with("s00 s01") && there().ends_with("s29 y z"), "{}", there());
        // With more than their share, they are like all others.
        (30..60).for_each(|i| put(&format!("s{i:02}"), 3_000_000, i));
        warm.clean();
        assert!(there().starts_with("s07 s08") && there().ends_with("s59 y z"), "{}", there());
        // One that can never stay goes alone, though it is the newest.
        put("huge", 350_000_000, 200);
        warm.close(&root.join("cache/remote/huge"));
        assert!(there().starts_with("s07 s08") && there().ends_with("s59 y z"), "{}", there());
        // The disk is full: the oldest go, but not for something that will never fit.
        let full = Warm { free: Some(LEAVE + 10_000_000), ..Warm::new(&dirs, 400_000_000) };
        assert!(full.make_room(1_000_000_000, &HashSet::new(), Path::new("")).is_err() && there().starts_with("s07"));
        full.make_room(15_000_000, &HashSet::new(), Path::new("")).unwrap();
        assert!(there().starts_with("s09 s10") && there().ends_with("y z"), "{}", there());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_disc_that_names_its_game_far_inside() {
        let (root, dirs) = dirs("boot");
        // As on a PlayStation's: sectors of 2352 bytes, with 24 before the data
        let mut disc = vec![0u8; 2352 * 5000];
        let mut put = |sector: usize, at: usize, data: &[u8]| disc[sector * 2352 + 24 + at..][..data.len()].copy_from_slice(data);
        let record = |sector: u32, size: u32, name: &[u8]| {
            let mut r = vec![0u8; 33 + name.len() + (name.len() + 1) % 2];
            (r[0], r[32]) = (r.len() as u8, name.len() as u8);
            r[2..6].copy_from_slice(&sector.to_le_bytes());
            r[10..14].copy_from_slice(&size.to_le_bytes());
            r[33..33 + name.len()].copy_from_slice(name);
            r
        };
        put(16, 0, b"\x01CD001");
        put(16, 156, &record(3000, 2048, b"\0"));
        put(3000, 0, &[record(3000, 2048, b"\0"), record(4500, 60, b"SYSTEM.CNF;1")].concat());
        put(4500, 0, b"BOOT = cdrom:\\SLUS_000.01;1");
        disc[4500 * 2352 + 18] = 8;
        let mut fake = Fake::default();
        fake.files.insert("/g/a.bin".into(), disc.clone());
        let mut skeleton = Skeleton::new(&dirs).unwrap();
        skeleton.list(&mut fake, "/g").unwrap();
        skeleton.fill(&mut fake, "/g/a.bin", Some((100_000, 1000))).unwrap();
        skeleton.fill_boot(&mut fake, "/g/a.bin").unwrap();
        let there = std::fs::read(skeleton.local("/g/a.bin")).unwrap();
        assert!(there.len() == disc.len() && there[4500 * 2352..4501 * 2352] == disc[4500 * 2352..4501 * 2352] && there[..100_000] == disc[..100_000]);
        assert!(fake.read.lock().unwrap().iter().map(|r| r.1).sum::<u64>() < 110_000);
        drop(skeleton);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Of archives only what is needed is fetched, if that is much less. RFE_TEST_KEEP: where to put them for other programs
    #[test]
    fn parts_of_archives() {
        use crate::packed::tests::{noise, seven, streamed, zip};
        use gamechecker::readers::archive_entries;
        let (root, dirs) = dirs("part-of-archive");
        let text: Vec<u8> = (0..60_000u32).flat_map(|i| (i / 7).to_le_bytes()).collect();
        let (game, extra) = ([noise(300_000, 3), text].concat(), noise(2_000_000, 4));
        let files: [(&str, &[u8]); 4] = [("Gäme (USA)/Game.sfc", &game), ("Manual.pdf", &extra), ("empty.sfc", b""), ("read me.txt", b"hello")];
        let small_one: [(&str, &[u8]); 2] = [("Game.sfc", &game), ("Manual.pdf", &extra[..50_000])];
        let mut damaged = zip(&files);
        damaged[1000] ^= 1;
        let text_only = vec![b'x'; 9_000_000];
        let mut fake = Fake::default();
        // Whether a part of it does
        let all = [
            ("a.zip", zip(&files), true), ("streamed.zip", streamed(&files), true), ("each.7z", seven(&files, false), true),
            // All of it is in one block, so all of it comes, but not all of it stays.
            ("solid.7z", seven(&files, true), true), ("whole.zip", zip(&small_one), false), ("whole.7z", seven(&small_one, false), false), ("damaged.zip", damaged, false),
            ("no archive.zip", noise(500_000, 5), false),
            // In a zip it would be larger than the .7z with everything.
            ("dense.7z", seven(&[("Game.sfc", &text_only), ("x.pdf", &text_only)], false), false),
        ];
        for (name, data, _) in &all {
            fake.files.insert(format!("/g/{name}"), data.clone());
        }
        let base = Address::parse("sftp://nas").unwrap().0;
        let warm = Warm::new(&dirs, 0);
        for (name, data, part) in &all {
            let (address, known) = (base.at(&format!("/g/{name}")), Known { signature: Some(format!("{}-1000", data.len())), wish: Wish::Game, ..Default::default() });
            let progress = Progress::default();
            let bring = |online: bool| super::bring(&dirs, 1_000_000_000.into(), &address, &known, &progress, &mut || if online { Ok(Box::new(fake.clone())) } else { Err(Trouble::Other("off".into())) }).unwrap().unwrap()[0].clone();
            fake.read.lock().unwrap().clear();
            let copy = bring(true);
            let read: u64 = fake.read.lock().unwrap().iter().map(|r| r.1).sum();
            let size = copy.metadata().unwrap().len();
            assert_eq!(copy.extension().unwrap() == "zip", *part || name.ends_with("zip"), "{name}");
            assert_eq!((crate::packed::part_of(&copy).map(|p| p.0), size < data.len() as u64 * 78 / 100), (part.then_some(data.len() as u64), *part), "{name}");
            assert!(read <= if *part && !name.starts_with("solid") { 800_000 } else { data.len() as u64 }, "{name}: {read}");
            if *part {
                let found = archive_entries(&copy).unwrap();
                assert_eq!(found.iter().filter(|e| e.size > 0).map(|e| (e.name.as_str(), e.read(1 << 30) == game)).collect::<Vec<_>>(), [(files[0].0, true)], "{name}");
                if let Some(keep) = std::env::var_os("RFE_TEST_KEEP") {
                    std::fs::copy(&copy, Path::new(&keep).join(name).with_added_extension("zip")).unwrap();
                }
            } else {
                assert!(std::fs::read(&copy).unwrap() == *data, "{name}");
            }
            let (done, total) = (progress.done.load(Relaxed), progress.total.load(Relaxed));
            assert!(done <= total + 200_000 && done + 200_000 >= total, "{name}: {done} of {total}");
            // It is the newest there is, and stays so where it is kept.
            assert_eq!(bring(false), copy);
            warm.keep(&address.to_path(), true).unwrap();
            fake.read.lock().unwrap().clear();
            assert!(bring(true).starts_with(&dirs.kept) && fake.read.lock().unwrap().is_empty(), "{name}");
        }
        assert!(crate::partial::all(&dirs.cache).is_empty());
        // A .7z beside a zip with its name stays what it is.
        for name in ["both.7z", "both.zip"] {
            fake.files.insert(format!("/g/{name}"), if name.ends_with("7z") { seven(&files, false) } else { zip(&files) });
        }
        let known = Known { wish: Wish::Game, ..Default::default() };
        let bring = |fake: &Fake, name: &str| super::bring(&dirs, 1_000_000_000.into(), &base.at(&format!("/g/{name}")), &known, &Progress::default(), &mut || Ok(Box::new(fake.clone()))).unwrap().unwrap()[0].clone();
        let both = ["both.7z", "both.zip"].map(|n| bring(&fake, n));
        assert!(both[0].extension().unwrap() == "7z" && both[1].extension().unwrap() == "zip" && both.iter().all(|b| b.is_file()));
        // Another version of one: there is never an older one beside the new one.
        let seven_of = |small: bool| if small { seven(&files[..2], false) } else { seven(&small_one, false) };
        for small in [true, false, true] {
            fake.files.insert("/g/new.7z".into(), seven_of(small));
            let copy = bring(&fake, "new.7z");
            let all: Vec<_> = ["7z", "zip"].iter().map(|e| copy.with_extension(e)).filter(|p| p.is_file()).collect();
            assert_eq!((all, copy.extension().unwrap() == "zip"), (vec![copy.clone()], small));
        }
        warm.remove(&bring(&fake, "new.7z")).unwrap();
        assert!(!warm.has_any(&base.at("/g/new.7z").to_path()));
        // Cancelled, it is no copy.
        let progress = Progress { cancel: true.into(), ..Default::default() };
        let known = Known { wish: Wish::Game, ..Default::default() };
        fake.files.insert("/g/b.zip".into(), zip(&files));
        assert_eq!(super::bring(&dirs, 1_000_000_000.into(), &base.at("/g/b.zip"), &known, &progress, &mut || Ok(Box::new(fake.clone()))), Ok(None));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bringing() {
        let (root, dirs) = dirs("warm");
        let mut fake = Fake::default();
        for (path, data) in [
            ("/g/One.nes", vec![1; 400]), ("/g/Two.nes", vec![2; 400]), ("/g/Set.m3u", b"Disc 1/A.cue\n../secret.nes\n/etc/passwd\n".to_vec()),
            ("/g/Disc 1/A.cue", b"FILE \"a.BIN\" BINARY\n TRACK 01 MODE1/2352\n INDEX 01 00:00:00\n".to_vec()), ("/g/Disc 1/A.bin", vec![3; 300]), ("/g/Disc 1/A.sbi", vec![4; 10]),
            ("/g/Disc 1/other.bin", vec![9; 99]), ("/g/mslug.zip", vec![5; 100]), ("/g/neogeo.zip", vec![6; 100]), ("/secret.nes", vec![7; 5]),
        ] {
            fake.files.insert(path.into(), data);
        }
        let base = Address::parse("sftp://nas").unwrap().0;
        let bring = |path: &str, limit: u64, known: &Known, online: bool| {
            let result = bring(&dirs, limit.into(), &base.at(path), known, &Progress::default(), &mut || if online { Ok(Box::new(fake.clone())) } else { Err(Trouble::Other("off".into())) });
            result.map(|files| files.map(|f| f[0].clone()))
        };
        let none = Known::default();
        let one = bring("/g/One.nes", 1000, &none, true).unwrap().unwrap();
        assert_eq!((std::fs::read(&one).unwrap(), one.file_name().unwrap().to_str()), (vec![1; 400], Some("One.nes")));
        // It is there: with what the library knows nobody is asked, and without a connection it has to do.
        fake.read.lock().unwrap().clear();
        for (known, online) in [(Known { signature: Some("400-1000".into()), arcade: false, ..Default::default() }, false), (Known::default(), false), (Known::default(), true)] {
            assert_eq!(bring("/g/One.nes", 1000, &known, online), Ok(Some(one.clone())));
        }
        assert!(fake.read.lock().unwrap().is_empty());
        let warm = Warm::new(&dirs, 0);
        let is_here = |path: &str| warm.is_here(&base.at(path).to_path());
        assert_eq!(["/g/One.nes", "/g/Two.nes"].map(|p| warm.whereabouts(&base.at(p).to_path())), [Whereabouts::Cached, Whereabouts::Server]);
        assert_eq!(warm.whereabouts(Path::new("/g/Two.nes")), Whereabouts::Own);
        assert!(is_here("/g/One.nes") && !is_here("/g/Two.nes") && warm.is_here(Path::new("/g/Two.nes")));
        assert!(bring("/g/Two.nes", 1000, &none, false).is_err() && bring("/g/Three.nes", 1000, &none, true).is_err());
        // A disc comes with everything that it names. What is outside of the server's folders is not here.
        let set = bring("/g/Set.m3u", 1000, &none, true).unwrap().unwrap();
        let folder = set.parent().unwrap();
        assert!(folder.join("Disc 1/A.bin").is_file() && folder.join("Disc 1/A.sbi").is_file() && !folder.join("Disc 1/other.bin").exists());
        assert!(bring("/g/Set.m3u", 1000, &none, false).unwrap().is_some());
        // No more room: what was played longest ago goes, even all else for one that is too large.
        Warm::new(&dirs, 0).touch(&one, false);
        let two = bring("/g/Two.nes", 1000, &none, true).unwrap().unwrap();
        assert!(one.is_file(), "only when it is over");
        Warm::new(&dirs, 1000).close(&two);
        assert!(two.is_file() && !one.exists() && set.is_file());
        // Even one that is too large for the cache is played from there, and takes no other's place.
        assert!(bring("/g/One.nes", 700, &none, true).unwrap().unwrap().is_file() && two.is_file());
        Warm::new(&dirs, 399).close(&one);
        assert!(!one.exists());
        // To keep a disc: all of it goes to the other folder, but for what others in the cache need.
        let names = |folder: &Path| { let mut n: Vec<_> = Warm::all_in(folder).iter().map(|f| f.0.file_name().unwrap().to_str().unwrap().to_string()).collect(); n.sort(); n.join(" ") };
        let disc = base.at("/g/Disc 1/A.cue").to_path();
        ["/g/Set.m3u", "/g/Two.nes", "/g/Disc 1/A.cue"].iter().for_each(|p| drop(bring(p, 1000, &none, true).unwrap().unwrap()));
        warm.keep(&disc, true).unwrap();
        assert_eq!((names(&dirs.kept), names(&warm.root)), ("A.bin A.cue A.sbi".into(), "A.bin A.cue A.sbi Set.m3u Two.nes secret.nes".into()));
        warm.keep(&base.at("/g/Set.m3u").to_path(), true).unwrap();
        assert_eq!((names(&dirs.kept), names(&warm.root)), ("A.bin A.cue A.sbi Set.m3u secret.nes".into(), "Two.nes".into()));
        assert!(warm.is_kept(&disc) && warm.whereabouts(&disc) == Whereabouts::Kept && warm.size(&disc).is_none() && warm.keep(&base.at("/g/One.nes").to_path(), true).is_err());
        // It is played from there, whatever the cache may hold, and what is missing or new comes there.
        let kept = bring("/g/Disc 1/A.cue", 0, &none, false).unwrap().unwrap();
        Warm::new(&dirs, 0).close(&kept);
        assert!(kept.starts_with(&dirs.kept) && kept.is_file());
        fake.files.insert("/g/Disc 1/A.bin".into(), vec![4; 200]);
        assert_eq!(super::bring(&dirs, 1000.into(), &base.at("/g/Disc 1/A.cue"), &none, &Progress::default(), &mut || Ok(Box::new(fake.clone()))).unwrap().unwrap()[0], kept);
        assert_eq!(std::fs::read(kept.with_file_name("A.bin")).unwrap(), vec![4; 200]);
        warm.keep(&base.at("/g/Set.m3u").to_path(), false).unwrap();
        assert_eq!((names(&dirs.kept), warm.is_kept(&disc)), (String::new(), false));
        assert_eq!(names(&warm.root), "A.bin A.cue A.sbi Set.m3u Two.nes secret.nes");
        let bring = |path: &str, limit: u64, known: &Known, _: bool| super::bring(&dirs, limit.into(), &base.at(path), known, &Progress::default(), &mut || Ok(Box::new(fake.clone()))).map(|files| files.map(|f| f[0].clone()));
        // An arcade game's machine
        let game = bring("/g/mslug.zip", 1000, &Known { arcade: true, ..Default::default() }, true).unwrap().unwrap();
        assert!(game.with_file_name("neogeo.zip").is_file());
        warm.keep(&base.at("/g/mslug.zip").to_path(), true).unwrap();
        assert_eq!(names(&dirs.kept), "mslug.zip neogeo.zip");
        warm.keep(&base.at("/g/mslug.zip").to_path(), false).unwrap();
        // A game that is another now
        fake.files.insert("/g/mslug.zip".into(), vec![8; 120]);
        let progress = Progress::default();
        let again = super::bring(&dirs, 1000.into(), &base.at("/g/mslug.zip"), &none, &progress, &mut || Ok(Box::new(fake.clone()))).unwrap().unwrap();
        assert_eq!((std::fs::read(&again[0]).unwrap(), progress.done.load(Relaxed)), (vec![8; 120], 120));
        // Cancelled: only what had come of it is left, and it goes on from there.
        progress.cancel.store(true, Relaxed);
        assert_eq!(super::bring(&dirs, 1000.into(), &base.at("/g/One.nes"), &none, &progress, &mut || Ok(Box::new(fake.clone()))), Ok(None));
        let left: Vec<_> = std::fs::read_dir(&dirs.cache).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).filter(|n| n != "remote" && n != "sheets" && n != "partial").collect();
        assert!(left.is_empty(), "{left:?}");
        let progress = Progress::default();
        assert!(super::bring(&dirs, 1000.into(), &base.at("/g/One.nes"), &none, &progress, &mut || Ok(Box::new(fake.clone()))).unwrap().is_some());
        assert_eq!((progress.done.load(Relaxed), partial::all(&dirs.cache).len()), (progress.total.load(Relaxed), 0));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn newer_ones() {
        let (root, dirs) = dirs("updates");
        let mut fake = Fake::default();
        fake.files.insert("/g/A.cue".into(), b"FILE \"A.bin\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n".to_vec());
        fake.files.insert("/g/A.bin".into(), vec![1; 300_000]);
        let game = Address::of(Path::new("ftp://far/g/A.cue")).unwrap();
        let path = game.to_path();
        let bring = |fake: &Fake, progress: &Progress| super::bring(&dirs, 1_000_000_000.into(), &game, &Known { signature: Some(format!("{}-1000", fake.files["/g/A.cue"].len())), arcade: false, ..Default::default() }, progress, &mut || Ok(Box::new(fake.clone())));
        let copy = bring(&fake, &Progress::default()).unwrap().unwrap();
        let warm = Warm::new(&dirs, 1_000_000_000);
        let found = |size: u64| vec![(path.clone(), vec![(path.clone(), fake.files["/g/A.cue"].len() as u64, 1000), (game.at("/g/A.bin").to_path(), size, 1000)])];
        let folder = [PathBuf::from("ftp://far/g")];
        crate::updates::set(&dirs, &folder, &[], found(300_000)).unwrap();
        assert!(!crate::updates::is_outdated(&dirs, &path));
        // Only what the sheet names is another.
        crate::updates::set(&dirs, &folder, &[], found(400_000)).unwrap();
        assert!(crate::updates::is_outdated(&dirs, &path) && crate::updates::outdated(&dirs) == [path.clone()]);
        // One that was not looked at stays known.
        crate::updates::set(&dirs, &folder, &folder, Vec::new()).unwrap();
        assert!(crate::updates::is_outdated(&dirs, &path));
        fake.files.insert("/g/A.bin".into(), vec![2; 400_000]);
        // Cancelled, the older one is as it was.
        let cancelled = Progress::default();
        cancelled.cancel.store(true, Relaxed);
        assert!(bring(&fake, &cancelled).unwrap().is_none());
        assert!(std::fs::read(&copy[1]).unwrap() == vec![1; 300_000] && warm.as_it_is(&path).as_ref() == Some(&copy[0]) && partial::games(&dirs.cache).contains(&path));
        warm.keep(&path, true).unwrap();
        let copy = bring(&fake, &Progress::default()).unwrap().unwrap();
        assert!(copy[1].starts_with(&dirs.kept) && std::fs::read(&copy[1]).unwrap() == vec![2; 400_000]);
        assert!(!crate::updates::is_outdated(&dirs, &path) && partial::all(&dirs.cache).is_empty() && warm.has_any(&path));
        // Without room for both, the older one goes first.
        fake.files.insert("/g/A.bin".into(), vec![3; 500_000]);
        let tight = Warm { free: Some(400_000 + LEAVE), ..Warm::new(&dirs, 1_000_000_000) };
        assert!(plan(&dirs, &tight, &game, false, &mut fake.clone()).is_err() && !copy[1].exists() && copy[0].exists());
        // All goes, also what is not complete.
        assert!(!warm.is_here(&path) && warm.has_any(&path));
        std::fs::write(&copy[1], "x").unwrap();
        warm.forget(&path).unwrap();
        assert!(!warm.has_any(&path) && !copy[0].exists() && !copy[1].exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_longer_kept() {
        let (root, dirs) = dirs("unkept");
        let base = Address::parse("sftp://nas").unwrap().0;
        let game = |name: &str| base.at(&format!("/g/{name}")).to_path();
        let put = |folder: &Path, name: &str, data: &[u8], minutes_ago: u64| {
            let file = Warm::place_in(folder, &base.at(&format!("/g/{name}")));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, data).unwrap();
            File::open(&file).unwrap().set_times(FileTimes::new().set_accessed(SystemTime::now() - Duration::from_secs(minutes_ago * 60))).unwrap();
            file
        };
        let warm = |all: u64, one_disk: bool| Warm { one_disk: Some(one_disk), ..Warm::new(&dirs, all) };
        let cache = dirs.cache.join("remote");
        // Kept ones do not count.
        let (a, b) = (put(&cache, "a.nes", &[1; 400], 9), put(&cache, "b.nes", &[2; 400], 5));
        put(&dirs.kept, "old.nes", &[3; 400], 99);
        warm(1000, true).clean();
        assert!(a.exists() && b.exists() && warm(1000, true).room().is_for(200));
        // Then it does. Nothing goes at once, and it can be kept again.
        let old = Warm::place_in(&cache, &base.at("/g/old.nes"));
        for on in [false, true, false] {
            warm(1000, true).keep(&game("old.nes"), on).unwrap();
            assert!(a.exists() && b.exists() && warm(1000, true).is_kept(&game("old.nes")) == on && old.exists() != on);
        }
        // It goes before those that were played since, but not if it is the newest.
        warm(1000, true).clean();
        assert!(a.exists() && b.exists() && !old.exists());
        let new = put(&dirs.kept, "new.nes", &[3; 400], 1);
        warm(1000, true).keep(&game("new.nes"), false).unwrap();
        warm(1000, true).clean();
        assert!(!a.exists() && b.exists() && !new.exists() && warm(1000, true).is_here(&game("new.nes")));
        // One that can never stay takes no other's place, though it is the newest, and no part of it is left.
        let disc = |folder: &Path| {
            put(folder, "Set.m3u", b"1.cue\n2.cue\n", 0);
            for n in ["1", "2"] {
                put(folder, &format!("{n}.cue"), format!("FILE \"{n}.bin\" BINARY\n TRACK 01 MODE1/2352\n INDEX 01 00:00:00\n").as_bytes(), 0);
                put(folder, &format!("{n}.bin"), &[n.as_bytes()[0]; 450], 0);
            }
        };
        disc(&dirs.kept);
        put(&dirs.kept, "c.nes", &[3; 400], 1);
        for one_disk in [true, false] {
            let warm = |all| Warm { free: Some(LEAVE + 450), ..warm(all, one_disk) };
            // There being others in the cache makes no difference.
            assert_eq!(["Set.m3u", "c.nes", "b.nes"].map(|n| warm(1000).needs_keeping(&game(n))), [true, false, false]);
            assert_eq!(["Set.m3u", "c.nes"].map(|n| warm(5000).needs_keeping(&game(n))), [!one_disk, false]);
            assert!(warm(0).needs_keeping(&game("c.nes")));
        }
        warm(1000, true).forget(&game("c.nes")).unwrap();
        assert!(warm(1000, true).is_too_large(&game("Set.m3u")) && !warm(1000, true).is_too_large(&game("b.nes")));
        warm(1000, true).keep(&game("Set.m3u"), false).unwrap();
        assert!(warm(1000, true).is_here(&game("Set.m3u")));
        warm(1000, true).clean();
        assert!(b.exists() && Warm::all_in(&cache).len() == 2);
        // From another disk it is not even copied then, but a smaller one is.
        disc(&dirs.kept);
        warm(1000, false).keep(&game("Set.m3u"), false).unwrap();
        assert!(Warm::all_in(&dirs.kept).is_empty() && Warm::all_in(&cache).len() == 2);
        put(&dirs.kept, "old.nes", &[3; 40], 99);
        warm(1000, false).keep(&game("old.nes"), false).unwrap();
        assert!(old.exists() && Warm::all_in(&dirs.kept).is_empty());
        // Room for the last game only: that is not the one that was kept.
        warm(0, true).clean();
        assert!(!old.exists() && !b.exists() && warm(0, true).is_here(&game("new.nes")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_the_last_game() {
        let (root, dirs) = dirs("last");
        let warm = Warm::new(&dirs, 0);
        let put = |name: &str, minutes_ago: u64| {
            let file = warm.root.join("nas").join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "x").unwrap();
            File::open(&file).unwrap().set_times(FileTimes::new().set_accessed(SystemTime::now() - Duration::from_secs(minutes_ago * 60))).unwrap();
            file
        };
        let (old, cue, bin) = (put("old.nes", 9), put("new/a.cue", 1), put("new/a.bin", 5));
        std::fs::write(&cue, "FILE \"a.bin\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n").unwrap();
        warm.close(&cue);
        assert!(!old.exists() && cue.exists() && bin.exists());
        let next = put("next.nes", 0);
        warm.touch(&next, true);
        warm.clean();
        assert!(next.exists() && !cue.exists() && !bin.exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
