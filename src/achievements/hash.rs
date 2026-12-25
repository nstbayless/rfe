//! What RetroAchievements knows a game by. rcheevos works that out; it is only given what it
//! cannot read itself: games in archives, and discs as CHD, CCD, or in GameCube and Wii formats.
use super::ffi::*;
use gamechecker::readers::{self, Disc, Track, TrackKind};
use gamechecker::systems;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// RetroAchievements' number for a system
pub fn console(system: &str, file: &Path) -> Option<u32> {
    let disc = ["cue", "chd", "ccd", "iso", "m3u", "toc"].contains(&extension(file).as_str());
    Some(match system {
        "megadrive" => 1, "n64" => 2, "snes" => 3, "gb" => 4, "gba" => 5, "nes" => 7,
        "pce" if disc => 76,
        "pce" => 8, "segacd" => 9, "32x" => 10, "sms" => 11, "psx" => 12, "lynx" => 13, "ngp" => 14, "gg" => 15, "gc" => 16,
        "jaguar" => 17, "nds" => 18, "wii" => 19, "ps2" => 21, "xbox" => 22, "pokemini" => 24, "a2600" => 25, "arcade" => 27, "vb" => 28,
        "sg1000" => 33, "saturn" => 39, "dreamcast" => 40, "psp" => 41, "3do" => 43, "a7800" => 51, "ws" => 53, "3ds" => 62, "fds" => 81,
        _ => return None,
    })
}

fn extension(file: &Path) -> String {
    readers::ext_of(&file.to_string_lossy())
}

/// The first disc of a playlist
fn first_of(list: &Path) -> Option<PathBuf> {
    let text = String::from_utf8_lossy(&std::fs::read(list).ok()?).into_owned();
    let name = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))?;
    Some(readers::resolve_ci(list.parent().unwrap_or(Path::new("")), name))
}

/// What is larger in an archive is no cartridge, and discs are not looked for there.
const CARTRIDGE: u64 = 1 << 30;

/// The game in an archive: its name, and what is in it
fn unpacked(archive: &Path, system: &str) -> Option<(String, Vec<u8>)> {
    let entries = readers::archive_entries(archive)?;
    let is_it = |e: &readers::Entry| systems::by_file(&e.name, &mut |n| e.read(n)).0.as_deref() == Some(system);
    let entry = entries.iter().filter(|e| e.size <= CARTRIDGE).filter(|e| is_it(e)).max_by_key(|e| e.size)?;
    let mut data = Vec::with_capacity(entry.size as usize);
    entry.stream(&mut |part| data.extend_from_slice(part)).ok()?;
    Some((entry.name.clone(), data))
}

/// None: the game has none, or its file is damaged.
pub fn of(system: &str, file: &Path) -> Option<String> {
    let playlist = (extension(file) == "m3u").then(|| first_of(file)).flatten();
    let file = playlist.as_deref().unwrap_or(file);
    let console = console(system, file)?;
    if system != "arcade" && ["zip", "7z"].contains(&extension(file).as_str()) {
        let (name, data) = unpacked(file, system)?;
        return generate(console, Path::new(&name), &data, false);
    }
    generate(console, file, &[], ["chd", "ccd"].contains(&extension(file).as_str()))
}

/// `data`: empty if it is to be read from the file. `ours`: the disc is read by gamechecker.
fn generate(console: u32, file: &Path, data: &[u8], ours: bool) -> Option<String> {
    let path = CString::new(file.as_os_str().as_bytes()).ok()?;
    let mut hash = [0 as c_char; 33];
    unsafe {
        let mut iterator: rc_hash_iterator_t = std::mem::zeroed();
        let start = if data.is_empty() { std::ptr::null() } else { data.as_ptr() };
        rc_hash_initialize_iterator(&mut iterator, path.as_ptr(), start, data.len());
        if ours {
            iterator.callbacks.cdreader = rc_hash_cdreader_t {
                open_track: Some(open_track), read_sector: Some(read_sector), close_track: Some(close_track), first_track_sector: Some(first_sector), open_track_iterator: None,
            };
        }
        if matches!(console, 16 | 19) && !["iso", "gcm", "wad"].contains(&extension(file).as_str()) {
            iterator.callbacks.filereader = rc_hash_filereader_t { open: Some(open_nod), seek: Some(seek_nod), tell: Some(tell_nod), read: Some(read_nod), close: Some(close_nod) };
        }
        if iterator.callbacks.filereader.open.is_none() && crate::stream::is_active() {
            iterator.callbacks.filereader = rc_hash_filereader_t { open: Some(open_far), seek: Some(seek_far), tell: Some(tell_far), read: Some(read_far), close: Some(close_far) };
        }
        let made = rc_hash_generate(hash.as_mut_ptr(), console, &iterator);
        rc_hash_destroy_iterator(&mut iterator);
        (made != 0).then(|| CStr::from_ptr(hash.as_ptr()).to_string_lossy().into_owned())
    }
}

struct Opened {
    track: Track,
    /// Its address on the disc
    first: i64,
}

/// Where the sectors of a track start: after what comes before its index 1
fn address(disc: &Disc, n: usize) -> Option<i64> {
    let track = &disc.tracks[n];
    let stored = track.start.saturating_sub(track.file_start) / track.stride.max(1);
    let first = |t: &Track| Some(t.lba? + t.pregap as i64);
    let mut at = first(track)? + stored as i64;
    // The dense part of a GD-ROM always starts there, whatever is missing before.
    if let Some(dense) = disc.main.filter(|m| n >= *m) {
        at += 45000 - first(&disc.tracks[dense])?;
    }
    Some(at)
}

unsafe extern "C" fn open_track(path: *const c_char, which: u32) -> *mut c_void {
    let path = Path::new(std::ffi::OsStr::from_bytes(CStr::from_ptr(path).to_bytes()));
    let open = || {
        let mut disc = readers::open_disc_from(path, &crate::stream::place)?;
        let n = match which {
            track::FIRST_DATA => disc.tracks.iter().position(|t| t.kind == TrackKind::Data)?,
            track::LAST => disc.tracks.len().checked_sub(1)?,
            track::LARGEST => (0..disc.tracks.len()).max_by_key(|i| disc.tracks[*i].frames)?,
            track::SECOND_SESSION => return None,
            n => (n as usize).checked_sub(1).filter(|i| *i < disc.tracks.len())?,
        };
        let first = address(&disc, n)?;
        Some(Opened { track: disc.tracks.swap_remove(n), first })
    };
    open().map_or(std::ptr::null_mut(), |t| Box::into_raw(Box::new(t)).cast())
}

unsafe extern "C" fn read_sector(track: *mut c_void, sector: u32, buffer: *mut c_void, size: usize) -> usize {
    let opened = &*track.cast::<Opened>();
    let Ok(at) = u64::try_from(sector as i64 - opened.first) else { return 0 };
    let data = opened.track.sectors(at, size.div_ceil(2048) as u64);
    let n = data.len().min(size);
    std::ptr::copy_nonoverlapping(data.as_ptr(), buffer.cast(), n);
    n
}

unsafe extern "C" fn first_sector(track: *mut c_void) -> u32 {
    (*track.cast::<Opened>()).first as u32
}

unsafe extern "C" fn close_track(track: *mut c_void) {
    drop(Box::from_raw(track.cast::<Opened>()));
}

unsafe extern "C" fn open_nod(path: *const c_char) -> *mut c_void {
    let path = Path::new(std::ffi::OsStr::from_bytes(CStr::from_ptr(path).to_bytes()));
    let options = nod::OpenOptions { rebuild_encryption: true, validate_hashes: false };
    let disc = match crate::stream::find(path) {
        Some(far) => nod::Disc::new_stream_with_options(Box::new(far), &options),
        None => nod::Disc::new_with_options(path, &options),
    };
    disc.map_or(std::ptr::null_mut(), |d| Box::into_raw(Box::new(d)).cast())
}

unsafe extern "C" fn seek_nod(disc: *mut c_void, offset: i64, origin: c_int) {
    let to = match origin {
        libc::SEEK_CUR => SeekFrom::Current(offset),
        libc::SEEK_END => SeekFrom::End(offset),
        _ => SeekFrom::Start(offset.max(0) as u64),
    };
    let _ = (*disc.cast::<nod::Disc>()).seek(to);
}

unsafe extern "C" fn tell_nod(disc: *mut c_void) -> i64 {
    (*disc.cast::<nod::Disc>()).stream_position().map_or(-1, |p| p as i64)
}

unsafe extern "C" fn read_nod(disc: *mut c_void, buffer: *mut c_void, size: usize) -> usize {
    std::ptr::write_bytes(buffer.cast::<u8>(), 0, size);
    let (disc, buffer) = (&mut *disc.cast::<nod::Disc>(), std::slice::from_raw_parts_mut(buffer.cast::<u8>(), size));
    let mut done = 0;
    while done < size {
        match disc.read(&mut buffer[done..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => done += n,
        }
    }
    done
}

unsafe extern "C" fn close_nod(disc: *mut c_void) {
    drop(Box::from_raw(disc.cast::<nod::Disc>()));
}

trait Both: Read + Seek {}
impl<T: Read + Seek> Both for T {}

/// Files of a disc that is streamed, and those beside it
unsafe extern "C" fn open_far(path: *const c_char) -> *mut c_void {
    let path = Path::new(std::ffi::OsStr::from_bytes(CStr::from_ptr(path).to_bytes()));
    let file: Option<Box<dyn Both>> = match crate::stream::find(path) {
        Some(far) => Some(Box::new(std::io::BufReader::new(far))),
        None => std::fs::File::open(path).ok().map(|f| Box::new(f) as _),
    };
    file.map_or(std::ptr::null_mut(), |f| Box::into_raw(Box::new(f)).cast())
}

unsafe extern "C" fn seek_far(file: *mut c_void, offset: i64, origin: c_int) {
    let to = match origin {
        libc::SEEK_CUR => SeekFrom::Current(offset),
        libc::SEEK_END => SeekFrom::End(offset),
        _ => SeekFrom::Start(offset.max(0) as u64),
    };
    let _ = (*file.cast::<Box<dyn Both>>()).seek(to);
}

unsafe extern "C" fn tell_far(file: *mut c_void) -> i64 {
    (*file.cast::<Box<dyn Both>>()).stream_position().map_or(-1, |p| p as i64)
}

unsafe extern "C" fn read_far(file: *mut c_void, buffer: *mut c_void, size: usize) -> usize {
    let mut data = Vec::with_capacity(size);
    let _ = (&mut *file.cast::<Box<dyn Both>>()).take(size as u64).read_to_end(&mut data);
    std::ptr::copy_nonoverlapping(data.as_ptr(), buffer.cast(), data.len());
    data.len()
}

unsafe extern "C" fn close_far(file: *mut c_void) {
    drop(Box::from_raw(file.cast::<Box<dyn Both>>()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rfe-hash-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn cartridges() {
        let at = folder("carts");
        // Without its header: 16 KiB of ones
        let mut rom = b"NES\x1a\x01\x00\0\0\0\0\0\0\0\0\0\0".to_vec();
        rom.resize(16 + 0x4000, 1);
        std::fs::write(at.join("a.nes"), &rom).unwrap();
        let hash = of("nes", &at.join("a.nes")).unwrap();
        assert_eq!(hash, gamechecker::hashing::hex(&gamechecker::hashing::of_bytes("", &rom[16..]).md5));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(at.join("a.zip")).unwrap());
        for (name, data) in [("readme.txt", &b"hello"[..]), ("b.nes", &rom)] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        assert_eq!(of("nes", &at.join("a.zip")), Some(hash));
        // That of its name
        assert_eq!(of("arcade", &at.join("a.zip")), Some(gamechecker::hashing::hex(&gamechecker::hashing::of_bytes("", b"a").md5)));
        assert_eq!(of("nes", &at.join("gone.nes")), None);
        std::fs::remove_dir_all(at).unwrap();
    }

    /// Both readers must see the same disc.
    #[test]
    fn discs() {
        let at = folder("discs");
        let mut data = Vec::new();
        let sector = |n: usize, text: &[u8]| {
            let mut s = b"\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\0\0\0\0\x01".to_vec();
            s.extend(text);
            s.resize(2352, n as u8);
            s
        };
        // Sound, then a data track with 5 sectors before its index 1
        data.resize(2352 * 20, 0u8);
        for n in 0..5 {
            data.extend(sector(n, b""));
        }
        let mut boot = vec![0u8; 128];
        boot[2] = 4; // what is hashed: from sector 4,
        boot[3] = 3; // three of them
        boot[32..55].copy_from_slice(b"PC Engine CD-ROM SYSTEM");
        boot[106..110].copy_from_slice(b"GAME");
        for n in 0..12 {
            data.extend(sector(n, if n == 1 { &boot } else { b"" }));
        }
        std::fs::write(at.join("a.bin"), &data).unwrap();
        let cue = "FILE \"a.bin\" BINARY\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  TRACK 02 MODE1/2352\n    INDEX 00 00:00:20\n    INDEX 01 00:00:25\n";
        std::fs::write(at.join("a.cue"), cue).unwrap();
        std::fs::write(at.join("a.m3u"), "# discs\n\nA.CUE\n").unwrap();
        let theirs = of("pce", &at.join("a.cue"));
        assert!(theirs.is_some());
        assert_eq!(generate(76, &at.join("a.cue"), &[], true), theirs);
        assert_eq!(of("pce", &at.join("a.m3u")), theirs);
        std::fs::remove_dir_all(at).unwrap();
    }
}
