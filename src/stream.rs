//! Playing a disc, or a large cartridge, that is still on a server. Its files are `Partial`: what the core reads and is not here
//! yet is fetched while the core waits for it, and the game with it. The rest comes in the background. That
//! works with cores that read through libretro's file system (`vfs`).
//!
//! What costs time is each wait for a server that is far away, and whatever is fetched before what is needed.
//! So a few connections are used, of which one is kept free for what a core waits for; and what is fetched
//! goes by the files on the disc (`chart`), as games read most of them whole:
//! 1. what a core waits for, with the rest of that file, or of a large one as much as is read ahead
//! 2. what will be read next of a large file that is read in a row
//! 3. the files in the same folder
//! 4. all others, those first that are one of a kind: of fifty courses only one is needed at a time
//! 5. films, music, and what is no file at all
use crate::cores::{Dirs, Progress};
use crate::partial::{Partial, BLOCK};
use crate::chart::{self, Chart, Extent};
use crate::remote::{Address, Item, Server, Trouble};
use crate::warm::{self, Known, Limits, Warm};
use gamechecker::readers::{Place, Source};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Files of one disc, or lists of such. (What is in an archive cannot be read in part.)
const KINDS: [&str; 17] = ["chd", "cue", "iso", "gdi", "ccd", "m3u", "bin", "img", "rvz", "wia", "wbfs", "ciso", "gcz", "gcm", "3ds", "cci", "cxi"];
/// How long a read waits for a server that does not answer
const PATIENCE: Duration = Duration::from_secs(20);
/// Connections, if the server allows so many. The others are only for one that takes so long (in seconds) to answer.
const WORKERS: usize = 6;
const USUAL: usize = 4;
const SLOW: f64 = 0.4;
/// Until it is known what is on the disc, only this much of its start is fetched unasked. (Blocks, like all below)
const START: u64 = (4 << 20) / BLOCK;
/// A file up to this size is fetched whole when some of it is read.
const WHOLE: u64 = (8 << 20) / BLOCK;
/// How far a larger one is read ahead, at first at least and at most, and in the end
const WINDOW: (u64, u64, u64) = ((256 << 10) / BLOCK, (1 << 20) / BLOCK, (16 << 20) / BLOCK);
/// So much at least is fetched at once in the background.
const AT_ONCE: u64 = (8 << 20) / BLOCK;
/// Folders with more in them than this are not fetched because of one file.
const FOLDER: u64 = (16 << 20) / BLOCK;

type Connect = Box<dyn Fn() -> Result<Box<dyn Server>, Trouble> + Send + Sync>;

/// How much something is needed: the core waits for it, it will soon, or perhaps
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Need {
    Now,
    Soon,
    Perhaps,
}

/// What a connection is at
struct Run {
    file: usize,
    next: u64,
    end: u64,
    need: Need,
    /// What comes from here on is only taken along.
    sure: u64,
    /// Does a core wait for a block of this right now?
    urgent: bool,
    since: Instant,
    /// When the first of it came, and how much has since
    came: Option<(Instant, u64)>,
}

#[derive(Default)]
struct Work {
    wants: Vec<(Extent, Need)>,
    runs: [Option<Run>; WORKERS],
    /// Connections there are, and those with nothing to do
    alive: usize,
    idle: usize,
    /// How many reads of a core wait
    waiting: usize,
    /// Since when nothing has come but this
    trouble: Option<(Instant, String)>,
    /// From asking to the first byte, in seconds; and bytes in a second
    delay: Option<f64>,
    rate: Option<f64>,
    /// What all connections together got since the first of these times; the other is when something came last
    flow: Option<(Instant, Instant, u64)>,
    /// None: it is not known yet. An empty one: nothing could be found out.
    chart: Option<Chart>,
    /// The other files of the folders last read from
    near: VecDeque<(usize, Vec<Extent>)>,
    /// The file, and the block after those read last
    at: (usize, u64),
    /// For each file, where it was read last, and how far it is read ahead now
    ahead: Vec<(u64, u64)>,
    /// The file on the disc that was read last
    piece: Option<(usize, usize)>,
}

impl Work {
    fn slower(&self) -> (f64, f64) {
        (self.delay.unwrap_or(0.3), self.rate.unwrap_or(1e6))
    }

    /// The server's rate is what all get together. If it seems less it is mostly that less was asked for.
    fn flows(&mut self, n: u64) {
        let now = Instant::now();
        let (since, last, all) = self.flow.unwrap_or((now, now, 0));
        if now - last > Duration::from_millis(300) {
            self.flow = Some((now, now, 0));
            return;
        }
        self.flow = Some((since, now, all + n));
        let time = (now - since).as_secs_f64();
        if time > 0.5 {
            let rate = (all + n) as f64 / time;
            self.rate = Some(self.rate.map_or(rate, |r| rate.max(r * 0.95)));
            self.flow = Some((now, now, 0));
        }
    }

    /// How many bytes could come while one waits for the answer to a request
    fn wait(&self) -> u64 {
        let (delay, rate) = self.slower();
        ((delay * rate) as u64).clamp(64 << 10, 32 << 20)
    }

    /// Will this run have got to the block before a new one could?
    fn is_soon(&self, run: &Run, block: u64) -> bool {
        let (delay, rate) = self.slower();
        let left = (block - run.next) as f64 * BLOCK as f64;
        let eta = match run.came {
            None => (delay - run.since.elapsed().as_secs_f64()).max(0.0) + left / rate,
            Some((since, n)) => left / if n > 4 * BLOCK { n as f64 / since.elapsed().as_secs_f64().max(0.001) } else { rate },
        };
        eta < delay * 1.2 + 0.1
    }

    fn run_with(&mut self, file: usize, block: u64) -> Option<usize> {
        self.runs.iter().position(|r| r.as_ref().is_some_and(|r| r.file == file && (r.next..r.end).contains(&block)))
    }
}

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
    connect: Arc<Connect>,
    /// Locked before a file's `part` is, if both are
    work: Mutex<Work>,
    /// Something has come, or is to be done
    news: Condvar,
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
pub fn open(dirs: &Dirs, limits: Limits, system: &str, address: &Address, known: &Known, progress: &Progress, connect: Connect) -> Result<Option<PathBuf>, Trouble> {
    let other = |e: crate::remote::Failure| Trouble::Other(e.text);
    let mut server = connect()?;
    // The others do the same while this one is told what there is. By then the first is known to be let in.
    let connect = Arc::new(connect);
    let others: Vec<_> = (1..USUAL).map(|_| {
        let connect = connect.clone();
        std::thread::spawn(move || connect().ok())
    }).collect();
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
    let work = Work { ahead: vec![(0, WINDOW.0); files.len()], near: [(usize::MAX, vec![(0, 0, START)])].into(), ..Default::default() };
    let stream = Arc::new(Stream {
        files, connect, work: work.into(), news: Condvar::new(), over: AtomicBool::new(false), lost: AtomicBool::new(false), cut_off: AtomicBool::new(false), told: AtomicBool::new(false),
        title: place.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
    });
    *lock(&NOW) = Some(stream.clone());
    let begin = |me: usize, first: Box<dyn FnOnce() -> Option<Box<dyn Server>> + Send>| {
        let stream = stream.clone();
        std::thread::spawn(move || stream.work(me, first()));
    };
    begin(0, Box::new(|| Some(server)));
    others.into_iter().enumerate().for_each(|(i, o)| begin(i + 1, Box::new(|| o.join().ok().flatten())));
    for me in USUAL..WORKERS {
        let stream = stream.clone();
        std::thread::spawn(move || {
            let mut work = stream.lock();
            while work.delay.is_none_or(|d| d < SLOW) {
                if stream.over.load(Relaxed) || stream.is_complete() {
                    return;
                }
                work = stream.news.wait_timeout(work, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
            }
            drop(work);
            stream.work(me, None);
        });
    }
    let (system, disc, folder) = (system.to_string(), place.clone(), dirs.cache.join(warm::unique("chart")));
    std::thread::spawn(move || {
        // Whatever goes wrong with an odd image: the rest is only fetched when this is set.
        let draw = || {
            let disc = stand_in(&stream.files, &disc, &folder).ok()?;
            let find = |path: &Path| Some(Reader { stream: stream.clone(), file: stream.files.iter().position(|f| folder.join(f.place.file_name().unwrap_or_default()) == path)?, at: 0, calm: true });
            chart::draw(&system, &disc, &|| stream.lock().wait(), &find)
        };
        let chart = std::panic::catch_unwind(std::panic::AssertUnwindSafe(draw)).ok().flatten();
        let _ = std::fs::remove_dir_all(&folder);
        stream.lock().chart = Some(chart.unwrap_or_default());
        stream.news.notify_all();
    });
    Ok(Some(place))
}

/// gamechecker wants files of the right names and sizes. These have nothing in them, except for the sheets, which are
/// here already. Returns the disc's.
fn stand_in(files: &[File], disc: &Path, folder: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let to = |path: &Path| folder.join(path.file_name().unwrap_or_default());
    files.iter().try_for_each(|f| std::fs::File::create(to(&f.place))?.set_len(f.item.size))?;
    for entry in disc.parent().into_iter().filter_map(|p| p.read_dir().ok()).flatten().flatten() {
        let path = entry.path();
        if files.iter().all(|f| f.place != path) && entry.metadata().is_ok_and(|m| m.is_file() && m.len() < warm::SHEET) {
            std::fs::copy(&path, to(&path))?;
        }
    }
    Ok(to(disc))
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
    stream.news.notify_all();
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
    /// Not for the core: what that needs goes first.
    calm: bool,
}

pub fn find(path: &Path) -> Option<Reader> {
    Reader::on(&lock(&NOW).clone()?, path, false)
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
    fn on(stream: &Arc<Stream>, path: &Path, calm: bool) -> Option<Reader> {
        let path = plain(path);
        let file = stream.files.iter().position(|f| f.place == path)?;
        Some(Reader { stream: stream.clone(), file, at: 0, calm })
    }

    /// Which of the disc's files this is
    pub fn file(&self) -> usize {
        self.file
    }

    /// Is all of this here already?
    pub fn is_here(&self, at: u64, n: u64) -> bool {
        lock(&self.stream.files[self.file].part).as_ref().is_some_and(|p| p.missing_in(at / BLOCK, (at + n).div_ceil(BLOCK)).is_none())
    }

    pub fn size(&self) -> u64 {
        self.stream.files[self.file].item.size
    }

    pub fn read_from(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        self.stream.read(self.file, at, out, if self.calm { Need::Soon } else { Need::Now })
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
    fn lock(&self) -> MutexGuard<'_, Work> {
        lock(&self.work)
    }

    fn has(&self, file: usize, block: u64) -> bool {
        lock(&self.files[file].part).as_ref().is_none_or(|p| p.has(block))
    }

    /// The first missing blocks in a row
    fn missing(&self, (file, first, end): Extent) -> Option<(u64, u64)> {
        lock(&self.files.get(file)?.part).as_ref()?.missing_in(first, end).map(|(b, n)| (b, b + n))
    }

    /// The first blocks in a row that are missing and that nothing is about to bring
    fn open_in(&self, work: &Work, (file, mut first, end): Extent) -> Option<Extent> {
        loop {
            let (b, e) = self.missing((file, first, end))?;
            let runs = || work.runs.iter().flatten().filter(|r| r.file == file);
            match runs().find(|r| (r.next..r.end).contains(&b)) {
                Some(run) => first = run.end,
                None => return Some((file, b, runs().map(|r| r.next).filter(|n| *n > b).min().map_or(e, |n| n.min(e)))),
            }
        }
    }

    fn read(&self, file: usize, at: u64, out: &mut [u8], need: Need) -> io::Result<usize> {
        let f = &self.files[file];
        let end = at.saturating_add(out.len() as u64).min(f.item.size);
        if at >= end {
            return Ok(0);
        }
        let out = &mut out[..(end - at) as usize];
        let (first, last) = (at / BLOCK, end.div_ceil(BLOCK));
        loop {
            let missing = {
                let part = lock(&f.part);
                let part = part.as_ref().ok_or_else(gone)?;
                match part.missing_in(first, last) {
                    None => {
                        part.read_into(at, out)?;
                        break;
                    }
                    Some(missing) => missing.0,
                }
            };
            self.wait_for(file, missing, last, need)?;
        }
        if need == Need::Now {
            self.was_read(file, first, last);
        }
        Ok(out.len())
    }

    /// Until this block is here
    fn wait_for(&self, file: usize, block: u64, last: u64, need: Need) -> io::Result<()> {
        let mut idle = IDLE.take();
        let mut work = self.lock();
        let counts = (need == Need::Now) as usize;
        work.waiting += counts;
        let result = loop {
            if self.over.load(Relaxed) {
                break Err(gone());
            }
            if self.has(file, block) {
                break Ok(());
            }
            if let Some((since, e)) = work.trouble.as_ref().filter(|t| t.0.elapsed() > PATIENCE) {
                eprintln!("rfe: {}: {e} ({} s)", self.files[file].path, since.elapsed().as_secs());
                self.lost.store(need == Need::Now, Relaxed);
                self.cut_off.store(true, Relaxed);
                break Err(io::Error::other(e.clone()));
            }
            // Again each time: what was to bring it may have failed.
            self.want(&mut work, file, block, last, need);
            let time = Duration::from_millis(if idle.is_some() { 5 } else { 100 });
            work = self.news.wait_timeout(work, time).unwrap_or_else(|e| e.into_inner()).0;
            if let Some(idle) = &mut idle {
                drop(work);
                if idle() {
                    self.over.store(true, Relaxed);
                }
                work = self.lock();
            }
        };
        work.waiting -= counts;
        if work.waiting == 0 {
            work.runs.iter_mut().flatten().for_each(|r| r.urgent = false);
        }
        drop(work);
        self.news.notify_all();
        if idle.is_some() {
            IDLE.set(idle);
        }
        result
    }

    /// Has this block fetched, and with it what is likely to be read after it.
    fn want(&self, work: &mut Work, file: usize, block: u64, last: u64, need: Need) {
        if let Some(run) = work.run_with(file, block) {
            let soon = work.runs[run].as_ref().is_some_and(|r| work.is_soon(r, block));
            if let Some(run) = work.runs[run].as_mut().filter(|_| soon) {
                run.urgent |= need == Need::Now;
                return;
            }
        }
        if let Some(there) = work.wants.iter_mut().find(|w| w.0.0 == file && (w.0.1..w.0.2).contains(&block)) {
            if need < there.1 {
                *there = ((file, block, there.0.2), need);
                self.news.notify_all();
            }
            return;
        }
        let end = match work.chart.as_ref().and_then(|c| c.piece(file, block)) {
            Some(p) if !p.1.streamed && p.1.end - p.1.first <= WHOLE => p.1.end,
            None if work.chart.is_none() && block < START => START,
            // How much could have come while it is asked for costs little.
            piece => {
                let window = (work.wait() / 2 / BLOCK).clamp(WINDOW.0, WINDOW.1);
                (block + window).min(piece.map_or(u64::MAX, |p| p.1.end))
            }
        };
        work.wants.push(((file, block, end.max(last)), need));
        self.news.notify_all();
    }

    /// The core has read these: what will it read next?
    fn was_read(&self, file: usize, first: u64, last: u64) {
        let mut guard = self.lock();
        let work = &mut *guard;
        work.at = (file, last);
        let piece = work.chart.as_ref().and_then(|c| c.piece(file, first)).map(|(i, p)| (i, p.clone()));
        if let Some((i, p)) = &piece {
            if work.piece != Some((file, *i)) {
                work.piece = Some((file, *i));
                if work.near.front().is_none_or(|n| n.0 != p.folder) {
                    work.near.retain(|n| n.0 != p.folder);
                    let folder = work.chart.as_ref().map(|c| c.folder(file, *i, FOLDER)).unwrap_or_default();
                    work.near.push_front((p.folder, folder));
                    work.near.truncate(4);
                }
                if !p.streamed && p.end - p.first <= WHOLE {
                    if let Some(rest) = self.open_in(work, (file, first, p.end)).filter(|r| !work.wants.iter().any(|w| w.0.0 == file && w.0.1 <= r.1 && r.1 < w.0.2)) {
                        work.wants.push((rest, Need::Soon));
                        self.news.notify_all();
                    }
                }
            }
            if !p.streamed && p.end - p.first <= WHOLE {
                return;
            }
        }
        // A large one, or it is not known what this is: the more it is read in a row, the further ahead it is fetched.
        let (before, window) = work.ahead[file];
        let in_a_row = first <= before + 4 && last + 4 >= before;
        let window = if in_a_row { window } else { WINDOW.0 };
        work.ahead[file] = (last, window);
        if !in_a_row || last == before {
            return;
        }
        let next = (window * 2).max(work.wait() / BLOCK * 2).min(WINDOW.2);
        let end = (last + next).min(piece.as_ref().map_or(u64::MAX, |p| p.1.end));
        // What is read while one waits for more has to be there already.
        let end = match (&piece, &work.chart) {
            (None, Some(chart)) => end.min(chart.next(file, last)),
            (None, None) => end.min(START.max(last)),
            _ => end,
        };
        let there = self.missing((file, last, end)).map(|m| m.0);
        let Some((_, from, to)) = there.and_then(|_| self.open_in(work, (file, last, end))) else {
            if there.is_none() {
                work.ahead[file].1 = next;
            }
            return;
        };
        if from - last > window / 2 || work.wants.iter().any(|w| w.0.0 == file && (w.0.1..w.0.2).contains(&from)) {
            return;
        }
        work.ahead[file].1 = next;
        // Rather than to ask again, what is under way goes on for longer.
        match work.runs.iter_mut().flatten().find(|r| r.file == file && r.end == from && r.next < from) {
            Some(run) => {
                if run.need == Need::Perhaps {
                    run.need = Need::Soon;
                }
                (run.end, run.sure) = (to, to);
            }
            None => work.wants.push(((file, from, to), Need::Soon)),
        }
        self.news.notify_all();
    }

    /// With what is worth it behind this, as far as that costs no more than another request would
    fn stretch(&self, work: &Work, (file, first, end): Extent) -> Extent {
        let Some(good) = work.chart.as_ref().and_then(|c| c.good_from(file, end)) else { return (file, first, end) };
        let good = good.min(end + work.wait() / BLOCK);
        match self.open_in(work, (file, end, good)) {
            Some((_, from, to)) if from == end => (file, first, to),
            _ => (file, first, end),
        }
    }

    /// What a connection is to do next, and where what is only taken along begins
    fn pick(&self, work: &mut Work) -> Option<(Extent, Need, u64)> {
        // One is always left for what a core waits for.
        let last = work.idle < 2 && work.alive > 1;
        while let Some(i) = (0..work.wants.len()).min_by_key(|i| work.wants[*i].1 as u8) {
            if last && work.wants[i].1 != Need::Now {
                return None;
            }
            let (all, need) = work.wants.swap_remove(i);
            let Some((first, end)) = self.missing(all) else { continue };
            let Some(run) = work.run_with(all.0, first) else {
                let end = self.open_in(work, (all.0, first, end)).map_or(end, |o| o.2);
                // The rest of it, if some of that is there already or on its way
                if end < all.2 {
                    work.wants.push(((all.0, end, all.2), Need::Soon));
                }
                return Some((self.stretch(work, (all.0, first, end)), need, end));
            };
            let slow = work.runs[run].as_ref().is_some_and(|r| need == Need::Now && !work.is_soon(r, first));
            let Some(r) = work.runs[run].as_mut() else { continue };
            if slow {
                // This is faster than what would get there at some time, which ends here then.
                let end = std::mem::replace(&mut r.end, first);
                let end = end.min(all.2).max(first + 1);
                if end < all.2 {
                    work.wants.push(((all.0, end, all.2), Need::Soon));
                }
                return Some(((all.0, first, end), need, end));
            }
            // It comes. What is after that is seen to when it is read.
            if r.need > need {
                r.need = need;
                r.sure = r.end.min(all.2);
            }
        }
        if last {
            return None;
        }
        let most = AT_ONCE.max(work.wait() * 2 / BLOCK);
        let short = |(file, first, end): Extent| ((file, first, end.min(first + most)), Need::Perhaps, end);
        if let Some(found) = work.near.iter().flat_map(|n| &n.1).find_map(|e| self.open_in(work, *e)) {
            return Some(short(self.stretch(work, found)));
        }
        let chart = work.chart.as_ref();
        if let Some(found) = chart.iter().flat_map(|c| &c.order).find_map(|e| self.open_in(work, *e)) {
            return Some(short(found));
        }
        // Nothing for its own sake, as long as it could become known what is.
        chart?;
        let (file, at) = work.at;
        [(file, at, u64::MAX)].into_iter().chain((0..self.files.len()).map(|f| ((file + f) % self.files.len(), 0, u64::MAX))).find_map(|e| self.open_in(work, e)).map(short)
    }

    /// Gets what `work.runs[me]` says. That may become more meanwhile.
    fn fetch(&self, server: &mut dyn Server, me: usize, (file, mut first, mut end): Extent) -> Result<(), String> {
        while self.fetch_part(server, me, (file, first, end))? {
            let work = self.lock();
            let Some(run) = &work.runs[me] else { break };
            (first, end) = (run.next, run.end);
        }
        Ok(())
    }

    /// Is there more to get?
    fn fetch_part(&self, server: &mut dyn Server, me: usize, (file, first, end): Extent) -> Result<bool, String> {
        let f = &self.files[file];
        let (mut at, mut stopped) = (first * BLOCK, false);
        let mut written = Ok(());
        let to = if server.may_stop() { f.item.size } else { (end * BLOCK).min(f.item.size) };
        let most = to - at;
        let result = server.read(&f.path, at, most, &mut |b| {
            let b = &b[..b.len().min((to - at) as usize)];
            written = lock(&f.part).as_mut().map_or_else(|| Err(gone()), |p| p.put(at, b));
            at += b.len() as u64;
            stopped = written.is_err() || !self.go_on(me, at, b.len() as u64);
            !stopped
        });
        written.map_err(|e| e.to_string())?;
        result.map_err(|e| e.text)?;
        if stopped || at >= (end * BLOCK).min(f.item.size) { Ok(!stopped) } else { Err("incomplete answer".into()) }
    }

    /// Some of a run has come. Is there more to get?
    fn go_on(&self, me: usize, at: u64, n: u64) -> bool {
        let mut guard = self.lock();
        let work = &mut *guard;
        work.trouble = None;
        self.cut_off.store(false, Relaxed);
        let Some(run) = &mut work.runs[me] else { return false };
        let since = run.since;
        let came = run.came.get_or_insert_with(|| {
            let delay = since.elapsed().as_secs_f64();
            work.delay = Some(work.delay.map_or(delay, |d| d * 0.7 + delay * 0.3));
            (Instant::now(), 0)
        });
        came.1 += n;
        if at / BLOCK >= run.sure {
            (run.need, run.urgent) = (Need::Perhaps, false);
        }
        let file = run.file;
        work.flows(n);
        let Some(run) = &mut work.runs[me] else { return false };
        let next = if at >= self.files[file].item.size { u64::MAX } else { at / BLOCK };
        if next != run.next {
            run.next = next;
            self.news.notify_all();
        }
        loop {
            let Some(run) = &work_of(&mut guard).runs[me] else { return false };
            let (need, urgent) = (run.need, run.urgent || run.need == Need::Now);
            if self.over.load(Relaxed) || run.next >= run.end {
                return false;
            }
            // A few that are there already come faster than an answer to another request.
            if self.missing((file, run.next, run.next + 4)).is_none() {
                let rest = (file, run.next, run.end);
                if need != Need::Perhaps {
                    guard.wants.push((rest, Need::Soon));
                }
                return false;
            }
            // Someone has to do what is waited for.
            let free = guard.alive.saturating_sub(guard.runs.iter().flatten().count());
            if !urgent && guard.wants.iter().filter(|w| w.1 == Need::Now).count() > free {
                return false;
            }
            if urgent || guard.waiting == 0 {
                return true;
            }
            guard = self.news.wait_timeout(guard, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
            // What has piled up meanwhile comes at once, which says nothing about the server.
            guard.flow = None;
        }
    }

    /// What each connection does
    fn work(&self, me: usize, mut server: Option<Box<dyn Server>>) {
        let mut pause = Duration::from_millis(300);
        let mut there = false;
        while !self.over.load(Relaxed) {
            let Some(connection) = server.as_mut() else {
                match (self.connect)() {
                    Ok(s) => server = Some(s),
                    Err(e) => {
                        let mut work = self.lock();
                        work.trouble.get_or_insert_with(|| (Instant::now(), format!("{e:?}")));
                        // Some servers allow only one connection: then it is done with those there are.
                        pause = if work.alive == 0 { Duration::from_millis(300) } else { (pause * 2).clamp(Duration::from_secs(5), Duration::from_secs(60)) };
                        let until = Instant::now() + pause;
                        while Instant::now() < until && !self.over.load(Relaxed) && (work.alive > 0 || pause < Duration::from_secs(1)) {
                            work = self.news.wait_timeout(work, Duration::from_millis(300)).unwrap_or_else(|e| e.into_inner()).0;
                        }
                    }
                }
                continue;
            };
            if !there {
                there = true;
                connection.hurry();
                self.lock().alive += 1;
            }
            connection.ready();
            let mut work = self.lock();
            work.idle += 1;
            let picked = loop {
                if self.over.load(Relaxed) || self.is_complete() {
                    break None;
                }
                if let Some(picked) = self.pick(&mut work) {
                    break Some(picked);
                }
                work = self.news.wait_timeout(work, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
            };
            work.idle -= 1;
            let Some((all, need, sure)) = picked else { break };
            work.runs[me] = Some(Run { file: all.0, next: all.1, end: all.2, need, sure, urgent: false, since: Instant::now(), came: None });
            drop(work);
            let result = self.fetch(connection.as_mut(), me, all);
            let mut work = self.lock();
            if let Some(run) = work.runs[me].take().filter(|r| result.is_err() && r.need != Need::Perhaps && r.next < r.sure) {
                work.wants.push(((run.file, run.next, run.sure), run.need));
            }
            if let Err(e) = result {
                work.trouble.get_or_insert_with(|| (Instant::now(), e));
                work.alive -= 1;
                there = false;
                server = None;
            }
            drop(work);
            self.news.notify_all();
            // Not while others wait for the lock, as the disk may be slow
            let map = lock(&self.files[all.0].part).as_mut().and_then(|p| p.map_to_save(false));
            map.into_iter().for_each(|m| m.store());
        }
        for f in &self.files {
            let map = lock(&f.part).as_mut().and_then(|p| p.map_to_save(true));
            map.into_iter().for_each(|m| m.store());
        }
        self.tell();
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
}

fn work_of<'a>(guard: &'a mut MutexGuard<'_, Work>) -> &'a mut Work {
    guard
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
            open(&dirs, 1_000_000_000.into(), "psx", &address, &Known::default(), &Progress::default(), Box::new(move || Ok(Box::new(fake.clone())))).unwrap().unwrap()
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
        open(&dirs, 1_000_000_000.into(), "psx", &address, &Known::default(), &Progress::default(), connect).unwrap().unwrap();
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
        open(&dirs, 1_000_000_000.into(), "psx", &address, &Known::default(), &Progress::default(), Box::new(move || Ok(Box::new(Slow(slow.clone()))))).unwrap().unwrap();
        let (mut calls, mut byte) = (0, [0; 1]);
        let (read, go_on) = with_idle(|| { calls += 1; false }, || find(&bin).unwrap().read_from(BLOCK * 30, &mut byte));
        assert!(read.unwrap() == 1 && byte == [9] && go_on && calls > 5, "{calls}");
        let (read, go_on) = with_idle(|| true, || find(&bin).unwrap().read_from(BLOCK * 50, &mut byte));
        assert!(read.is_err() && !go_on && IDLE.take().is_none());
        close(&dirs, 1_000_000_000.into());
        std::fs::remove_dir_all(root).unwrap();
    }
}
