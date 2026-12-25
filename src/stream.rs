//! Playing a disc that is still on a server. Its files are `Partial`: what the core reads and is not here
//! yet is fetched while the core waits for it, and the game with it. The rest comes in the background, from
//! where was read last. That works with cores that read through libretro's file system (`vfs`).
use crate::cores::{Dirs, Progress};
use crate::partial::{Partial, BLOCK};
use crate::remote::{Address, Item, Server, Trouble};
use crate::warm::{self, Known, Limits, Warm};
use gamechecker::readers::{Place, Source};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Files of one disc, or lists of such. (What is in an archive cannot be read in part.)
const KINDS: [&str; 14] = ["chd", "cue", "iso", "gdi", "ccd", "m3u", "bin", "img", "rvz", "wia", "wbfs", "ciso", "gcz", "gcm"];
/// How long a read waits for a server that does not answer
const PATIENCE: Duration = Duration::from_secs(20);
/// At least this many blocks are fetched for a read
const LEAST: u64 = 2;
/// So many are at once in the background
const AT_ONCE: u64 = (2 << 20) / BLOCK;

type Connect = Box<dyn Fn() -> Result<Box<dyn Server>, Trouble> + Send + Sync>;

struct File {
    /// Where it will be when all of it is here
    place: PathBuf,
    path: String,
    item: Item,
    /// None: it is over.
    part: Mutex<Option<Partial>>,
}

pub struct Stream {
    files: Vec<File>,
    connect: Connect,
    /// The connection for what a core waits for
    urgent: Mutex<Option<Box<dyn Server>>>,
    waiting: AtomicUsize,
    /// The file and the block after those read last
    at: Mutex<(usize, u64)>,
    over: AtomicBool,
    lost: AtomicBool,
    /// Until something comes again
    cut_off: AtomicBool,
    /// Was it said that all of it is here?
    told: AtomicBool,
    title: String,
}

/// The one of the game that is played
static NOW: Mutex<Option<Arc<Stream>>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn gone() -> io::Error {
    io::Error::other("the disc is no longer read")
}

thread_local! {
    /// Called now and then while this thread waits for a server. True: the user does not want to wait.
    static IDLE: std::cell::RefCell<Option<Box<dyn FnMut() -> bool>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `job`, and `idle` whenever that has to wait for a server. False: `idle` has ended it; the game can not go on.
pub fn with_idle<T>(idle: impl FnMut() -> bool, job: impl FnOnce() -> T) -> (T, bool) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            IDLE.set(None);
        }
    }
    let idle: Box<dyn FnMut() -> bool + '_> = Box::new(idle);
    // Reset takes it out again before what it borrows goes.
    IDLE.set(Some(unsafe { std::mem::transmute::<Box<dyn FnMut() -> bool + '_>, Box<dyn FnMut() -> bool>>(idle) }));
    let reset = Reset;
    let result = job();
    drop(reset);
    (result, !lock(&NOW).as_ref().is_some_and(|s| s.over.load(Relaxed)))
}

/// The game that has just come completely, once
static NEWS: Mutex<Option<String>> = Mutex::new(None);

pub fn news() -> Option<String> {
    lock(&NEWS).take()
}

/// Can it be read in part?
pub fn is_kind(game: &Path) -> bool {
    KINDS.contains(&gamechecker::readers::ext_of(&game.to_string_lossy()).as_str())
}

pub fn is_active() -> bool {
    lock(&NOW).is_some()
}

/// For the pause menu: is a server away that the game needs?
pub fn is_cut_off() -> bool {
    lock(&NOW).as_ref().is_some_and(|s| s.cut_off.load(Relaxed))
}

/// Did a read fail since this was last asked?
pub fn was_lost() -> bool {
    lock(&NOW).as_ref().is_some_and(|s| s.lost.swap(false, Relaxed))
}

/// Gets the lists of tracks and what else is small, and goes on with the rest in the background. Returns where the
/// game will be. None: cancelled
pub fn open(dirs: &Dirs, limits: Limits, address: &Address, known: &Known, progress: &Progress, connect: Connect) -> Result<Option<PathBuf>, Trouble> {
    let other = |e: crate::remote::Failure| Trouble::Other(e.text);
    let mut server = connect()?;
    let warm = Warm::new(dirs, limits);
    let plan = warm::plan(dirs, &warm, address, known.arcade, server.as_mut()).map_err(other)?;
    let place = plan.places[0].clone();
    // An older version stays as it is until all of the new one is here.
    let old = warm.is_here(&address.to_path());
    let mut files = Vec::new();
    for (path, item, to) in plan.wanted {
        if progress.cancel.load(Relaxed) {
            return Ok(None);
        }
        if item.size < warm::SHEET && old {
            match warm::complete_file(dirs, address, &path, &item, progress, server.as_mut()).map_err(other)? {
                Some(part) => files.push(File { place: to, path, item, part: Mutex::new(Some(part)) }),
                None => return Ok(None),
            }
            continue;
        }
        if item.size < warm::SHEET {
            if !warm::bring_file(dirs, &warm, address, (&path, &item, &to), progress, server.as_mut()).map_err(other)? {
                return Ok(None);
            }
            continue;
        }
        // The download that this takes over from may not have ended yet.
        let since = Instant::now();
        let part = loop {
            match Partial::open(dirs, &address.at(&path), &item, address) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && since.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(50)),
                result => break result.map_err(|e| Trouble::Other(t!("cannot access the cache folder: {e}", e)))?,
            }
        };
        files.push(File { place: to, path, item, part: Mutex::new(Some(part)) });
    }
    // The first disc comes first.
    files.sort_by_key(|f| plan.places.iter().position(|p| *p == f.place));
    let stream = Arc::new(Stream {
        files, connect, urgent: Mutex::new(Some(server)), waiting: AtomicUsize::new(0), at: Mutex::default(), over: AtomicBool::new(false), lost: AtomicBool::new(false), cut_off: AtomicBool::new(false), told: AtomicBool::new(false),
        title: place.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
    });
    *lock(&NOW) = Some(stream.clone());
    std::thread::spawn(move || stream.fetch_all());
    Ok(Some(place))
}

/// If all of it has come already, it is played like any other.
pub fn settle(dirs: &Dirs, limits: Limits) {
    let complete = lock(&NOW).as_ref().is_some_and(|s| s.is_complete());
    if complete {
        close(dirs, limits);
    }
}

/// The game is over. What is complete is a copy like any other from now on; the rest stays as it is.
pub fn close(dirs: &Dirs, limits: Limits) {
    let Some(stream) = lock(&NOW).take() else { return };
    stream.over.store(true, Relaxed);
    stream.tell();
    let warm = Warm::new(dirs, limits);
    let parts: Vec<_> = stream.files.iter().filter_map(|f| Some((f, lock(&f.part).take()?))).collect();
    // Tracks are of no use without the others.
    let complete = parts.iter().all(|(_, p)| p.is_complete());
    for (file, part) in parts {
        if complete {
            let from = part.take();
            if let Err(e) = warm.adopt(&from, &file.place, &file.item, true) {
                eprintln!("rfe: {}: {e}", file.place.display());
                let _ = std::fs::remove_file(from);
            }
        }
    }
}

/// `path` without anything that leads nowhere, and without the scheme that some cores need, see `vfs`
pub fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let path = text.strip_prefix(crate::vfs::SCHEME).map_or(path, Path::new);
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => drop(out.pop()),
            std::path::Component::CurDir => {}
            p => out.push(p),
        }
    }
    out
}

/// A file that is streamed. Clones are read on their own.
#[derive(Clone)]
pub struct Reader {
    stream: Arc<Stream>,
    file: usize,
    pub at: u64,
}

pub fn find(path: &Path) -> Option<Reader> {
    let stream = lock(&NOW).clone()?;
    let path = plain(path);
    let file = stream.files.iter().position(|f| f.place == path)?;
    Some(Reader { stream, file, at: 0 })
}

/// Where gamechecker reads this file
pub fn place(path: &Path) -> Place {
    match find(path) {
        Some(reader) => {
            let size = reader.size();
            Place::Far(Arc::new(reader), size)
        }
        None => Place::File(path.into()),
    }
}

impl Reader {
    pub fn size(&self) -> u64 {
        self.stream.files[self.file].item.size
    }

    pub fn read_from(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        self.stream.read(self.file, at, out)
    }
}

impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.read_from(self.at, out)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (base, by) = match to {
            SeekFrom::Start(at) => (at, 0),
            SeekFrom::Current(by) => (self.at, by),
            SeekFrom::End(by) => (self.size(), by),
        };
        self.at = base.checked_add_signed(by).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

impl Source for Reader {
    fn read_at(&self, off: u64, n: usize) -> Vec<u8> {
        let mut out = vec![0; (n as u64).min(self.size().saturating_sub(off)) as usize];
        let got = self.read_from(off, &mut out).unwrap_or(0);
        out.truncate(got);
        out
    }

    fn chunks(&self, off: u64, n: u64, f: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        let end = off.saturating_add(n).min(self.size());
        let (mut at, mut buffer) = (off, vec![0; 1 << 20]);
        while at < end {
            let most = buffer.len().min((end - at) as usize);
            let got = self.read_from(at, &mut buffer[..most])?;
            f(&buffer[..got]);
            at += got as u64;
        }
        Ok(())
    }
}

impl Stream {
    fn read(&self, file: usize, at: u64, out: &mut [u8]) -> io::Result<usize> {
        let f = &self.files[file];
        let end = at.saturating_add(out.len() as u64).min(f.item.size);
        if at >= end {
            return Ok(0);
        }
        let out = &mut out[..(end - at) as usize];
        let (first, last) = (at / BLOCK, end.div_ceil(BLOCK));
        let mut failing: Option<Instant> = None;
        loop {
            let missing = {
                let part = lock(&f.part);
                let part = part.as_ref().ok_or_else(gone)?;
                match part.missing_in(first, last) {
                    None => {
                        part.read_into(at, out)?;
                        break;
                    }
                    Some(missing) => missing,
                }
            };
            if self.over.load(Relaxed) {
                return Err(gone());
            }
            self.waiting.fetch_add(1, Relaxed);
            let result = match IDLE.take() {
                Some(mut idle) => {
                    let result = std::thread::scope(|s| {
                        let fetching = s.spawn(|| self.fetch_now(file, missing.0, missing.1));
                        while !fetching.is_finished() {
                            if idle() {
                                self.over.store(true, Relaxed);
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        fetching.join().unwrap_or_else(|_| Err("failed".into()))
                    });
                    IDLE.set(Some(idle));
                    result
                }
                None => self.fetch_now(file, missing.0, missing.1),
            };
            self.waiting.fetch_sub(1, Relaxed);
            match result {
                Ok(()) => {
                    failing = None;
                    self.cut_off.store(false, Relaxed);
                }
                Err(e) => {
                    if failing.get_or_insert_with(Instant::now).elapsed() > PATIENCE {
                        eprintln!("rfe: {}: {e}", f.path);
                        self.lost.store(true, Relaxed);
                        self.cut_off.store(true, Relaxed);
                        return Err(io::Error::other(e));
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
        }
        *lock(&self.at) = (file, last);
        Ok(out.len())
    }

    fn fetch_now(&self, file: usize, first: u64, count: u64) -> Result<(), String> {
        let mut server = lock(&self.urgent);
        // It may have come while the connection was in use.
        let there = |b: u64| lock(&self.files[file].part).as_ref().is_none_or(|p| p.has(b));
        if there(first) {
            return Ok(());
        }
        if server.is_none() {
            *server = Some((self.connect)().map_err(|e| format!("{e:?}"))?);
        }
        let Some(connection) = server.as_mut() else { return Ok(()) };
        connection.hurry();
        let result = self.fetch(connection.as_mut(), file, first, count.max(LEAST), &|| true);
        if result.is_err() {
            *server = None;
        }
        result?;
        if there(first) { Ok(()) } else { Err("incomplete answer".into()) }
    }

    /// Gets these blocks, whatever is there already.
    fn fetch(&self, server: &mut dyn Server, file: usize, first: u64, count: u64, go_on: &dyn Fn() -> bool) -> Result<(), String> {
        let f = &self.files[file];
        let (mut at, end) = (first * BLOCK, ((first + count) * BLOCK).min(f.item.size));
        let mut written = Ok(());
        let result = server.read(&f.path, at, end - at, &mut |b| {
            let b = &b[..b.len().min((end - at) as usize)];
            written = lock(&f.part).as_mut().map_or_else(|| Err(gone()), |p| p.put(at, b));
            at += b.len() as u64;
            written.is_ok() && !self.over.load(Relaxed) && go_on()
        });
        written.map_err(|e| e.to_string())?;
        result.map_err(|e| e.text)
    }

    /// The next blocks for the background
    fn next(&self) -> Option<(usize, u64, u64)> {
        let (file, at) = *lock(&self.at);
        let missing = |file: usize, from: u64| lock(&self.files.get(file)?.part).as_ref()?.missing_in(from, u64::MAX).map(|(b, n)| (file, b, n.min(AT_ONCE)));
        missing(file, at).or_else(|| missing(file, 0)).or_else(|| (0..self.files.len()).find_map(|f| missing(f, 0)))
    }

    fn is_complete(&self) -> bool {
        self.files.iter().all(|f| lock(&f.part).as_ref().is_some_and(Partial::is_complete))
    }

    /// Only once
    fn tell(&self) {
        if self.is_complete() && !self.told.swap(true, Relaxed) {
            *lock(&NEWS) = Some(self.title.clone());
        }
    }

    fn fetch_all(&self) {
        let mut server: Option<Box<dyn Server>> = None;
        while let Some((file, first, count)) = self.next().filter(|_| !self.over.load(Relaxed)) {
            let result = match &mut server {
                Some(s) => self.fetch(s.as_mut(), file, first, count, &|| {
                    // What a core waits for goes first.
                    while self.waiting.load(Relaxed) > 0 && !self.over.load(Relaxed) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    true
                }),
                None => (self.connect)().map(|s| server = Some(s)).map_err(|e| format!("{e:?}")),
            };
            if result.is_err() {
                server = None;
                // Some servers allow only one connection. Then there is just what is waited for.
                for _ in 0..50 {
                    if self.over.load(Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            // Not while others wait for the lock, as the disk may be slow
            let map = lock(&self.files[file].part).as_mut().and_then(|p| p.map_to_save(false));
            map.into_iter().for_each(|m| m.store());
        }
        for f in &self.files {
            let map = lock(&f.part).as_mut().and_then(|p| p.map_to_save(true));
            map.into_iter().for_each(|m| m.store());
        }
        self.tell();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::remote::tests::Fake;

    /// `NOW` is one for all.
    pub static ONE: Mutex<()> = Mutex::new(());

    #[test]
    fn parts_and_the_rest() {
        let _one = lock(&ONE);
        let (root, dirs) = crate::warm::tests::dirs("stream");
        let data: Vec<u8> = (0..BLOCK * 60 + 77).map(|n| (n * 11 / 7) as u8).collect();
        let mut fake = Fake::default();
        fake.files.insert("/g/A.cue".into(), b"FILE \"A.bin\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n".to_vec());
        fake.files.insert("/g/A.bin".into(), data.clone());
        let address = Address::of(Path::new("ftp://far/g/A.cue")).unwrap();
        let start = |fake: &Fake| {
            let fake = fake.clone();
            open(&dirs, 1_000_000_000.into(), &address, &Known::default(), &Progress::default(), Box::new(move || Ok(Box::new(fake.clone())))).unwrap().unwrap()
        };
        let cue = start(&fake);
        assert!(is_active() && cue.is_file());
        let bin = cue.with_file_name("A.bin");
        assert!(!bin.exists() && find(&cue).is_none());
        // Also under the other names that cores make of it
        let odd = PathBuf::from(format!("{}{}/./x/../A.bin", crate::vfs::SCHEME, cue.parent().unwrap().display()));
        let mut far = find(&odd).unwrap();
        let mut some = vec![0; 100_000];
        far.seek(SeekFrom::Start(BLOCK * 40 + 5)).unwrap();
        far.read_exact(&mut some).unwrap();
        assert!(some == data[(BLOCK * 40 + 5) as usize..][..100_000]);
        assert_eq!((far.seek(SeekFrom::End(-7)).unwrap(), far.read(&mut some).unwrap(), far.read(&mut some).unwrap()), (data.len() as u64 - 7, 7, 0));
        assert!(place(&bin).source().read_at(3, 9) == data[3..12]);
        while lock(&NEWS).is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        settle(&dirs, 1_000_000_000.into());
        assert_eq!((news().as_deref(), news()), (Some("A"), None));
        assert!(!is_active() && std::fs::read(&bin).unwrap() == data && far.read_from(0, &mut some).is_err());
        assert!(Warm::new(&dirs, 1_000_000_000).is_here(&address.to_path()));
        // A newer version, of which only the sheet comes: the older one stays as it was.
        let sheet = std::fs::read(&cue).unwrap();
        fake.files.insert("/g/A.cue".into(), [&sheet[..], b"REM\n"].concat());
        fake.files.insert("/g/A.bin".into(), vec![9; data.len() + 1]);
        let (once, server) = (AtomicBool::new(false), fake.clone());
        let connect: Connect = Box::new(move || if once.swap(true, Relaxed) { Err(Trouble::Other("gone".into())) } else { Ok(Box::new(server.clone())) });
        open(&dirs, 1_000_000_000.into(), &address, &Known::default(), &Progress::default(), connect).unwrap().unwrap();
        let mut new = Vec::new();
        find(&cue).unwrap().read_to_end(&mut new).unwrap();
        assert!(new.ends_with(b"REM\n") && find(&bin).unwrap().size() == data.len() as u64 + 1);
        close(&dirs, 1_000_000_000.into());
        assert!(std::fs::read(&cue).unwrap() == sheet && std::fs::read(&bin).unwrap() == data && news().is_none());
        // Who reads can do something else meanwhile, and end it.
        struct Slow(Fake);
        impl Server for Slow {
            fn list(&mut self, folder: &str) -> Result<Vec<Item>, crate::remote::Failure> {
                self.0.list(folder)
            }
            fn read(&mut self, path: &str, from: u64, len: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), crate::remote::Failure> {
                // Each part takes long, unless nobody wants it any more.
                self.0.read(path, from, len, &mut |b| b.chunks(4096).all(|b| {
                    std::thread::sleep(Duration::from_millis(20));
                    sink(b)
                }))
            }
        }
        let slow = fake.clone();
        open(&dirs, 1_000_000_000.into(), &address, &Known::default(), &Progress::default(), Box::new(move || Ok(Box::new(Slow(slow.clone()))))).unwrap().unwrap();
        let (mut calls, mut byte) = (0, [0; 1]);
        let (read, go_on) = with_idle(|| { calls += 1; false }, || find(&bin).unwrap().read_from(BLOCK * 30, &mut byte));
        assert!(read.unwrap() == 1 && byte == [9] && go_on && calls > 5, "{calls}");
        let (read, go_on) = with_idle(|| true, || find(&bin).unwrap().read_from(BLOCK * 50, &mut byte));
        assert!(read.is_err() && !go_on && IDLE.take().is_none());
        close(&dirs, 1_000_000_000.into());
        std::fs::remove_dir_all(root).unwrap();
    }
}
