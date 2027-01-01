//! libretro's file system, version 4: how cores read and write files if a frontend offers it. rfe only does
//! while a disc is streamed, or a 3DS game decrypted (`unlock`). All other files are the usual ones then, too.
use crate::{stream, unlock};
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Some cores read files past the frontend, unless the path has a scheme.
pub const SCHEME: &str = "rfe://";
const VERSION: u32 = 4;

enum Data {
    Here(File),
    Far(stream::Reader),
    /// With where it is read next
    Locked(std::sync::Arc<unlock::Unlocked>, u64),
}

pub struct Handle {
    path: CString,
    data: Data,
}

pub struct Folder {
    all: std::vec::IntoIter<(CString, bool)>,
    now: Option<(CString, bool)>,
}

#[repr(C)]
pub struct Interface {
    get_path: unsafe extern "C" fn(*const Handle) -> *const c_char,
    open: unsafe extern "C" fn(*const c_char, c_uint, c_uint) -> *mut Handle,
    close: unsafe extern "C" fn(*mut Handle) -> c_int,
    size: unsafe extern "C" fn(*mut Handle) -> i64,
    tell: unsafe extern "C" fn(*mut Handle) -> i64,
    seek: unsafe extern "C" fn(*mut Handle, i64, c_int) -> i64,
    read: unsafe extern "C" fn(*mut Handle, *mut c_void, u64) -> i64,
    write: unsafe extern "C" fn(*mut Handle, *const c_void, u64) -> i64,
    flush: unsafe extern "C" fn(*mut Handle) -> c_int,
    remove: unsafe extern "C" fn(*const c_char) -> c_int,
    rename: unsafe extern "C" fn(*const c_char, *const c_char) -> c_int,
    // Version 2
    truncate: unsafe extern "C" fn(*mut Handle, i64) -> i64,
    // 3
    stat: unsafe extern "C" fn(*const c_char, *mut i32) -> c_int,
    mkdir: unsafe extern "C" fn(*const c_char) -> c_int,
    opendir: unsafe extern "C" fn(*const c_char, bool) -> *mut Folder,
    readdir: unsafe extern "C" fn(*mut Folder) -> bool,
    dirent_get_name: unsafe extern "C" fn(*mut Folder) -> *const c_char,
    dirent_is_dir: unsafe extern "C" fn(*mut Folder) -> bool,
    closedir: unsafe extern "C" fn(*mut Folder) -> c_int,
    // 4
    stat_64: unsafe extern "C" fn(*const c_char, *mut i64) -> c_int,
}

static INTERFACE: Interface = Interface {
    get_path, open, close, size, tell, seek, read, write, flush, remove, rename, truncate, stat, mkdir, opendir, readdir, dirent_get_name, dirent_is_dir, closedir, stat_64,
};

#[repr(C)]
pub struct Info {
    version: u32,
    interface: *const Interface,
}

/// The answer to GET_VFS_INTERFACE
pub fn offer(info: &mut Info) -> bool {
    if !(stream::is_active() || unlock::is_active()) || info.version > VERSION {
        return false;
    }
    (info.version, info.interface) = (VERSION, &INTERFACE);
    true
}

unsafe fn path_of(path: *const c_char) -> Option<PathBuf> {
    if path.is_null() {
        return None;
    }
    let bytes = CStr::from_ptr(path).to_bytes();
    let path = Path::new(std::ffi::OsStr::from_bytes(bytes));
    // The usual ones as they are: links and the like count there.
    Some(bytes.strip_prefix(SCHEME.as_bytes()).map_or(path, |b| Path::new(std::ffi::OsStr::from_bytes(b))).into())
}

fn done(result: std::io::Result<()>) -> c_int {
    if result.is_ok() { 0 } else { -1 }
}

unsafe extern "C" fn get_path(f: *const Handle) -> *const c_char {
    f.as_ref().map_or(std::ptr::null(), |f| f.path.as_ptr())
}

unsafe extern "C" fn open(path: *const c_char, mode: c_uint, _hints: c_uint) -> *mut Handle {
    let Some(place) = path_of(path) else { return std::ptr::null_mut() };
    let (reads, writes, keeps) = (mode & 1 != 0, mode & 2 != 0, mode & 4 != 0);
    let data = match stream::find(&place) {
        None if unlock::find(&place).is_some() => match unlock::find(&place) {
            Some(game) if !writes => Data::Locked(game, 0),
            _ => return std::ptr::null_mut(),
        },
        Some(_) if writes => return std::ptr::null_mut(),
        Some(far) => Data::Far(far),
        None => {
            let new = writes && !keeps;
            match File::options().read(reads).write(writes).create(new).truncate(new).open(&place) {
                Ok(f) if f.metadata().is_ok_and(|m| !m.is_dir()) => Data::Here(f),
                _ => return std::ptr::null_mut(),
            }
        }
    };
    Box::into_raw(Box::new(Handle { path: CStr::from_ptr(path).into(), data }))
}

unsafe extern "C" fn close(f: *mut Handle) -> c_int {
    if f.is_null() {
        return -1;
    }
    drop(Box::from_raw(f));
    0
}

unsafe extern "C" fn size(f: *mut Handle) -> i64 {
    match f.as_ref().map(|f| &f.data) {
        Some(Data::Here(f)) => f.metadata().map_or(-1, |m| m.len() as i64),
        Some(Data::Far(f)) => f.size() as i64,
        Some(Data::Locked(f, _)) => f.size() as i64,
        None => -1,
    }
}

unsafe fn moved(f: *mut Handle, to: SeekFrom) -> i64 {
    let at = match f.as_mut().map(|f| &mut f.data) {
        Some(Data::Here(f)) => f.seek(to),
        Some(Data::Far(f)) => f.seek(to),
        Some(Data::Locked(f, at)) => {
            let to = match to {
                SeekFrom::Start(n) => Some(n),
                SeekFrom::Current(by) => at.checked_add_signed(by),
                SeekFrom::End(by) => f.size().checked_add_signed(by),
            };
            to.map(|n| { *at = n; n }).ok_or_else(|| std::io::ErrorKind::InvalidInput.into())
        }
        None => return -1,
    };
    at.map_or(-1, |n| n as i64)
}

unsafe extern "C" fn tell(f: *mut Handle) -> i64 {
    moved(f, SeekFrom::Current(0))
}

/// 0, not the new position as the interface's description says: RetroArch does so, and cores rely on it.
unsafe extern "C" fn seek(f: *mut Handle, by: i64, from: c_int) -> i64 {
    let at = match (from, u64::try_from(by)) {
        (0, Ok(at)) => moved(f, SeekFrom::Start(at)),
        (1, _) => moved(f, SeekFrom::Current(by)),
        (2, _) => moved(f, SeekFrom::End(by)),
        _ => -1,
    };
    at.min(0)
}

unsafe extern "C" fn read(f: *mut Handle, to: *mut c_void, n: u64) -> i64 {
    let Some(f) = f.as_mut().filter(|_| !to.is_null()) else { return -1 };
    let to = std::slice::from_raw_parts_mut(to.cast::<u8>(), n as usize);
    let mut got = 0;
    while got < to.len() {
        let more = match &mut f.data {
            Data::Here(f) => f.read(&mut to[got..]),
            Data::Far(f) => f.read(&mut to[got..]),
            Data::Locked(f, at) => f.read_at(*at, &mut to[got..]).inspect(|n| *at += *n as u64),
        };
        match more {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) if got > 0 => break,
            Err(_) => return -1,
        }
    }
    got as i64
}

unsafe extern "C" fn write(f: *mut Handle, from: *const c_void, n: u64) -> i64 {
    match f.as_mut().map(|f| &mut f.data) {
        Some(Data::Here(f)) if !from.is_null() => f.write_all(std::slice::from_raw_parts(from.cast::<u8>(), n as usize)).map_or(-1, |()| n as i64),
        _ => -1,
    }
}

/// Nothing is held back here.
unsafe extern "C" fn flush(f: *mut Handle) -> c_int {
    if f.is_null() { -1 } else { 0 }
}

unsafe extern "C" fn remove(path: *const c_char) -> c_int {
    let Some(path) = path_of(path).filter(|p| stream::find(p).is_none()) else { return -1 };
    done(std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path)))
}

unsafe extern "C" fn rename(from: *const c_char, to: *const c_char) -> c_int {
    let (Some(from), Some(to)) = (path_of(from), path_of(to)) else { return -1 };
    if stream::find(&from).is_some() || stream::find(&to).is_some() { -1 } else { done(std::fs::rename(from, to)) }
}

unsafe extern "C" fn truncate(f: *mut Handle, length: i64) -> i64 {
    match (f.as_ref().map(|f| &f.data), u64::try_from(length)) {
        (Some(Data::Here(f)), Ok(n)) => done(f.set_len(n)) as i64,
        _ => -1,
    }
}

/// What it is, and its size
unsafe fn look(path: *const c_char) -> (c_int, i64) {
    use std::os::unix::fs::FileTypeExt;
    let Some(path) = path_of(path) else { return (0, 0) };
    if let Some(far) = stream::find(&path) {
        return (1, far.size() as i64);
    }
    if let Some(game) = unlock::find(&path) {
        return (1, game.size() as i64);
    }
    let Ok(m) = std::fs::metadata(&path) else { return (0, 0) };
    (1 | if m.is_dir() { 2 } else { 0 } | if m.file_type().is_char_device() { 4 } else { 0 }, m.len() as i64)
}

unsafe extern "C" fn stat(path: *const c_char, size: *mut i32) -> c_int {
    let (is, n) = look(path);
    if let Some(size) = size.as_mut().filter(|_| is != 0) {
        *size = n.min(i32::MAX as i64) as i32;
    }
    is
}

unsafe extern "C" fn stat_64(path: *const c_char, size: *mut i64) -> c_int {
    let (is, n) = look(path);
    if let Some(size) = size.as_mut().filter(|_| is != 0) {
        *size = n;
    }
    is
}

/// -2: it is there already.
unsafe extern "C" fn mkdir(path: *const c_char) -> c_int {
    let Some(path) = path_of(path) else { return -1 };
    match std::fs::create_dir(path) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => -2,
        result => done(result),
    }
}

unsafe extern "C" fn opendir(path: *const c_char, hidden: bool) -> *mut Folder {
    let Some(entries) = path_of(path).and_then(|p| std::fs::read_dir(p).ok()) else { return std::ptr::null_mut() };
    let all: Vec<_> = entries.flatten().filter(|e| hidden || !e.file_name().as_bytes().starts_with(b"."))
        .filter_map(|e| Some((CString::new(e.file_name().as_bytes()).ok()?, e.path().is_dir()))).collect();
    Box::into_raw(Box::new(Folder { all: all.into_iter(), now: None }))
}

unsafe extern "C" fn readdir(f: *mut Folder) -> bool {
    f.as_mut().is_some_and(|f| {
        f.now = f.all.next();
        f.now.is_some()
    })
}

unsafe extern "C" fn dirent_get_name(f: *mut Folder) -> *const c_char {
    f.as_ref().and_then(|f| f.now.as_ref()).map_or(std::ptr::null(), |n| n.0.as_ptr())
}

unsafe extern "C" fn dirent_is_dir(f: *mut Folder) -> bool {
    f.as_ref().and_then(|f| f.now.as_ref()).is_some_and(|n| n.1)
}

unsafe extern "C" fn closedir(f: *mut Folder) -> c_int {
    if f.is_null() {
        return -1;
    }
    drop(Box::from_raw(f));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usual_files() {
        let root = std::env::temp_dir().join(format!("rfe-vfs-{}", std::process::id()));
        let c = |p: &str| CString::new(format!("{}{p}", root.display())).unwrap();
        unsafe {
            assert_eq!((mkdir(c("").as_ptr()), mkdir(c("").as_ptr()), stat(c("").as_ptr(), std::ptr::null_mut())), (0, -2, 3));
            assert!(open(c("/a").as_ptr(), 1, 0).is_null() && open(c("/a").as_ptr(), 7, 0).is_null() && open(c("").as_ptr(), 1, 0).is_null());
            let f = open(c("/a").as_ptr(), 3, 0);
            assert_eq!((write(f, b"hello".as_ptr().cast(), 5), seek(f, -4, 2), tell(f), size(f), flush(f)), (5, 0, 1, 5, 0));
            let mut b = [0u8; 8];
            assert_eq!((read(f, b.as_mut_ptr().cast(), 8), &b[..4], truncate(f, 2), size(f), seek(f, -1, 0)), (4, &b"ello"[..], 0, 2, -1));
            assert_eq!(CStr::from_ptr(get_path(f)), c("/a").as_c_str());
            assert_eq!(close(f), 0);
            // Written to without losing what is there
            let f = open(c("/a").as_ptr(), 6, 0);
            assert_eq!((write(f, b"H".as_ptr().cast(), 1), close(f)), (1, 0));
            assert_eq!(std::fs::read(root.join("a")).unwrap(), b"He");
            let (mut small, mut large) = (0, 0);
            assert_eq!((stat(c("/a").as_ptr(), &mut small), stat_64(c("/a").as_ptr(), &mut large), small, large, stat(c("/b").as_ptr(), &mut small)), (1, 1, 2, 2, 0));
            assert_eq!(rename(c("/a").as_ptr(), c("/.b").as_ptr()), 0);
            let list = |hidden| {
                let f = opendir(c("").as_ptr(), hidden);
                let n = std::iter::from_fn(|| readdir(f).then(|| (CStr::from_ptr(dirent_get_name(f)).to_owned(), dirent_is_dir(f)))).collect::<Vec<_>>();
                closedir(f);
                n
            };
            assert_eq!((list(false), list(true)), (vec![], vec![(c".b".to_owned(), false)]));
            assert_eq!((remove(c("/.b").as_ptr()), remove(c("/.b").as_ptr()), remove(c("").as_ptr())), (0, -1, 0));
        }
        assert!(!root.exists());
        // Only while a disc is streamed
        let _one = stream::tests::ONE.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!offer(&mut Info { version: 1, interface: std::ptr::null() }));
    }
}
