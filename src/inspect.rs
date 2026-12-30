//! Looks into games: their headers, and the tracks and files of discs. Of what is on a server only
//! the parts that are looked at are read.
use crate::cores::{Dirs, Progress};
use crate::partial::{Partial, BLOCK};
use crate::remote::{self, Address, Server};
use crate::warm::Skeleton;
use gamechecker::contents::{Contents, Item};
use gamechecker::inspect::{self, Field};
use gamechecker::readers::{self, Place, Source};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{atomic::Ordering::Relaxed, mpsc, Arc, Mutex};

const DISCS: [&str; 14] = ["cue", "ccd", "chd", "gdi", "iso", "m3u", "img", "bin", "ciso", "rvz", "wia", "wbfs", "gcz", "gcm"];

fn ext(path: &Path) -> String {
    readers::ext_of(&path.to_string_lossy())
}

/// Can the files on this game's disc be listed? Not those of a disc in an archive
pub fn has_contents(system: &str, game: &Path) -> bool {
    (inspect::is_disc(system) || ["gc", "wii", "xbox"].contains(&system)) && DISCS.contains(&ext(game).as_str())
}

/// Is it on a disc, in whatever kind of file?
pub fn is_on_disc(system: &str, game: &Path) -> bool {
    (inspect::is_disc(system) || ["gc", "wii", "xbox"].contains(&system)) && !["wad", "pce", "hu"].contains(&ext(game).as_str())
}

/// Is there a header to show?
pub fn has_header(system: &str, game: &Path) -> bool {
    has_contents(system, game) || system == "wii" && ext(game) == "wad" || inspect::has_header(system) && !inspect::is_disc(system) && !["gc", "wii", "xbox"].contains(&system)
}

/// Where a game is
pub enum From {
    Here(PathBuf),
    There(Box<dyn Server>, Address),
}

/// So much more is read at most, if it is read in a row. A server takes a while to answer, however little is
/// asked for.
const AHEAD: u64 = (4 << 20) / BLOCK;

struct Link {
    /// How much is asked for, and how much of it has come
    progress: Arc<Progress>,
    server: Mutex<Box<dyn Server>>,
    /// Why the last read did not work
    failure: Mutex<Option<String>>,
}

/// A file on a server. What was read of it stays, see `partial`.
struct Far {
    link: Arc<Link>,
    path: String,
    size: u64,
    part: Mutex<Partial>,
    /// The block after those that were read last, and how many come beside those that are asked for
    ahead: Mutex<(u64, u64)>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Source for Far {
    fn read_at(&self, off: u64, n: usize) -> Vec<u8> {
        let end = (off + n as u64).min(self.size);
        if off >= end {
            return Vec::new();
        }
        let mut part = lock(&self.part);
        let (first, last) = (off / BLOCK, end.div_ceil(BLOCK));
        while let Some((from, _)) = part.missing_in(first, last) {
            let mut ahead = lock(&self.ahead);
            ahead.1 = if from == ahead.0 { (ahead.1 * 2).clamp(4, AHEAD) } else { 0 };
            let count = part.missing_in(from, last + ahead.1).map_or(1, |m| m.1);
            let progress = &self.link.progress;
            progress.total.fetch_add((count * BLOCK).min(self.size - from * BLOCK), Relaxed);
            let result = part.fetch(lock(&self.link.server).as_mut(), &self.path, from, count, &mut |n| {
                progress.done.fetch_add(n, Relaxed);
                true
            });
            ahead.0 = from + count;
            if let Err(e) = result {
                *lock(&self.link.failure) = Some(e.text);
                break;
            }
            if !part.has(from) {
                break;
            }
        }
        // Up to the first that did not come
        let end = part.missing_in(first, last).map_or(end, |m| end.min(m.0 * BLOCK));
        part.read(off, end.saturating_sub(off) as usize).unwrap_or_default()
    }

    fn chunks(&self, off: u64, n: u64, f: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        let mut at = off;
        while at < off + n {
            let part = self.read_at(at, (off + n - at).min(1 << 20) as usize);
            if part.is_empty() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            f(&part);
            at += part.len() as u64;
        }
        Ok(())
    }
}

/// The game, in the thread that reads from it
pub struct Game {
    system: String,
    /// More than one with a playlist
    pub discs: Vec<PathBuf>,
    place: Box<dyn Fn(&Path) -> Place>,
    opened: HashMap<usize, Option<Contents>>,
}

type Job = Box<dyn FnOnce(&mut Game) + Send>;

#[derive(Clone)]
pub struct Inspector {
    jobs: mpsc::Sender<Job>,
    link: Option<Arc<Link>>,
}

/// The discs that a playlist names, or the file itself
fn discs_of(file: &Path) -> Vec<PathBuf> {
    if ext(file) != "m3u" {
        return vec![file.into()];
    }
    let text = std::fs::read(file).unwrap_or_default();
    let folder = file.parent().unwrap_or(Path::new(""));
    String::from_utf8_lossy(&text).lines().map(|l| l.trim_start_matches('\u{feff}').trim()).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| readers::resolve_ci(folder, l)).collect()
}

impl Inspector {
    /// None: it is here.
    pub fn progress(&self) -> Option<Arc<Progress>> {
        self.link.as_ref().map(|l| l.progress.clone())
    }

    /// Takes as long as the server does.
    pub fn open(dirs: &Dirs, system: &str, from: From) -> Result<Inspector, String> {
        let (jobs, work) = mpsc::channel::<Job>();
        let system = system.to_string();
        let (link, prepared) = match from {
            From::Here(file) => (None, (file, None)),
            From::There(mut server, address) => {
                let mut skeleton = Skeleton::new(dirs).map_err(|e| e.text)?;
                skeleton.list(server.as_mut(), remote::parent(&address.path)).map_err(|e| e.text)?;
                if skeleton.parts(server.as_mut(), &address.path).map_err(|e| e.text)?.is_empty() {
                    return Err(t!("{address} not found", address));
                }
                let link = Arc::new(Link { progress: Default::default(), server: Mutex::new(server), failure: Mutex::default() });
                (Some(link.clone()), (skeleton.local(&address.path), Some((skeleton, link, dirs.clone(), address))))
            }
        };
        std::thread::spawn(move || {
            let (file, far) = prepared;
            let discs = discs_of(&file);
            let place: Box<dyn Fn(&Path) -> Place> = match far {
                None => Box::new(|p: &Path| Place::File(p.into())),
                Some((skeleton, link, dirs, address)) => {
                    let known: RefCell<HashMap<PathBuf, Place>> = RefCell::default();
                    Box::new(move |p: &Path| {
                        known.borrow_mut().entry(p.into()).or_insert_with(|| {
                            let Some((path, item)) = skeleton.remote(p).and_then(|r| skeleton.items.get(&r).map(|i| (r.clone(), i))) else { return Place::File(p.into()) };
                            // Another may be at it right now.
                            let part = Partial::open(&dirs, &address.at(&path), item, &address).or_else(|_| Partial::fresh(dirs.cache.join(crate::warm::unique("fetching")), item.size));
                            match part {
                                Ok(part) => Place::Far(Arc::new(Far { link: link.clone(), path, size: item.size, part: Mutex::new(part), ahead: Mutex::default() }), item.size),
                                Err(e) => {
                                    *lock(&link.failure) = Some(t!("cannot access the cache folder: {e}", e));
                                    Place::File(p.into())
                                }
                            }
                        }).clone()
                    })
                }
            };
            let mut game = Game { system, discs, place, opened: HashMap::new() };
            for job in work {
                job(&mut game);
            }
        });
        Ok(Inspector { jobs, link })
    }

    /// Waits for what `job` returns.
    pub fn ask<T: Send + 'static>(&self, job: impl FnOnce(&mut Game) -> T + Send + 'static) -> Result<T, String> {
        let (done, result) = mpsc::channel();
        let _ = self.jobs.send(Box::new(move |g| drop(done.send(job(g)))));
        let result = result.recv();
        if let Some(failure) = self.link.as_ref().and_then(|l| lock(&l.failure).take()) {
            return Err(failure);
        }
        result.map_err(|_| t!("The game cannot be read.").into())
    }
}

impl Game {
    pub fn contents(&mut self, disc: usize) -> Option<&Contents> {
        let (system, discs, place) = (&self.system, &self.discs, &self.place);
        self.opened.entry(disc).or_insert_with(|| Contents::open(system, discs.get(disc)?, place)).as_ref()
    }

    /// The header of the first disc or of the cartridge
    pub fn header(&mut self) -> Vec<Field> {
        let Some(file) = self.discs.first().cloned() else { return Vec::new() };
        let system = self.system.clone();
        if inspect::is_disc(&system) {
            return self.contents(0).and_then(|c| c.disc()).map_or(Vec::new(), |d| inspect::disc(&system, d));
        }
        let place = (self.place)(&file);
        if ["gc", "wii"].contains(&system.as_str()) {
            let boot = self.contents(0).and_then(|c| {
                let part = c.parts().iter().position(|p| p.mode == "game").unwrap_or(0);
                let folder = c.list(part, None).into_iter().next()?;
                let file = c.list(part, Some(&folder)).into_iter().find(|f| f.name == "boot.bin")?;
                Some(c.read(part, &file, 0, 0x440))
            });
            if let Some(boot) = boot {
                return inspect::of_gc_wii(&boot);
            }
        }
        if let Some(entries) = readers::archive_entries_from(&file, &place) {
            // The largest is the game, beside its texts.
            let Some(entry) = entries.iter().max_by_key(|e| e.size) else { return Vec::new() };
            return inspect::rom(&system, &readers::ext_of(&entry.name), &**entry, entry.size);
        }
        inspect::rom(&system, &ext(&file), &*place.source(), place.size())
    }
}

/// A file on a disc, or a whole track, read like any other file
pub struct Stream {
    pub inspector: Inspector,
    pub disc: usize,
    pub part: usize,
    /// None: the track
    pub file: Option<Item>,
    pub size: u64,
    at: u64,
    block: (u64, Vec<u8>),
}

impl Stream {
    pub fn new(inspector: &Inspector, disc: usize, part: usize, file: Option<Item>, size: u64) -> Stream {
        Stream { inspector: inspector.clone(), disc, part, file, size, at: 0, block: (0, Vec::new()) }
    }

    /// Up to `n` bytes from there on
    pub fn read_at(&self, from: u64, n: usize) -> Result<Vec<u8>, String> {
        let (disc, part, file) = (self.disc, self.part, self.file.clone());
        let n = (n as u64).min(self.size.saturating_sub(from)) as usize;
        self.inspector.ask(move |g| {
            let Some(c) = g.contents(disc) else { return Vec::new() };
            match &file {
                Some(file) => c.read(part, file, from, n),
                None => c.read_part(part, from, n),
            }
        })
    }
}

impl Read for Stream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.size {
            return Ok(0);
        }
        if !(self.block.0..self.block.0 + self.block.1.len() as u64).contains(&self.at) {
            self.block = (self.at, self.read_at(self.at, 128 << 10).map_err(io::Error::other)?);
        }
        let part = &self.block.1[(self.at - self.block.0) as usize..];
        let n = part.len().min(out.len());
        out[..n].copy_from_slice(&part[..n]);
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Stream {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (base, by) = match to {
            SeekFrom::Start(at) => (at, 0),
            SeekFrom::Current(by) => (self.at, by),
            SeekFrom::End(by) => (self.size, by),
        };
        self.at = base.checked_add_signed(by).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

impl symphonia::core::io::MediaSource for Stream {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.size)
    }
}

/// Bytes in a line of the hex view
pub const ROW: usize = 16;

pub fn hex_lines(at: u64, bytes: &[u8]) -> Vec<String> {
    bytes.chunks(ROW).enumerate().map(|(i, row)| {
        let mut line = format!("{:08X} ", at + (i * ROW) as u64);
        for n in 0..ROW {
            line += if n == ROW / 2 { "  " } else { " " };
            line += &row.get(n).map_or("  ".into(), |b| format!("{b:02X}"));
        }
        line + "  " + &row.iter().map(|b| if (0x20..0x7F).contains(b) { *b as char } else { '.' }).collect::<String>()
    }).collect()
}

/// None if this is no text. The end may be missing.
pub fn text(bytes: &[u8]) -> Option<String> {
    use encoding_rs::{SHIFT_JIS, UTF_8, WINDOWS_1252};
    // Many end with zeros, or DOS's end of file.
    let end = bytes.iter().rposition(|b| !matches!(b, 0 | 0x1A)).map_or(0, |i| i + 1);
    let bytes = &bytes[..end];
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) || bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Some(UTF_8.decode(bytes).0.into_owned());
    }
    if bytes.is_empty() || bytes.iter().any(|b| *b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C | 0x1B)) {
        return None;
    }
    // One that is cut off at the end is no fault.
    let fits = |e: &'static encoding_rs::Encoding| (0..4.min(bytes.len())).find_map(|cut| e.decode_without_bom_handling_and_without_replacement(&bytes[..bytes.len() - cut]));
    if let Some(text) = fits(UTF_8).or_else(|| fits(SHIFT_JIS)).filter(|t| !t.chars().any(|c| ('\u{80}'..'\u{a0}').contains(&c))) {
        return Some(text.into_owned());
    }
    let odd = bytes.iter().filter(|b| **b >= 0x7F).count();
    (odd * 5 < bytes.len()).then(|| WINDOWS_1252.decode(bytes).0.into_owned())
}

/// Lines of at most this many characters
pub fn wrapped(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        let (mut now, mut length) = (String::new(), 0);
        for word in line.split_inclusive(' ') {
            let mut word: Vec<char> = word.chars().flat_map(|c| if c == '\t' { vec![' '; 4] } else if c.is_control() { vec![] } else { vec![c] }).collect();
            if length > 0 && length + word.len() > width {
                out.push(std::mem::take(&mut now));
                length = 0;
            }
            while word.len() > width {
                out.push(word.drain(..width).collect());
            }
            length += word.len();
            now.extend(word);
        }
        out.push(now);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_of_bytes() {
        let bytes: Vec<u8> = (0x3A..0x4C).collect();
        assert_eq!(hex_lines(0x10, &bytes), [
            "00000010  3A 3B 3C 3D 3E 3F 40 41  42 43 44 45 46 47 48 49  :;<=>?@ABCDEFGHI".to_string(),
            format!("00000020  4A 4B{}  JK", " ".repeat(43)),
        ]);
    }

    #[test]
    fn texts() {
        assert_eq!(text(b"BOOT = cdrom:\\A;1\r\n\0\0").as_deref(), Some("BOOT = cdrom:\\A;1\r\n"));
        assert_eq!((text(b"ab\0cd"), text(b"\0\0"), text(&[0x80; 40])), (None, None, None));
        assert_eq!(text(&[0x83, 0x65, 0x83, 0x58, 0x83]).as_deref(), Some("テス"));
        assert_eq!(text(b"a caf\xe9 in 1995, open").as_deref(), Some("a café in 1995, open"));
        assert_eq!(wrapped("one two three\n\nabcdefghijk\tz", 8), ["one two ", "three", "", "abcdefgh", "ijk    z"]);
    }

    #[test]
    fn far_away() {
        let (root, dirs) = crate::warm::tests::dirs("inspect");
        let folder = root.join("server");
        std::fs::create_dir_all(&folder).unwrap();
        let mut disc = vec![0u8; 24 * 2048 + 200_000];
        disc[..4].copy_from_slice(b"SEGA");
        disc[16 * 2048..][..6].copy_from_slice(b"\x01CD001");
        let record = |id: &[u8], at: u32, size: u32, flags: u8| {
            let mut r = vec![0; (33 + id.len()).next_multiple_of(2)];
            (r[0], r[25], r[32]) = (r.len() as u8, flags, id.len() as u8);
            r[2..6].copy_from_slice(&at.to_le_bytes());
            r[10..14].copy_from_slice(&size.to_le_bytes());
            r[33..33 + id.len()].copy_from_slice(id);
            r
        };
        let top = record(&[0], 18, 2048, 2);
        disc[16 * 2048 + 156..][..top.len()].copy_from_slice(&top);
        let all = [top.clone(), record(b"A.TXT;1", 24, 190_000, 0)].concat();
        disc[18 * 2048..][..all.len()].copy_from_slice(&all);
        disc[24 * 2048 + 150_000] = 7;
        std::fs::write(folder.join("a.iso"), &disc).unwrap();
        std::fs::write(folder.join("a.m3u"), "#EXTM3U\na.iso\n").unwrap();
        let address = Address::of(&PathBuf::from(format!("file://{}", folder.join("a.m3u").display()))).unwrap();
        let settings = crate::settings::Settings { path: root.join("settings.json"), game: None };
        let secrets = crate::secrets::Secrets { path: root.join("secrets.json") };
        let server = remote::connect(&address, &secrets, &settings, None).map_err(|_| "no server").unwrap();
        let i = Inspector::open(&dirs, "saturn", From::There(server, address)).unwrap();
        let file = i.ask(|g| g.contents(0).unwrap().list(0, None).remove(0)).unwrap();
        assert_eq!((file.name.as_str(), file.size), ("A.TXT", 190_000));
        let mut s = Stream::new(&i, 0, 0, Some(file), 190_000);
        let mut whole = Vec::new();
        s.read_to_end(&mut whole).unwrap();
        assert!(whole == disc[24 * 2048..][..190_000]);
        assert_eq!((s.read_at(150_000, 1).unwrap(), s.read_at(189_999, 9).unwrap().len()), (vec![7], 1));
        assert!(i.ask(|g| g.contents(1).is_none()).unwrap());
        assert!(has_contents("psx", Path::new("a.cue")) && !has_contents("pce", Path::new("a.pce")) && !has_contents("gc", Path::new("a.7z")) && has_header("nes", Path::new("a.zip")) && has_header("wii", Path::new("a.wad")) && !has_header("wii", Path::new("a.zip")));
        drop((s, i));
        // Its thread may still be writing down what it has read.
        let gone = (0..100).any(|_| std::fs::remove_dir_all(&root).is_ok() || { std::thread::sleep(std::time::Duration::from_millis(20)); false });
        assert!(gone);
    }
}
