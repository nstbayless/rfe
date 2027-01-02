//! Copies of files on servers of which only parts are there. Beside the file, which has holes where nothing
//! was read yet, is a map of its blocks, like aria2's control files have. What was once read of a disc need not
//! be read again, not even when the whole game is downloaded later; that also goes on where it was cancelled.

use crate::cores::Dirs;
use crate::remote::{Address, Failure, Item, Server};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const BLOCK: u64 = 64 << 10;
/// After so many new bytes the map is written.
const SAVE: u64 = 16 << 20;

pub struct Partial {
    file: File,
    pub path: PathBuf,
    /// The first line says of what file this is; then there is a bit for each block, and at the end the game it is of.
    /// None: it is not to stay.
    map: Option<(PathBuf, String, String)>,
    have: Vec<u8>,
    size: u64,
    unsaved: u64,
    taken: bool,
    made: bool,
}

fn folder(cache: &Path) -> PathBuf {
    cache.join("partial")
}

/// False: another has it
fn lock(file: &File) -> bool {
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

impl Partial {
    /// What is there of this version of the file, which belongs to `game`. Err: also if it is in use
    pub fn open(dirs: &Dirs, address: &Address, item: &Item, game: &Address) -> io::Result<Partial> {
        std::fs::create_dir_all(folder(&dirs.cache))?;
        let name = address.to_path().to_string_lossy().into_owned();
        // Two names with the same checksum: the first line tells.
        let path = folder(&dirs.cache).join(format!("{:08x}.part", crc32fast::hash(name.as_bytes())));
        let file = File::options().read(true).write(true).create(true).truncate(false).open(&path)?;
        // It may have been moved away between the two.
        let there = |file: &File| Ok::<bool, io::Error>(path.metadata().is_ok_and(|m| file.metadata().is_ok_and(|f| f.ino() == m.ino())));
        if !lock(&file) || !there(&file)? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let first = format!("{} {} {}\n", item.size, item.time, name.replace('\n', " "));
        let side = path.with_extension("map");
        let long = item.size.div_ceil(BLOCK).div_ceil(8) as usize;
        let have = std::fs::read(&side).ok().and_then(|m| m.strip_prefix(first.as_bytes()).map(<[u8]>::to_vec)).filter(|m| m.len() >= long && file.metadata().is_ok_and(|f| f.len() == item.size));
        let have = match have {
            Some(mut have) => {
                have.truncate(long);
                have
            }
            None => {
                let _ = std::fs::remove_file(&side);
                file.set_len(0)?;
                file.set_len(item.size)?;
                vec![0; long]
            }
        };
        // It says when this was last of use.
        let _ = file.set_modified(SystemTime::now());
        Ok(Partial { file, path, map: Some((side, first, game.to_path().to_string_lossy().into_owned())), have, size: item.size, unsaved: 0, taken: false, made: false })
    }

    /// An empty one at this place, which goes when it is dropped
    pub fn fresh(path: PathBuf, size: u64) -> io::Result<Partial> {
        let file = File::options().read(true).write(true).create(true).truncate(true).open(&path)?;
        file.set_len(size)?;
        Ok(Partial { file, path, map: None, have: vec![0; size.div_ceil(BLOCK).div_ceil(8) as usize], size, unsaved: 0, taken: false, made: false })
    }

    /// A file that is complete already, like `fresh`
    pub fn made(path: PathBuf, size: u64) -> io::Result<Partial> {
        let file = File::options().read(true).write(true).open(&path)?;
        Ok(Partial { file, path, map: None, have: vec![0xff; size.div_ceil(BLOCK).div_ceil(8) as usize], size, unsaved: 0, taken: false, made: true })
    }

    pub fn is_made(&self) -> bool {
        self.made
    }

    fn blocks(&self) -> u64 {
        self.size.div_ceil(BLOCK)
    }

    pub fn has(&self, block: u64) -> bool {
        self.have.get((block / 8) as usize).is_some_and(|b| b >> (block % 8) & 1 == 1)
    }

    /// The first missing blocks in a row of those from `first` up to `last`: where they start, and how many there are
    pub fn missing_in(&self, first: u64, last: u64) -> Option<(u64, u64)> {
        let last = last.min(self.blocks());
        let first = (first..last).find(|b| !self.has(*b))?;
        Some((first, (first..last).take_while(|b| !self.has(*b)).count() as u64))
    }

    pub fn is_complete(&self) -> bool {
        self.missing_in(0, u64::MAX).is_none()
    }

    /// In bytes
    pub fn there(&self) -> u64 {
        (0..self.blocks()).filter(|b| self.has(*b)).map(|b| BLOCK.min(self.size - b * BLOCK)).sum()
    }

    pub fn read(&self, at: u64, n: usize) -> io::Result<Vec<u8>> {
        let mut out = vec![0; (n as u64).min(self.size.saturating_sub(at)) as usize];
        self.read_into(at, &mut out)?;
        Ok(out)
    }

    pub fn read_into(&self, at: u64, out: &mut [u8]) -> io::Result<()> {
        self.file.read_exact_at(out, at)
    }

    /// Takes these bytes. What is put in a row has to start where a block does.
    pub fn put(&mut self, at: u64, b: &[u8]) -> io::Result<()> {
        self.file.write_all_at(b, at)?;
        // Only those that are there from end to end
        let now = at + b.len() as u64;
        (at / BLOCK..if now == self.size { self.blocks() } else { now / BLOCK }).for_each(|n| self.have[(n / 8) as usize] |= 1 << (n % 8));
        self.unsaved += b.len() as u64;
        Ok(())
    }

    /// Gets these blocks. `on`: told how much has come, and whether to go on. False: it was stopped.
    pub fn fetch(&mut self, server: &mut dyn Server, path: &str, first: u64, count: u64, on: &mut dyn FnMut(u64) -> bool) -> Result<bool, Failure> {
        let end = ((first + count) * BLOCK).min(self.size);
        let mut at = first * BLOCK;
        let (mut written, mut go) = (Ok(()), true);
        let result = server.read(path, at, end - at, &mut |b| {
            let b = &b[..b.len().min((end - at) as usize)];
            written = self.put(at, b);
            at += b.len() as u64;
            go = on(b.len() as u64);
            written.is_ok() && go
        });
        if let Some(map) = self.map_to_save(false) {
            map.store();
        }
        written.map_err(|e| Failure { lost: false, text: t!("cannot write to {folder}: {e}", folder = self.path.parent().unwrap_or(&self.path).display(), e) })?;
        result.map(|()| go)
    }

    /// Gets all that is missing. False: it was stopped.
    pub fn complete(&mut self, server: &mut dyn Server, path: &str, on: &mut dyn FnMut(u64) -> bool) -> Result<bool, Failure> {
        // So that the map is written now and then
        const AT_ONCE: u64 = (256 << 20) / BLOCK;
        let mut from = 0;
        while let Some((first, count)) = self.missing_in(from, u64::MAX) {
            let count = count.min(AT_ONCE);
            if !self.fetch(server, path, first, count, on)? {
                return Ok(false);
            }
            if !(first..first + count).all(|b| self.has(b)) {
                let size = self.there();
                return Err(Failure { lost: false, text: t!("{path}: incomplete transfer ({size} of {all} bytes)", path, size, all = self.size) });
            }
            from = first + count;
        }
        Ok(true)
    }

    /// What is there by now, if that is much more than was saved, or (`all`) anything new
    pub fn map_to_save(&mut self, all: bool) -> Option<Map> {
        let (side, first, game) = self.map.as_ref().filter(|_| self.unsaved > if all { 0 } else { SAVE })?;
        let map = Map { file: self.file.try_clone().ok()?, path: side.clone(), text: [first.as_bytes(), &self.have, game.as_bytes()].concat() };
        self.unsaved = 0;
        Some(map)
    }

    /// The file, which is complete, is moved elsewhere by the caller.
    pub fn take(mut self) -> PathBuf {
        self.taken = true;
        if let Some((side, ..)) = &self.map {
            let _ = std::fs::remove_file(side);
        }
        self.path.clone()
    }
}

pub struct Map {
    file: File,
    path: PathBuf,
    text: Vec<u8>,
}

impl Map {
    pub fn store(self) {
        // It must not say more than what is on the disk.
        if self.file.sync_data().is_ok() {
            let _ = crate::cores::write_atomic(&self.path, &self.text);
        }
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        match (self.taken, self.map.is_some()) {
            (true, _) => {}
            (_, false) => drop(std::fs::remove_file(&self.path)),
            // With nothing in it, it is of no use.
            _ if self.have.iter().all(|b| *b == 0) => {
                let _ = std::fs::remove_file(&self.path);
            }
            _ => self.map_to_save(true).into_iter().for_each(|m| m.store()),
        }
    }
}

/// All that are there: with their size on the disk, those that were not used for the longest first
pub fn all(cache: &Path) -> Vec<(PathBuf, u64)> {
    let mut all: Vec<_> = std::fs::read_dir(folder(cache)).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "part"))
        .filter_map(|e| e.metadata().ok().map(|m| (m.modified().ok(), e.path(), m.blocks() * 512))).collect();
    all.sort();
    all.into_iter().map(|(_, p, s)| (p, s)).collect()
}

/// The games that there is anything of
pub fn games(cache: &Path) -> std::collections::HashSet<PathBuf> {
    all(cache).into_iter().filter_map(|a| owner(&a.0)).collect()
}

/// The game that this is a part of
fn owner(part: &Path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let map = std::fs::read(part.with_extension("map")).ok()?;
    let line = map.iter().position(|b| *b == b'\n')?;
    let size: u64 = std::str::from_utf8(&map[..line]).ok()?.split(' ').next()?.parse().ok()?;
    let game = map.get(line + 1 + size.div_ceil(BLOCK).div_ceil(8) as usize..)?;
    Some(std::ffi::OsStr::from_bytes(game).into())
}

/// Those of this game
pub fn of_game(cache: &Path, game: &Path) -> Vec<PathBuf> {
    all(cache).into_iter().map(|a| a.0).filter(|p| owner(p).is_some_and(|o| o == game)).collect()
}

/// Not one that is in use
pub fn remove(part: &Path) -> bool {
    File::open(part).is_ok_and(|f| lock(&f) && {
        let _ = std::fs::remove_file(part.with_extension("map"));
        std::fs::remove_file(part).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server with one file, which notes what is read, and may break off
    struct One(Vec<u8>, Vec<(u64, u64)>, u64);

    impl Server for One {
        fn list(&mut self, _: &str) -> Result<Vec<Item>, Failure> {
            Ok(Vec::new())
        }

        fn read(&mut self, _: &str, from: u64, len: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Failure> {
            self.1.push((from, len));
            for b in self.0[from as usize..(from + len.min(self.2)) as usize].chunks(10_001) {
                if !sink(b) {
                    break;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn parts_stay() {
        let (root, dirs) = crate::warm::tests::dirs("partial");
        let data: Vec<u8> = (0..BLOCK * 5 + 100).map(|n| (n * 7 / 3) as u8).collect();
        let item = Item { name: "a.bin".into(), folder: false, size: data.len() as u64, time: 5 };
        let address = Address::of(Path::new("ftp://far/a.bin")).unwrap();
        let game = Address::of(Path::new("ftp://far/a.cue")).unwrap();
        let open = |item: &Item| Partial::open(&dirs, &address, item, &game);
        let mut far = One(data.clone(), Vec::new(), u64::MAX);
        let mut p = open(&item).unwrap();
        // Only one at a time
        assert!(open(&item).is_err());
        assert!(p.fetch(&mut far, "", 2, 1, &mut |_| true).unwrap());
        assert_eq!((p.there(), p.read(2 * BLOCK + 9, 50).unwrap()), (BLOCK, data[(2 * BLOCK + 9) as usize..][..50].to_vec()));
        drop(p);
        assert_eq!((all(&dirs.cache).len(), of_game(&dirs.cache, &game.to_path()).len(), of_game(&dirs.cache, &address.to_path()).len()), (1, 1, 0));
        // Stopped within a block: that one is not there.
        let mut p = open(&item).unwrap();
        let mut n = 0;
        assert!(!p.complete(&mut far, "", &mut |b| { n += b; n < BLOCK + 20_000 }).unwrap());
        assert_eq!((p.there(), p.has(0), p.has(1)), (2 * BLOCK, true, false));
        drop(p);
        // Then only what is missing is read.
        far.1.clear();
        let mut p = open(&item).unwrap();
        assert!(p.complete(&mut far, "", &mut |_| true).unwrap() && p.is_complete());
        assert_eq!(far.1, [(BLOCK, BLOCK), (3 * BLOCK, 2 * BLOCK + 100)]);
        let place = p.take();
        assert!(std::fs::read(&place).unwrap() == data);
        std::fs::remove_file(place).unwrap();
        // A server that sends less, and another version of the file
        let mut p = open(&item).unwrap();
        far.2 = BLOCK + 5;
        assert!(p.complete(&mut far, "", &mut |_| true).is_err());
        assert_eq!(p.there(), BLOCK);
        assert!(!remove(&p.path));
        drop(p);
        assert_eq!(open(&Item { time: 6, ..item.clone() }).unwrap().there(), 0);
        assert!(all(&dirs.cache).is_empty());
        let one = Partial::fresh(root.join("x"), 10).unwrap();
        drop(one);
        assert!(!root.join("x").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
