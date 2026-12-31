//! A cable between a computer (or an Android device that can be one for USB) and an Android device. The first asks the
//! second to become its "accessory" (Android's Open Accessory protocol), after which there is a stream in each direction.
//! Android's own half of that is `Near.java`. Here is the other one, through Linux' usbfs, without any library.
use super::super::link::Carrier;
use super::made_up;
#[cfg(not(target_os = "android"))]
use super::{super::link::Given, At, Hosting, Joined, Place, Search};
use std::ffi::c_void;
use std::io::{Error, Read, Write};
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(not(target_os = "android"))]
use std::time::Instant;

/// What an accessory has to be called. `Near.java` looks for the same.
const WORDS: [&str; 6] = ["nstbayless", "ReallyFriendlyEmulator", "Netplay", "1", "", "1"];
/// Both send it first: what comes before it is left over from another session.
pub const MARK: [u8; 16] = *b"\x00rfe-netplay-v1\xFF";
/// Google's number, and those of devices that are accessories (also with adb or sound)
const ACCESSORY: (u16, std::ops::RangeInclusive<u16>) = (0x18D1, 0x2D00..=0x2D05);
/// How long the user of the other device has to allow it
const PATIENCE: Duration = Duration::from_secs(60);
/// The other side reads so much at once.
const MOST: usize = 16384;

#[repr(C)]
struct Control {
    kind: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    timeout: u32,
    data: *mut c_void,
}

#[repr(C)]
struct Bulk {
    endpoint: u32,
    length: u32,
    timeout: u32,
    data: *mut c_void,
}

const fn code(dir: u64, number: u64, size: usize) -> u64 {
    dir << 30 | (size as u64) << 16 | (b'U' as u64) << 8 | number
}

const CONTROL: u64 = code(3, 0, size_of::<Control>());
const BULK: u64 = code(3, 2, size_of::<Bulk>());
const CLAIM: u64 = code(2, 15, 4);
const RESET: u64 = code(0, 20, 0);

fn ioctl<T>(fd: &impl AsRawFd, what: u64, data: *mut T) -> std::io::Result<usize> {
    let n = unsafe { libc::ioctl(fd.as_raw_fd(), what as _, data) };
    if n < 0 { Err(Error::last_os_error()) } else { Ok(n as usize) }
}

fn control(fd: &impl AsRawFd, input: bool, request: u8, index: u16, data: &mut [u8]) -> std::io::Result<usize> {
    let kind = if input { 0xC0 } else { 0x40 };
    ioctl(fd, CONTROL, &mut Control { kind, request, value: 0, index, length: data.len() as u16, timeout: 1000, data: data.as_mut_ptr().cast() })
}

fn bulk(fd: &impl AsRawFd, endpoint: u8, data: &mut [u8]) -> std::io::Result<usize> {
    ioctl(fd, BULK, &mut Bulk { endpoint: endpoint as u32, length: data.len() as u32, timeout: 0, data: data.as_mut_ptr().cast() })
}

/// The interface and its endpoints (in, out) in what a device says about itself: its first that takes and gives in bulk
fn endpoints(mut d: &[u8]) -> Option<(u32, u8, u8, u16)> {
    let (mut interface, mut input, mut output, mut size) = (0, None, None, 512);
    while let [length, kind, ..] = *d {
        let one = d.get(..length as usize).filter(|o| o.len() >= 2)?;
        match kind {
            4 if one.len() >= 9 => (interface, input, output) = (one[2] as u32, None, None),
            5 if one.len() >= 7 && one[3] & 3 == 2 => {
                size = u16::from_le_bytes([one[4], one[5]]).max(8);
                if one[2] & 0x80 != 0 { input = Some(one[2]) } else { output = Some(one[2]) }
            }
            _ => {}
        }
        if let (Some(i), Some(o)) = (input, output) {
            return Some((interface, i, o, size));
        }
        d = &d[length as usize..];
    }
    None
}

/// The device becomes an accessory: it leaves, and comes back as one.
fn ask(fd: &impl AsRawFd) -> Result<(), String> {
    let not = |e: Error| t!("The device does not take part in USB accessory mode: {e}", e);
    let mut version = [0u8; 2];
    if control(fd, true, 51, 0, &mut version).map_err(not)? != 2 || u16::from_le_bytes(version) == 0 {
        return Err(not(Error::from(std::io::ErrorKind::Unsupported)));
    }
    for (i, word) in WORDS.iter().enumerate() {
        control(fd, false, 52, i as u16, &mut [word.as_bytes(), &[0]].concat()).map_err(not)?;
    }
    control(fd, false, 53, 0, &mut []).map(drop).map_err(not)
}

/// Sends so that the other side sees where a transfer ends: it does when one is not a multiple of a packet.
fn pieces(data: &mut [u8], packet: usize) -> impl Iterator<Item = &mut [u8]> {
    let cut = if data.len() % packet == 0 { data.len() - 1 } else { data.len() };
    let (a, b) = data.split_at_mut(cut);
    [a, b].into_iter().filter(|p| !p.is_empty())
}

/// Passes on what comes from an accessory and goes to it. Gives the other end once it has said the first word.
fn carry(device: OwnedFd, descriptors: &[u8], stop: &Arc<AtomicBool>) -> Result<(OwnedFd, Arc<AtomicBool>), String> {
    let said = |e: Error| format!("USB: {e}");
    let (mut interface, input, output, packet) = endpoints(descriptors).ok_or_else(|| said(Error::from(std::io::ErrorKind::Unsupported)))?;
    ioctl(&device, CLAIM, &mut interface).map_err(said)?;
    let device = Arc::new(device);
    // Whoever waits for the device is woken by its reset.
    let ended = Arc::new(AtomicBool::new(false));
    let (watched, asked, done) = (device.clone(), stop.clone(), ended.clone());
    std::thread::spawn(move || {
        while !asked.load(Ordering::Relaxed) && !done.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = ioctl(&*watched, RESET, std::ptr::null_mut::<c_void>());
    });
    let end = {
        let ended = ended.clone();
        move || ended.store(true, Ordering::Relaxed)
    };
    // It takes that when its user has allowed it.
    let mut buffer = vec![0u8; MOST];
    let first = (|| {
        bulk(&*device, output, &mut MARK.clone())?;
        let mut had: Vec<u8> = Vec::new();
        loop {
            let n = bulk(&*device, input, &mut buffer)?;
            had.extend(&buffer[..n]);
            if let Some(at) = had.windows(MARK.len()).position(|w| w == MARK) {
                return Ok(had.split_off(at + MARK.len()));
            }
            let keep = had.len().saturating_sub(MARK.len());
            had.drain(..keep);
        }
    })().map_err(|e| {
        end();
        said(e)
    })?;
    let (ours, theirs) = UnixStream::pair().map_err(said)?;
    let (mut from, mut to) = (ours.try_clone().map_err(said)?, ours);
    let (reader, over) = (device.clone(), end.clone());
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; MOST];
        let mut go = to.write_all(&first).is_ok();
        while go {
            go = bulk(&*reader, input, &mut buffer).is_ok_and(|n| to.write_all(&buffer[..n]).is_ok());
        }
        let _ = to.shutdown(std::net::Shutdown::Both);
        over();
    });
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; MOST - 1];
        while let Ok(n @ 1..) = from.read(&mut buffer) {
            if !pieces(&mut buffer[..n], packet as usize).all(|p| bulk(&*device, output, p).is_ok()) {
                break;
            }
        }
        let _ = from.shutdown(std::net::Shutdown::Both);
        end();
    });
    Ok((theirs.into(), ended))
}

#[derive(Default)]
pub struct Hold {
    pub stop: Arc<AtomicBool>,
    pub trouble: Arc<Mutex<Option<String>>>,
}

impl Carrier for Hold {
    fn problem(&mut self) -> Option<String> {
        self.trouble.lock().unwrap().take()
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn there() -> SocketAddr {
    made_up(0x7573, 1)
}

/// Computer side: finds the device at a cable, and makes it an accessory.
#[cfg(not(target_os = "android"))]
mod cable {
    use super::*;
    use std::path::{Path, PathBuf};

    pub struct Device {
        pub name: String,
        /// In /sys, which stays the same when it becomes an accessory
        pub path: PathBuf,
        pub is_accessory: bool,
    }

    fn word(path: &Path, name: &str) -> String {
        std::fs::read_to_string(path.join(name)).unwrap_or_default().trim().to_string()
    }

    fn number(path: &Path, name: &str) -> u16 {
        u16::from_str_radix(&word(path, name), 16).unwrap_or(0)
    }

    fn look(path: &Path) -> Option<Device> {
        let is_accessory = number(path, "idVendor") == ACCESSORY.0 && ACCESSORY.1.contains(&number(path, "idProduct"));
        // Android devices offer one of these: files (MTP, PTP), or adb. Others are not asked, as they may not bear it.
        let offers = |i: &Path| match (number(i, "bInterfaceClass"), number(i, "bInterfaceSubClass"), number(i, "bInterfaceProtocol")) {
            (6, 1, 1) | (0xFF, 0x42, 1) => true,
            (0xFF, 0xFF, 0) => word(i, "interface").contains("MTP"),
            _ => false,
        };
        let is_android = is_accessory || std::fs::read_dir(path).ok()?.flatten().any(|e| offers(&e.path()));
        let name = [word(path, "manufacturer"), word(path, "product")].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        is_android.then(|| Device { name: if name.is_empty() { "Android".into() } else { name }, path: path.into(), is_accessory })
    }

    pub fn devices() -> Vec<Device> {
        let mut all: Vec<PathBuf> = std::fs::read_dir("/sys/bus/usb/devices").into_iter().flatten().flatten().map(|e| e.path()).collect();
        all.sort();
        all.iter().filter_map(|p| look(p)).collect()
    }

    fn open(path: &Path) -> Result<(OwnedFd, Vec<u8>), String> {
        let number = |name| word(path, name).parse::<u16>().unwrap_or(0);
        let file = format!("/dev/bus/usb/{:03}/{:03}", number("busnum"), number("devnum"));
        let mut f = std::fs::File::options().read(true).write(true).open(&file).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => t!("No permission to use {file}. A udev rule for Android devices is needed (package android-udev or similar).", file),
            _ => format!("{file}: {e}"),
        })?;
        let mut descriptors = Vec::new();
        f.read_to_end(&mut descriptors).map_err(|e| format!("{file}: {e}"))?;
        Ok((f.into(), descriptors))
    }

    /// `path`: that of a `Device`. Returns when the other side's user has allowed it.
    pub fn connect(path: &Path, stop: &Arc<AtomicBool>) -> Result<OwnedFd, String> {
        let gone = || t!("No USB device").to_string();
        if !look(path).ok_or_else(gone)?.is_accessory {
            ask(&open(path)?.0)?;
        }
        let since = Instant::now();
        let mut last = gone();
        while since.elapsed() < Duration::from_secs(10) && !stop.load(Ordering::Relaxed) {
            if look(path).is_some_and(|d| d.is_accessory) {
                // The system needs a moment to let the user have it.
                match open(path) {
                    Ok((file, descriptors)) => return carry(file, &descriptors, stop).map(|c| c.0),
                    Err(e) => last = e,
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(last)
    }
}

#[cfg(not(target_os = "android"))]
pub fn host() -> Result<Hosting, String> {
    let (out, given) = channel::<(OwnedFd, SocketAddr)>();
    let given: Given = given;
    let hold = Hold { stop: Default::default(), trouble: Default::default() };
    let (stop, trouble) = (hold.stop.clone(), hold.trouble.clone());
    std::thread::spawn(move || {
        // Each that is plugged in is asked once, and again when it was away.
        let mut asked: Vec<std::path::PathBuf> = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            let here = cable::devices();
            asked.retain(|p| here.iter().any(|d| d.path == *p));
            if let Some(d) = here.iter().find(|d| !asked.contains(&d.path)) {
                asked.push(d.path.clone());
                match cable::connect(&d.path, &stop) {
                    Ok(stream) => drop(out.send((stream, there()))),
                    Err(_) if stop.load(Ordering::Relaxed) => {}
                    // Another device may still do.
                    Err(e) if here.len() > 1 => eprintln!("netplay: {}: {e}", d.name),
                    Err(e) => *trouble.lock().unwrap() = Some(e),
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    Ok((Some(given), Box::new(hold)))
}

#[cfg(not(target_os = "android"))]
pub fn search() -> Result<Box<dyn Search>, String> {
    struct Looking;
    impl Search for Looking {
        fn found(&mut self) -> Result<Vec<Place>, String> {
            Ok(cable::devices().into_iter().map(|d| Place { name: d.name, id: d.path.to_string_lossy().into_owned(), hosts: false }).collect())
        }
    }
    Ok(Box::new(Looking))
}

#[cfg(not(target_os = "android"))]
pub fn join(id: &str) -> Result<Joined, String> {
    let hold = Hold { stop: Default::default(), trouble: Default::default() };
    // The other side's user may never allow it.
    let (stop, done) = (hold.stop.clone(), Arc::new(AtomicBool::new(false)));
    let connected = done.clone();
    std::thread::spawn(move || {
        std::thread::sleep(PATIENCE);
        if !connected.load(Ordering::Relaxed) {
            stop.store(true, Ordering::Relaxed);
        }
    });
    let stream = cable::connect(id.as_ref(), &hold.stop).map_err(|e| if hold.stop.load(Ordering::Relaxed) { t!("The other device did not answer.").into() } else { e })?;
    done.store(true, Ordering::Relaxed);
    Ok((At::Stream(stream, there()), Box::new(hold)))
}

/// For Android, which opens devices by itself: `device` is one that it opened. None: it was asked to become an accessory,
/// and is to be opened again when it comes back.
#[cfg(target_os = "android")]
pub fn through(device: OwnedFd, descriptors: &[u8], stop: &Arc<AtomicBool>) -> Result<Option<(OwnedFd, Arc<AtomicBool>)>, String> {
    if is_accessory(descriptors) {
        return carry(device, descriptors, stop).map(Some);
    }
    ask(&device).map(|_| None)
}

#[cfg(target_os = "android")]
pub fn is_accessory(descriptors: &[u8]) -> bool {
    let number = |at: usize| descriptors.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    number(8) == ACCESSORY.0 && ACCESSORY.1.contains(&number(10))
}

/// The accessory's side: `file` is Android's, which gives a transfer for each read. It waits for the first word of the
/// other, and answers it.
#[cfg(any(target_os = "android", test))]
pub fn as_accessory(file: OwnedFd, stop: &Arc<AtomicBool>) -> Result<(OwnedFd, Arc<AtomicBool>), String> {
    let said = |e: Error| format!("USB: {e}");
    let (mut reader, ended) = (std::fs::File::from(file), Arc::new(AtomicBool::new(false)));
    let mut writer = reader.try_clone().map_err(said)?;
    let (ours, theirs) = UnixStream::pair().map_err(said)?;
    let (mut from, mut to) = (ours.try_clone().map_err(said)?, ours);
    // A read that waits for the cable cannot be ended from here: the first word comes through a thread.
    let (out, first) = channel();
    let over = ended.clone();
    std::thread::spawn(move || {
        let (mut buffer, mut had, mut met) = (vec![0u8; MOST], Vec::new(), false);
        while let Ok(n @ 1..) = reader.read(&mut buffer) {
            if met {
                if to.write_all(&buffer[..n]).is_err() {
                    break;
                }
                continue;
            }
            had.extend(&buffer[..n]);
            if let Some(at) = had.windows(MARK.len()).position(|w| w == MARK) {
                met = to.write_all(&had[at + MARK.len()..]).is_ok() && out.send(()).is_ok();
                if !met {
                    break;
                }
            }
            let keep = had.len().saturating_sub(MARK.len());
            had.drain(..keep);
        }
        // First: who sees that the stream is at its end asks for this then.
        over.store(true, Ordering::Release);
        let _ = to.shutdown(std::net::Shutdown::Both);
    });
    loop {
        match first.recv_timeout(Duration::from_millis(200)) {
            Ok(()) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !stop.load(Ordering::Relaxed) => {}
            _ => return Err(t!("The other device did not answer.").into()),
        }
    }
    writer.write_all(&MARK).map_err(said)?;
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; MOST - 1];
        while let Ok(n @ 1..) = from.read(&mut buffer) {
            if !pieces(&mut buffer[..n], 512).all(|p| writer.write_all(p).is_ok()) {
                break;
            }
        }
        let _ = from.shutdown(std::net::Shutdown::Both);
    });
    Ok((theirs.into(), ended))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_the_kernel() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!((CONTROL, BULK, CLAIM, RESET), (0xC018_5500, 0xC018_5502, 0x8004_550F, 0x5514));
    }

    #[test]
    fn finds_endpoints() {
        let device = [18, 1, 0, 2, 0, 0, 0, 64, 0xD1, 0x18, 0, 0x2D, 0, 0, 1, 2, 3, 1];
        let config = [9, 2, 32, 0, 1, 1, 0, 0x80, 50];
        let interface = [9, 4, 1, 0, 2, 0xFF, 0xFF, 0, 0];
        let (input, output) = ([7, 5, 0x81, 2, 0, 2, 0], [7, 5, 0x02, 2, 0, 2, 0]);
        let all = [&device[..], &config, &interface, &input, &output].concat();
        assert_eq!(endpoints(&all), Some((1, 0x81, 0x02, 512)));
        assert_eq!(endpoints(&all[..all.len() - 7]), None);
        assert_eq!((endpoints(&[0, 0, 0]), endpoints(&[9, 4])), (None, None));
    }

    #[test]
    fn an_accessory_answers() {
        // The far end of the cable is a socket here.
        let (mut far, near) = UnixStream::pair().unwrap();
        far.write_all(b"old rubbish").unwrap();
        far.write_all(&MARK).unwrap();
        far.write_all(b"hello").unwrap();
        let (stream, ended) = as_accessory(near.into(), &Default::default()).unwrap();
        let mut stream = UnixStream::from(stream);
        let mut five = [0; 5];
        stream.read_exact(&mut five).unwrap();
        assert_eq!(&five, b"hello");
        stream.write_all(b"yes").unwrap();
        let mut all = [0; 19];
        far.read_exact(&mut all).unwrap();
        assert_eq!((&all[..16], &all[16..]), (&MARK[..], &b"yes"[..]));
        drop(far);
        assert_eq!(stream.read(&mut five).unwrap(), 0);
        assert!(ended.load(Ordering::Relaxed));
        let (far, near) = UnixStream::pair().unwrap();
        drop(far);
        assert!(as_accessory(near.into(), &Default::default()).is_err());
    }

    /// The accessory can be the one that hosts the game.
    #[test]
    fn an_accessory_hosts() {
        use super::super::super::{link::Link, wire::Medium};
        let (far, near) = UnixStream::pair().unwrap();
        // What `carry` does at the other end
        let computer = std::thread::spawn(move || {
            let mut far = far;
            far.write_all(&MARK).unwrap();
            far.read_exact(&mut [0; 16]).unwrap();
            far
        });
        let (stream, _ended) = as_accessory(near.into(), &Default::default()).unwrap();
        let (out, given) = channel();
        out.send((stream, there())).unwrap();
        let mut host = Link::host_given(Medium::Usb, given);
        let mut guest = Link::join_given(Medium::Usb, computer.join().unwrap().into(), there(), b"hello".to_vec()).unwrap();
        let since = std::time::Instant::now();
        let mut knocked = None;
        while knocked.is_none() && since.elapsed() < Duration::from_secs(5) {
            guest.receive();
            knocked = host.receive().into_iter().next();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(matches!(&knocked, Some(super::super::super::link::Incoming::Knock(_, says)) if says == b"hello"));
    }

    #[test]
    fn transfers_end() {
        let sizes = |n: usize| pieces(&mut vec![0; n], 512).map(|p| p.len()).collect::<Vec<_>>();
        assert_eq!((sizes(1), sizes(512), sizes(1000), sizes(1024)), (vec![1], vec![511, 1], vec![1000], vec![1023, 1]));
    }
}
