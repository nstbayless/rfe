//! Which window is in front while one process of rfe takes over from another. The main screen's process stays while a
//! game, which has one of its own, runs (see main.rs): its window goes when the game's is there, and the other way round
//! at the end. A line between the two (`Guest`, `Menu`) says when.
//!
//! A game that another was opened from is replaced by that one's process, though. A window goes with its process, and in
//! Steam's Game Mode Steam itself would be in front until there is another, and get the buttons that are pressed
//! meanwhile. So that old window stays, as it is, until the new one is there: for that a copy of the old process does
//! nothing but keep the connection to the display open.
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(not(target_os = "android"))]
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
#[cfg(not(target_os = "android"))]
use std::os::unix::process::CommandExt;
#[cfg(not(target_os = "android"))]
use std::process::Child;
use std::process::Command;
/// There a game is an activity, which Android starts (src/android.rs).
#[cfg(target_os = "android")]
use crate::android::Game as Child;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// The process id of that copy
pub const COVER: &str = "RFE_COVER";
/// It does not stay for longer than this, in seconds.
const LONGEST: u32 = 30;

static LIFTED: AtomicBool = AtomicBool::new(false);

fn pid() -> Option<i32> {
    std::env::var(COVER).ok()?.parse().ok().filter(|p| *p > 1 && !LIFTED.load(Relaxed))
}

/// Is an older window still in front?
pub fn is_there() -> bool {
    pid().is_some() || !LIFTED.load(Relaxed) && MENU.lock().unwrap_or_else(|e| e.into_inner()).is_some() || LAST.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// For a game: which file is the line to the main screen's process
pub const LINE: &str = "RFE_MENU";
/// The game's end of that line
static MENU: Mutex<Option<UnixStream>> = Mutex::new(None);
/// The main screen's end, once the game is over and only its window is left
static LAST: Mutex<Option<(UnixStream, Child)>> = Mutex::new(None);
/// What the game says when its window is there
const SHOWN: &str = "shown";
/// It waits for the main screen's window for this long at the end.
const PARTING: Duration = Duration::from_secs(8);

fn keep_through_exec(fd: RawFd, keep: bool) {
    unsafe { libc::fcntl(fd, libc::F_SETFD, if keep { 0 } else { libc::FD_CLOEXEC }) };
}

/// Finds the line to the main screen, if there is one. Once, at the start.
#[cfg(target_os = "android")]
pub fn find_menu() {
    let Some(name) = std::env::var(LINE).ok().filter(|n| !n.is_empty()) else { return };
    match crate::android::answer_menu(&name) {
        Ok(line) => *MENU.lock().unwrap_or_else(|e| e.into_inner()) = Some(line),
        Err(e) => eprintln!("rfe: the main screen does not answer: {e}"),
    }
}

/// Finds the line to the main screen, if there is one. Once, at the start.
#[cfg(not(target_os = "android"))]
pub fn find_menu() {
    let Some(fd) = std::env::var(LINE).ok().and_then(|n| n.parse::<RawFd>().ok()).filter(|n| *n > 2) else { return };
    let mut kind: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut kind) } != 0 || kind.st_mode & libc::S_IFMT != libc::S_IFSOCK {
        return;
    }
    // Not for what this starts
    keep_through_exec(fd, false);
    *MENU.lock().unwrap_or_else(|e| e.into_inner()) = Some(UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) }));
}

/// Is the main screen another process, which waits for this one?
pub fn has_menu() -> bool {
    MENU.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Right before this process becomes another: that one has the line then.
pub fn hand_on_menu() {
    if let Some(menu) = &*MENU.lock().unwrap_or_else(|e| e.into_inner()) {
        keep_through_exec(menu.as_raw_fd(), true);
    }
}

fn tell(line: &str) {
    if let Some(menu) = &mut *MENU.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = menu.write_all(format!("{line}\n").as_bytes());
    }
}

/// The game's last words. Its window stays until the main screen's is there.
pub fn part(words: &serde_json::Value) {
    tell(&words.to_string());
    // On Android the main screen only comes into view once this activity is gone.
    if let Some(mut menu) = MENU.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|_| !cfg!(target_os = "android")) {
        let _ = menu.set_read_timeout(Some(PARTING));
        let _ = menu.read(&mut [0]);
    }
}

/// A game, from the main screen's side
pub struct Guest {
    child: Child,
    line: BufReader<UnixStream>,
    said: String,
}

pub enum Said {
    Nothing,
    /// Its window is there.
    Shown,
    /// Its last words. None: it ended without any.
    Over(Option<serde_json::Value>),
}

impl Guest {
    /// `files`: what else it gets of this process's open files
    #[cfg(target_os = "android")]
    pub fn start(mut command: Command, files: Vec<i32>) -> std::io::Result<Guest> {
        command.env_remove(COVER);
        let (line, child) = crate::android::start_game(command, LINE, &files)?;
        line.set_nonblocking(true)?;
        Ok(Guest { child, line: BufReader::new(line), said: String::new() })
    }

    /// `files`: what else it gets of this process's open files
    #[cfg(not(target_os = "android"))]
    pub fn start(mut command: Command, files: Vec<i32>) -> std::io::Result<Guest> {
        let (ours, theirs) = UnixStream::pair()?;
        let fd = theirs.as_raw_fd();
        let us = std::process::id() as i32;
        command.env(LINE, fd.to_string()).env_remove(COVER);
        unsafe {
            command.pre_exec(move || {
                for fd in files.iter().chain([&fd]) {
                    libc::fcntl(*fd, libc::F_SETFD, 0);
                }
                // It ends with this process.
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                if libc::getppid() != us {
                    libc::_exit(1);
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        ours.set_nonblocking(true)?;
        Ok(Guest { child, line: BufReader::new(ours), said: String::new() })
    }

    /// What it says, for which this waits a little
    pub fn listen(&mut self, wait: Duration) -> Said {
        let mut fd = libc::pollfd { fd: self.line.get_ref().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut fd, 1, wait.as_millis() as libc::c_int) };
        match self.line.read_line(&mut self.said) {
            Ok(n) if n > 0 && self.said.ends_with('\n') => {
                let said = std::mem::take(&mut self.said);
                if said.trim() == SHOWN { Said::Shown } else { Said::Over(serde_json::from_str(&said).ok()) }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => match self.child.try_wait() {
                Ok(None) => Said::Nothing,
                _ => Said::Over(None),
            },
            _ => Said::Over(None),
        }
    }

    /// Asks it to end, as if its window had been closed.
    pub fn end(&mut self) {
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
    }

    /// It has said its last words, and goes when `lift` is called.
    pub fn is_over(self) {
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((self.line.into_inner(), self.child));
    }
}

/// Is it a connection to an X server or a Wayland compositor?
fn is_display(fd: i32) -> bool {
    let mut to: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of_val(&to) as libc::socklen_t;
    if unsafe { libc::getpeername(fd, (&raw mut to).cast(), &mut size) } != 0 || to.sun_family != libc::AF_UNIX as libc::sa_family_t {
        return false;
    }
    let name = to.sun_path.map(|c| c as u8);
    [&b"X11-unix"[..], b"wayland", b"gamescope"].iter().any(|n| name.windows(n.len()).any(|w| w == *n))
}

/// Leaves this process's window behind. What to tell the next process with `COVER`; None: there is nothing to tell.
/// From the main thread, right before that process begins.
pub fn leave() -> Option<String> {
    // Nothing was in front of the one before.
    if let Some(before) = pid() {
        return Some(before.to_string());
    }
    // After the fork nothing may be allocated. Files are not kept: some are locked.
    let mut closed = Vec::new();
    let mut shows = false;
    for entry in std::fs::read_dir("/proc/self/fd").ok()?.flatten() {
        let Some(fd) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        let to = std::fs::read_link(entry.path()).unwrap_or_default();
        let to = to.as_os_str().as_bytes();
        let display = is_display(fd);
        shows |= display;
        if !display && !to.starts_with(b"/dev/dri/") && !to.starts_with(b"/dev/nvidia") && !to.starts_with(b"/dmabuf") {
            closed.push(fd);
        }
    }
    if !shows {
        return None;
    }
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        unsafe {
            for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
                libc::signal(signal, libc::SIG_DFL);
            }
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            for fd in &closed {
                libc::close(*fd);
            }
            let mut left = LONGEST;
            while left > 0 {
                left = libc::sleep(left);
            }
            libc::_exit(0);
        }
    }
    (pid > 0).then(|| pid.to_string())
}

/// This process's own window is there now.
pub fn lift() {
    if let Some((line, mut child)) = LAST.lock().unwrap_or_else(|e| e.into_inner()).take() {
        drop(line);
        std::thread::spawn(move || {
            let begun = Instant::now();
            while matches!(child.try_wait(), Ok(None)) {
                // One that does not get to its end, as a driver or a core hangs
                if begun.elapsed() > PARTING {
                    let _ = child.kill();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }
    if !LIFTED.load(Relaxed) {
        tell(SHOWN);
    }
    if let Some(pid) = pid() {
        unsafe {
            // Only a child of this process: numbers are used again.
            if libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) == 0 {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, std::ptr::null_mut(), 0);
            }
        }
    }
    LIFTED.store(true, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guest(script: &str) -> Guest {
        let mut command = Command::new("bash");
        command.arg("-c").arg(script);
        Guest::start(command, Vec::new()).unwrap()
    }

    fn next(guest: &mut Guest) -> Said {
        (0..200).map(|_| guest.listen(Duration::from_millis(20))).find(|s| !matches!(s, Said::Nothing)).expect("it says something")
    }

    #[test]
    fn a_game_comes_and_goes() {
        let mut one = guest("echo shown >&$RFE_MENU; echo '{\"home\":\"x\"}' >&$RFE_MENU; read -u $RFE_MENU line");
        assert!(matches!(next(&mut one), Said::Shown));
        let Said::Over(Some(words)) = next(&mut one) else { panic!("no last words") };
        assert_eq!(words["home"], "x");
        assert!(matches!(one.child.try_wait(), Ok(None)), "it waits for the window");
        let mut line = one.line.into_inner();
        line.shutdown(std::net::Shutdown::Both).unwrap();
        let _ = line.read(&mut [0]);
        assert!(one.child.wait().is_ok());
    }

    #[test]
    fn one_that_crashes_has_no_last_words() {
        let mut one = guest("echo shown >&$RFE_MENU; kill -SEGV $$");
        assert!(matches!(next(&mut one), Said::Shown));
        assert!(matches!(next(&mut one), Said::Over(None)));
    }

    #[test]
    fn it_can_be_told_to_end() {
        let mut one = guest("sleep 30 & wait");
        one.end();
        assert!(matches!(next(&mut one), Said::Over(None)));
    }
}
