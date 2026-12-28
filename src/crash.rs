//! What is left behind when a core, a driver or rfe itself crashes: crash.log in the cache folder
//! says which signal it was, what was running, and where. The process ends as it would have otherwise.
use std::ffi::{c_int, c_void, CString};
use std::os::fd::IntoRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering::Relaxed};

const FILE: &str = "crash.log";
/// It begins anew when it is larger than this.
const MOST: u64 = 256 * 1024;
const SIGNALS: [(c_int, &str); 5] = [(libc::SIGSEGV, "SIGSEGV"), (libc::SIGBUS, "SIGBUS"), (libc::SIGILL, "SIGILL"), (libc::SIGFPE, "SIGFPE"), (libc::SIGABRT, "SIGABRT")];

/// Open already, as little can be done in a crash
static LOG: AtomicI32 = AtomicI32::new(-1);
static RUNNING: AtomicPtr<std::ffi::c_char> = AtomicPtr::new(std::ptr::null_mut());

/// What is running from now on, for the log
pub fn running(what: &str) {
    // Never freed: a crash could come at any time.
    RUNNING.store(CString::new(what.replace('\0', "")).unwrap_or_default().into_raw(), Relaxed);
}

unsafe fn say(log: c_int, text: &[u8]) {
    unsafe { libc::write(log, text.as_ptr().cast(), text.len()) };
}

unsafe fn number(log: c_int, mut n: u64, base: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b"0123456789abcdef"[(n % base) as usize];
        n /= base;
        if n == 0 || at == 0 {
            break;
        }
    }
    unsafe { say(log, &digits[at..]) };
}

extern "C" fn crashed(signal: c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
    unsafe {
        // Once is enough, also if this crashes.
        libc::signal(signal, libc::SIG_DFL);
        let log = LOG.swap(-1, Relaxed);
        if log >= 0 {
            say(log, b"\n");
            say(log, SIGNALS.iter().find(|s| s.0 == signal).map_or("signal", |s| s.1).as_bytes());
            say(log, b" at address 0x");
            number(log, (*info).si_addr() as u64, 16);
            say(log, b", Unix time ");
            number(log, libc::time(std::ptr::null_mut()) as u64, 10);
            say(log, b"\n");
            let what = RUNNING.load(Relaxed);
            if !what.is_null() {
                libc::write(log, what.cast(), libc::strlen(what));
                say(log, b"\n");
            }
            // Android's own crash report, in its log, has the stack.
            #[cfg(not(target_os = "android"))]
            {
                let mut frames = [std::ptr::null_mut(); 64];
                let count = libc::backtrace(frames.as_mut_ptr(), frames.len() as c_int);
                libc::backtrace_symbols_fd(frames.as_ptr(), count, log);
            }
        }
        libc::raise(signal);
    }
}

pub fn watch(cache: &Path) {
    let path = cache.join(FILE);
    let full = std::fs::metadata(&path).is_ok_and(|m| m.len() > MOST);
    let file = std::fs::OpenOptions::new().create(true).write(true).append(!full).truncate(full).open(&path);
    let Ok(file) = file else { return };
    LOG.store(file.into_raw_fd(), Relaxed);
    unsafe {
        // The first use loads a library, which a crash is no time for.
        #[cfg(not(target_os = "android"))]
        libc::backtrace([std::ptr::null_mut(); 1].as_mut_ptr(), 1);
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = crashed as extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        for (signal, _) in SIGNALS {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}
