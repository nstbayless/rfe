//! Each game has a process of its own, which takes the place of the one before (see main.rs). A window goes with its
//! process, and in Steam's Game Mode Steam itself would be in front until there is another, and get the buttons that are
//! pressed meanwhile. So the old window stays, as it is, until the new one is there: for that a copy of the old
//! process does nothing but keep the connection to the display open.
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
    pid().is_some()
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
