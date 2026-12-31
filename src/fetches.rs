//! Downloads of games from servers that go on in the background, each in a process of its own: each game
//! is played by a new rfe in the place of this one, which would end them otherwise. It keeps its
//! process id, though, and so they stay its children. What they do is in a file for each.
//!
//! There is one at a time. A game that the user does something with goes first: the one before it is stopped, to go on
//! from there later, and waits in a queue, which is as long-lived as they are.
use crate::cores::{write_atomic, Dirs, Progress};
use crate::remote::{self, Address};
use crate::secrets::Secrets;
use crate::settings::Settings;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Starts such a process: then come the file, and the game.
pub const FETCH: &str = "--fetch";

#[derive(Clone, Debug, PartialEq)]
pub struct Fetch {
    file: PathBuf,
    pid: i32,
    pub game: PathBuf,
    /// In bytes; 0 in all while that is unknown
    pub done: u64,
    pub total: u64,
    /// Is the game to be kept then?
    pub keep: bool,
    /// Whether it worked, once it is over
    pub end: Option<Result<(), String>>,
}

fn folder(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("fetches")
}

/// A file that is there if the game is to be kept
fn wish(file: &Path) -> PathBuf {
    file.with_extension("keep")
}

fn read(file: &Path) -> Option<Fetch> {
    let v: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let number = |key: &str| v[key].as_u64().unwrap_or(0);
    let end = v["end"].as_str().map(|e| if e.is_empty() { Ok(()) } else { Err(e.to_string()) });
    Some(Fetch { file: file.into(), pid: number("pid") as i32, game: v["game"].as_str()?.into(), done: number("done"), total: number("total"), keep: wish(file).exists(), end })
}

/// Has this child of ours ended?
fn is_over(pid: i32) -> bool {
    pid <= 0 || unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) } != 0
}

/// Those of this process, also from before it was started anew
pub fn all(dirs: &Dirs) -> Vec<Fetch> {
    let mut all = Vec::new();
    for e in std::fs::read_dir(folder(dirs)).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(owner) = name.split('-').next().filter(|_| [".json", ".keep"].iter().any(|e| name.ends_with(e))) else { continue };
        if owner != std::process::id().to_string() {
            if !Path::new("/proc").join(owner).exists() {
                let _ = std::fs::remove_file(e.path());
            }
        } else if let Some(mut fetch) = Some(e.path()).filter(|_| name.ends_with(".json")).and_then(|p| read(&p)) {
            fetch.look();
            all.push(fetch);
        }
    }
    all.sort_by(|a, b| a.file.cmp(&b.file));
    all
}

fn queue_file(dirs: &Dirs) -> PathBuf {
    folder(dirs).join(format!("{}-queue.json", std::process::id()))
}

/// The games that wait for their turn, and whether they are to be kept. The next one is first.
pub fn queue(dirs: &Dirs) -> Vec<(PathBuf, bool)> {
    std::fs::read(queue_file(dirs)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

fn set_queue(dirs: &Dirs, queue: &[(PathBuf, bool)]) {
    if queue.is_empty() {
        let _ = std::fs::remove_file(queue_file(dirs));
    } else if let Err(e) = write_atomic(&queue_file(dirs), json!(queue).to_string().as_bytes()) {
        eprintln!("rfe: the queue of downloads: {e}");
    }
}

/// It no longer waits.
pub fn unqueue(dirs: &Dirs, game: &Path) {
    let mut all = queue(dirs);
    if all.iter().any(|q| q.0 == game) {
        all.retain(|q| q.0 != game);
        set_queue(dirs, &all);
    }
}

/// Whether a game that waits is to be kept. False: it does not wait.
pub fn keep_queued(dirs: &Dirs, game: &Path, keep: bool) -> bool {
    let mut all = queue(dirs);
    let Some(q) = all.iter_mut().find(|q| q.0 == game) else { return false };
    q.1 = keep;
    set_queue(dirs, &all);
    true
}

/// All others are put aside for this game. True: it waited, and was to be kept.
pub fn make_way(dirs: &Dirs, game: &Path) -> bool {
    let mut waiting = queue(dirs);
    let keep = waiting.iter().any(|q| q.0 == game && q.1);
    let before = waiting.len();
    waiting.retain(|q| q.0 != game);
    let running: Vec<Fetch> = all(dirs).into_iter().filter(|f| f.end.is_none() && f.game != game).collect();
    if waiting.len() == before && running.is_empty() {
        return keep;
    }
    waiting.retain(|q| !running.iter().any(|f| f.game == q.0));
    let first = running.iter().rev().map(|f| (f.game.clone(), f.keep));
    set_queue(dirs, &first.chain(waiting).collect::<Vec<_>>());
    running.into_iter().for_each(Fetch::cancel);
    keep
}

/// The next one that waits begins, unless there is one already.
pub fn go_on(dirs: &Dirs) -> Option<(PathBuf, Result<Fetch, String>)> {
    let (game, keep) = queue(dirs).into_iter().next()?;
    if all(dirs).iter().any(|f| f.end.is_none()) {
        return None;
    }
    let fetch = start(dirs, &game, keep);
    Some((game, fetch))
}

/// `keep`: to keep it. Others wait from now on.
pub fn start(dirs: &Dirs, game: &Path, keep: bool) -> Result<Fetch, String> {
    let keep = make_way(dirs, game) || keep;
    static COUNT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(folder(dirs)).map_err(|e| e.to_string())?;
    let name = || format!("{}-{:04}.json", std::process::id(), COUNT.fetch_add(1, Relaxed));
    let file = std::iter::repeat_with(name).map(|n| folder(dirs).join(n)).find(|f| !f.exists()).expect("there are many numbers");
    if keep {
        std::fs::write(wish(&file), "").map_err(|e| e.to_string())?;
    }
    let exe = crate::cores::program().map_err(|e| e.to_string())?;
    let child = Command::new(exe).arg(FETCH).arg(&file).arg(game).stdin(Stdio::null()).spawn().map_err(|e| t!("cannot start the download: {e}", e))?;
    let fetch = Fetch { file, pid: child.id() as i32, game: game.into(), done: 0, total: 0, keep, end: None };
    // It only writes this itself a little later, and until then `all` would not know of it: it was started twice.
    if let Ok(mut file) = std::fs::File::create_new(&fetch.file) {
        let _ = file.write_all(state(game, child.id(), (0, 0), None).as_bytes());
    }
    Ok(fetch)
}

/// What its file says
fn state(game: &Path, pid: u32, (done, total): (u64, u64), end: Option<String>) -> String {
    json!({ "game": game.to_string_lossy(), "pid": pid, "done": done, "total": total, "end": end }).to_string()
}

impl Fetch {
    /// Brings it up to date.
    pub fn look(&mut self) {
        let over = is_over(self.pid);
        // After that, or its last words could be missed
        if let Some(now) = read(&self.file) {
            (self.done, self.total, self.end) = (now.done, now.total, now.end);
        }
        if over && self.end.is_none() {
            self.end = Some(Err(t!("download interrupted").into()));
        }
    }

    pub fn part(&self) -> f64 {
        if self.total > 0 { self.done as f64 / self.total as f64 } else { 0.0 }
    }

    /// The user has changed their mind about keeping the game. It is still fetched, to the cache.
    pub fn set_keep(self, keep: bool) -> Result<(), String> {
        let wish = wish(&self.file);
        if keep {
            return std::fs::write(wish, "").map_err(|e| e.to_string());
        }
        let _ = std::fs::remove_file(wish);
        Ok(())
    }

    /// It is over, and was told of.
    pub fn forget(self) {
        let _ = std::fs::remove_file(wish(&self.file));
        let _ = std::fs::remove_file(self.file);
    }

    pub fn cancel(self) {
        if !is_over(self.pid) {
            unsafe {
                libc::kill(self.pid, libc::SIGTERM);
                libc::waitpid(self.pid, std::ptr::null_mut(), 0);
            }
        }
        self.forget();
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Relaxed);
}

/// What such a process does.
pub fn run(file: PathBuf, game: PathBuf) -> ExitCode {
    let parent = unsafe { libc::getppid() };
    let progress = Arc::new(Progress::default());
    let cancel = progress.clone();
    let wish = wish(&file);
    let write = {
        let (game, progress) = (game.clone(), progress.clone());
        move |end: Option<String>| {
            let now = state(&game, std::process::id(), (progress.done.load(Relaxed), progress.total.load(Relaxed)), end);
            let _ = write_atomic(&file, now.as_bytes());
        }
    };
    let result = std::thread::spawn(move || {
        let dirs = Dirs::from_env()?;
        let address = Address::of(&game).ok_or(t!("not a remote game"))?;
        let (secrets, settings) = (Secrets { path: dirs.secrets.clone() }, Settings::new(dirs.settings.clone()));
        let known = crate::library::known_of(&dirs, &game);
        let brought = crate::warm::bring(&dirs, settings.cache_limits(), &address, &known, &progress, &mut || remote::connect(&address, &secrets, &settings, None));
        match brought {
            Ok(Some(_)) if wish.exists() => crate::warm::Warm::new(&dirs, 0).keep(&game, true),
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(t!("download interrupted").to_string()),
            Err(trouble) => Err(trouble.explain(&address)),
        }
    });
    unsafe { libc::signal(libc::SIGTERM, stop as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    let mut stopped: Option<Instant> = None;
    while !result.is_finished() {
        if STOP.load(Relaxed) {
            // What has come so far is written down. If the server does not answer, there is no time for that.
            cancel.cancel.store(true, Relaxed);
            if stopped.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(2) {
                return ExitCode::FAILURE;
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        write(None);
        for _ in 0..25 {
            if STOP.load(Relaxed) || result.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // rfe was left.
        if unsafe { libc::getppid() } != parent {
            return ExitCode::FAILURE;
        }
    }
    let result = result.join().unwrap_or_else(|_| Err(t!("download failed").into()));
    write(Some(result.clone().err().unwrap_or_default()));
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files() {
        let root = std::env::temp_dir().join(format!("rfe-fetches-{}", std::process::id()));
        let p = PathBuf::new;
        let dirs = Dirs { cores: p(), system: p(), saves: p(), secrets: p(), layouts: p(), mappings: p(), settings: p(), states: p(), shaders: p(), cache: root.clone(), kept: p(), hacks: p(), manuals: p() };
        assert!(all(&dirs).is_empty());
        std::fs::create_dir_all(folder(&dirs)).unwrap();
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let put = |name: String, pid: u32, end: Option<&str>| {
            let text = json!({ "game": "sftp://nas/a.nes", "pid": pid, "done": 1, "total": 4, "end": end }).to_string();
            std::fs::write(folder(&dirs).join(name), text).unwrap();
        };
        let me = std::process::id();
        put(format!("{me}-0000.json"), child.id(), None);
        put(format!("{me}-0001.json"), 0, Some(""));
        put(format!("{me}-0002.json"), 0, None);
        // Of a rfe that is gone
        put("999999999-0000.json".into(), 0, None);
        let now = all(&dirs);
        assert_eq!((now.len(), now[0].part(), now[0].end.clone(), now[1].end.clone()), (3, 0.25, None, Some(Ok(()))));
        assert!(matches!(now[2].end, Some(Err(_))) && !folder(&dirs).join("999999999-0000.json").exists());
        // To keep it, and not after all
        now[1].clone().set_keep(true).unwrap();
        assert_eq!(all(&dirs).iter().map(|f| f.keep).collect::<Vec<_>>(), [false, true, false]);
        now[1].clone().set_keep(false).unwrap();
        assert!(all(&dirs).len() == 3 && !all(&dirs)[1].keep);
        now.into_iter().for_each(Fetch::cancel);
        assert!(child.try_wait().is_err() || child.try_wait().unwrap().is_some(), "it still runs");
        assert!(all(&dirs).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn one_at_a_time() {
        let (root, dirs) = crate::warm::tests::dirs("queue");
        std::fs::create_dir_all(folder(&dirs)).unwrap();
        let path = |name: &str| PathBuf::from(format!("sftp://nas/{name}"));
        let run = |name: &str, number: u32| {
            let child = Command::new("sleep").arg("30").spawn().unwrap();
            std::fs::write(folder(&dirs).join(format!("{}-{number:04}.json", std::process::id())), state(&path(name), child.id(), (1, 4), None)).unwrap();
        };
        assert!(queue(&dirs).is_empty() && go_on(&dirs).is_none());
        run("a", 0);
        all(&dirs)[0].clone().set_keep(true).unwrap();
        // Another goes first, and is the only one.
        assert!(!make_way(&dirs, &path("b")));
        assert!(all(&dirs).is_empty());
        run("b", 1);
        assert_eq!(queue(&dirs), [(path("a"), true)]);
        assert!(go_on(&dirs).is_none(), "one is running");
        assert!(!make_way(&dirs, &path("c")));
        assert_eq!(queue(&dirs), [(path("b"), false), (path("a"), true)]);
        assert!(keep_queued(&dirs, &path("b"), true) && !keep_queued(&dirs, &path("c"), true));
        // The user does something with one that waits.
        assert!(make_way(&dirs, &path("a")));
        assert_eq!(queue(&dirs), [(path("b"), true)]);
        // The queue is not one of the downloads.
        assert!(all(&dirs).is_empty());
        unqueue(&dirs, &path("b"));
        assert!(queue(&dirs).is_empty() && !queue_file(&dirs).exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
