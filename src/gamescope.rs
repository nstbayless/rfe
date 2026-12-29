//! Steam's Game Mode, which is drawn by gamescope: has Steam taken the input, with its overlay or
//! its quick menu? The window does not lose its focus then, as games have an X server of their own.
//! gamescope says it on its first one, though.
use libloading::Library;
use std::ffi::{c_char, c_int, c_long, c_uchar, c_ulong, c_void, CString};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

/// Steam has taken the input since the last call of `taken`.
static TAKEN: AtomicBool = AtomicBool::new(false);

pub fn taken() -> bool {
    TAKEN.swap(false, Relaxed)
}

type Display = *mut c_void;

/// What is needed of libX11
struct X {
    open: unsafe extern "C" fn(*const c_char) -> Display,
    close: unsafe extern "C" fn(Display) -> c_int,
    root: unsafe extern "C" fn(Display) -> c_ulong,
    atom: unsafe extern "C" fn(Display, *const c_char, c_int) -> c_ulong,
    #[allow(clippy::type_complexity)]
    property: unsafe extern "C" fn(Display, c_ulong, c_ulong, c_long, c_long, c_int, c_ulong, *mut c_ulong, *mut c_int, *mut c_ulong, *mut c_ulong, *mut *mut c_uchar) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    select: unsafe extern "C" fn(Display, c_ulong, c_long) -> c_int,
    next: unsafe extern "C" fn(Display, *mut c_void) -> c_int,
    _lib: Library,
}

const CARDINAL: c_ulong = 6;
const PROPERTY_CHANGES: c_long = 1 << 22;

impl X {
    fn load() -> Result<X, libloading::Error> {
        unsafe {
            let lib = Library::new("libX11.so.6")?;
            Ok(X {
                open: *lib.get(b"XOpenDisplay\0")?, close: *lib.get(b"XCloseDisplay\0")?, root: *lib.get(b"XDefaultRootWindow\0")?, atom: *lib.get(b"XInternAtom\0")?,
                property: *lib.get(b"XGetWindowProperty\0")?, free: *lib.get(b"XFree\0")?, select: *lib.get(b"XSelectInput\0")?, next: *lib.get(b"XNextEvent\0")?, _lib: lib,
            })
        }
    }

    /// None if there is no such server
    fn connect(&self, name: &str) -> Option<Display> {
        let name = CString::new(name).ok()?;
        Some(unsafe { (self.open)(name.as_ptr()) }).filter(|d| !d.is_null())
    }

    /// A number that the root window has. None: it does not have it.
    fn number(&self, display: Display, name: &str) -> Option<u32> {
        let name = CString::new(name).ok()?;
        let (mut kind, mut format, mut count, mut left, mut data) = (0, 0, 0, 0, std::ptr::null_mut());
        unsafe {
            let atom = (self.atom)(display, name.as_ptr(), 0);
            let failed = (self.property)(display, (self.root)(display), atom, 0, 1, 0, CARDINAL, &mut kind, &mut format, &mut count, &mut left, &mut data);
            if failed != 0 || data.is_null() {
                return None;
            }
            // Numbers of 32 bits come as longs.
            let number = (format == 32 && count > 0).then(|| *data.cast::<c_ulong>() as u32);
            (self.free)(data.cast());
            number
        }
    }
}

/// Another app has the input than the one that is shown. Without a number an app has none.
fn is_taken(input: Option<u32>, shown: Option<u32>) -> bool {
    input.unwrap_or(0) != shown.unwrap_or(0)
}

/// Watches from now on, if this runs in gamescope.
pub fn watch() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let mut first = false;
    ONCE.call_once(|| first = true);
    if !first {
        return;
    }
    let Ok(own) = std::env::var("DISPLAY") else { return };
    std::thread::spawn(move || {
        let Ok(x) = X::load() else { return };
        // Which gamescope, and which of its X servers
        let who = |d| Some((x.number(d, "GAMESCOPE_PID")?, x.number(d, "GAMESCOPE_XWAYLAND_SERVER_ID")?));
        let Some(mine) = x.connect(&own) else { return };
        let ours = who(mine);
        let Some((pid, server)) = ours else {
            unsafe { (x.close)(mine) };
            return;
        };
        let first = if server == 0 { Some(mine) } else {
            unsafe { (x.close)(mine) };
            (0..10).find_map(|n| {
                let other = x.connect(&format!(":{n}"))?;
                if who(other) == Some((pid, 0)) {
                    return Some(other);
                }
                unsafe { (x.close)(other) };
                None
            })
        };
        let Some(first) = first else { return };
        unsafe { (x.select)(first, (x.root)(first), PROPERTY_CHANGES) };
        let now = || is_taken(x.number(first, "GAMESCOPE_FOCUSED_APP"), x.number(first, "GAMESCOPE_FOCUSED_APP_GFX"));
        let mut before = now();
        loop {
            let mut event = [0 as c_long; 24]; // An XEvent
            unsafe { (x.next)(first, event.as_mut_ptr().cast()) };
            // While another app comes to the front, the two change one after the other.
            let is = now() && {
                std::thread::sleep(Duration::from_millis(30));
                now()
            };
            if is && !before {
                TAKEN.store(true, Relaxed);
            }
            before = is;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::is_taken;

    #[test]
    fn whose_input() {
        let (game, steam) = (Some(3381744507), Some(769));
        assert!(!is_taken(game, game) && is_taken(steam, game) && is_taken(steam, None));
        assert!(!is_taken(steam, steam) && !is_taken(None, None));
    }
}
