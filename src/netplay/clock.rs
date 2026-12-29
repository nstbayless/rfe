//! A clock for cores that is the same on every device, for when several consoles run in one process (`consoles`). What such a
//! core does must not depend on how fast the device is. So its library gets these functions in place of the system's: the time
//! of day is the host's, and goes on with the frames; and how long it has waited for a packet is counted in attempts.
use crate::core::{this_console, CONSOLES};
use std::ffi::{c_char, c_int, c_long, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};

/// The host's local time when the game began, in seconds since 1970. 0: cores have the system's clock.
static BEGAN: AtomicI64 = AtomicI64::new(0);
static FRAMES: [AtomicU64; CONSOLES] = [const { AtomicU64::new(0) }; CONSOLES];
static WAITS: [AtomicU64; CONSOLES] = [const { AtomicU64::new(0) }; CONSOLES];
static ASKED: [AtomicBool; CONSOLES] = [const { AtomicBool::new(false) }; CONSOLES];

/// For all cores that are opened after this
pub fn begin(at: i64) {
    BEGAN.store(at, Relaxed);
}

/// This device's local time in seconds since 1970
pub fn now() -> i64 {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut local: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut local);
        now as i64 + local.tm_gmtoff as i64
    }
}

/// This thread's console has done another frame.
pub fn frame() {
    FRAMES[this_console()].fetch_add(1, Relaxed);
}

/// This thread's console looked for packets, and there were none.
pub fn waited() {
    WAITS[this_console()].fetch_add(1, Relaxed);
}

/// This thread's console is to give up what it waits for. No core waits for longer than this.
pub fn waited_enough() {
    WAITS[this_console()].fetch_add(1000, Relaxed);
}

/// Has this thread's console looked at how long it has waited, since the last time this was called?
pub fn was_asked() -> bool {
    ASKED[this_console()].swap(false, Relaxed)
}

fn nanoseconds() -> i64 {
    BEGAN.load(Relaxed) * 1_000_000_000 + (FRAMES[this_console()].load(Relaxed) * 1_000_000_000 / 60) as i64
}

/// Each attempt counts as a millisecond.
extern "C" fn clock() -> c_long {
    ASKED[this_console()].store(true, Relaxed);
    (WAITS[this_console()].load(Relaxed) * 1000) as c_long
}

unsafe extern "C" fn time(to: *mut libc::time_t) -> libc::time_t {
    let now = (nanoseconds() / 1_000_000_000) as libc::time_t;
    if !to.is_null() {
        *to = now;
    }
    now
}

unsafe extern "C" fn clock_gettime(_: c_int, to: *mut libc::timespec) -> c_int {
    let now = nanoseconds();
    ((*to).tv_sec, (*to).tv_nsec) = ((now / 1_000_000_000) as _, (now % 1_000_000_000) as _);
    0
}

unsafe extern "C" fn gettimeofday(to: *mut libc::timeval, _: *mut c_void) -> c_int {
    let now = nanoseconds();
    ((*to).tv_sec, (*to).tv_usec) = ((now / 1_000_000_000) as _, (now % 1_000_000_000 / 1000) as _);
    0
}

/// std::chrono's
extern "C" fn chrono_now() -> i64 {
    nanoseconds()
}

/// What to put in place of this function
fn substitute(name: &[u8]) -> Option<*const c_void> {
    // The time is local already.
    Some(match name {
        b"clock" => clock as *const c_void,
        b"time" => time as *const c_void,
        b"clock_gettime" => clock_gettime as *const c_void,
        b"gettimeofday" => gettimeofday as *const c_void,
        b"localtime" => libc::gmtime as *const c_void,
        b"localtime_r" => libc::gmtime_r as *const c_void,
        b"_ZNSt6chrono3_V212steady_clock3nowEv" | b"_ZNSt6chrono3_V212system_clock3nowEv" => chrono_now as *const c_void,
        _ => return None,
    })
}

/// Gives the library that has this function its clock, if one was begun.
pub fn give(within: *const c_void) {
    if BEGAN.load(Relaxed) != 0 {
        // SAFETY: it is a library that was just loaded, of which nothing runs yet.
        let n = unsafe { replace_calls(within, substitute) };
        if std::env::var_os("RFE_VERBOSE").is_some() {
            eprintln!("rfe: netplay: {n} functions of the core have the shared clock");
        }
    }
}

#[repr(C)]
struct Relocation {
    offset: u64,
    info: u64,
    addend: i64,
}

/// Changes what a loaded library (ELF, 64 bits) calls in others. `within`: anything in it. How many were changed
pub unsafe fn replace_calls(within: *const c_void, by: impl Fn(&[u8]) -> Option<*const c_void>) -> usize {
    const DYNAMIC: u32 = 2;
    // Entries of the dynamic section
    const PLT_SIZE: u64 = 2;
    const STRINGS: u64 = 5;
    const SYMBOLS: u64 = 6;
    const RELOCATIONS: u64 = 7;
    const RELOCATIONS_SIZE: u64 = 8;
    const PLT: u64 = 23;
    let mut of: libc::Dl_info = std::mem::zeroed();
    if libc::dladdr(within, &mut of) == 0 || of.dli_fbase.is_null() || *(of.dli_fbase as *const [u8; 5]) != *b"\x7fELF\x02" {
        return 0;
    }
    let base = of.dli_fbase as u64;
    // Of the file's header: e_phoff and e_phnum
    let (at, count) = (*((base + 32) as *const u64), *((base + 56) as *const u16));
    let parts = std::slice::from_raw_parts((base + at) as *const libc::Elf64_Phdr, count as usize);
    let Some(dynamic) = parts.iter().find(|p| p.p_type == DYNAMIC) else { return 0 };
    let entries = std::slice::from_raw_parts((base + dynamic.p_vaddr) as *const [u64; 2], dynamic.p_memsz as usize / 16);
    let value = |tag: u64| entries.iter().take_while(|e| e[0] != 0).find(|e| e[0] == tag).map(|e| e[1]);
    // glibc has added the base to addresses already, Android's linker has not.
    let address = |tag: u64| value(tag).map(|a| if a < base { base + a } else { a });
    let (Some(strings), Some(symbols)) = (address(STRINGS), address(SYMBOLS)) else { return 0 };
    let page = libc::sysconf(libc::_SC_PAGESIZE) as u64;
    let mut changed = 0;
    for (at, size) in [(address(PLT), value(PLT_SIZE)), (address(RELOCATIONS), value(RELOCATIONS_SIZE))] {
        let (Some(at), Some(size)) = (at, size) else { continue };
        for r in std::slice::from_raw_parts(at as *const Relocation, size as usize / size_of::<Relocation>()) {
            let (kind, symbol) = (r.info as u32, r.info >> 32);
            // JUMP_SLOT and GLOB_DAT
            if !(if cfg!(target_arch = "aarch64") { matches!(kind, 1025 | 1026) } else { matches!(kind, 6 | 7) }) || symbol == 0 {
                continue;
            }
            // An Elf64_Sym has 24 bytes, and begins with where its name is.
            let name = *((symbols + symbol * 24) as *const u32);
            let Some(new) = by(CStr::from_ptr((strings + name as u64) as *const c_char).to_bytes()) else { continue };
            let slot = base + r.offset;
            // The linker may have made it read-only, and it stays writable after this: others may share its page.
            if libc::mprotect((slot & !(page - 1)) as *mut c_void, page as usize, libc::PROT_READ | libc::PROT_WRITE) == 0 {
                *(slot as *mut *const c_void) = new;
                changed += 1;
            }
        }
    }
    changed
}
