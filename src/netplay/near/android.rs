//! Android's half: Near.java has what only Android's own interfaces can do, and is asked for it again and again.
use super::super::link::{Carrier, Way, PORT};
use super::{network_name, usb, At, Band, Hosting, Joined, Place, Search, NETWORK, PASSPHRASE};
use crate::android::ask_near;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// As long as the user looks at Android's questions
const PATIENCE: Duration = Duration::from_secs(100);

fn failed(what: &str) -> String {
    match what {
        "permission" => t!("Android did not permit it.").into(),
        "old" => t!("Android 10 or newer is needed for this.").into(),
        "none" => t!("This device does not support it.").into(),
        "off" => t!("Wi-Fi is turned off.").into(),
        "host" => t!("The Wi-Fi adapter cannot host.").into(),
        "nobody" => t!("No connection").into(),
        "ended" => t!("The Wi-Fi connection ended.").into(),
        other => other.into(),
    }
}

/// The answer; Err: what is wrong
fn ask(what: &[&str]) -> Result<String, String> {
    let answer = ask_near(what)?;
    match answer.strip_prefix('!') {
        Some(wrong) => Err(failed(wrong)),
        None => Ok(answer),
    }
}

/// Asks this until there is another answer than "wait".
fn wait(what: &[&str]) -> Result<String, String> {
    let since = Instant::now();
    while since.elapsed() < PATIENCE {
        let answer = ask(what)?;
        if answer != "wait" {
            return Ok(answer);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(t!("No connection").into())
}

/// The network that this device has opened or joined
struct Network;

impl Carrier for Network {
    fn problem(&mut self) -> Option<String> {
        ask(&["state"]).err()
    }

    /// Only this one: the network leads nowhere else, and a core may have to be downloaded meanwhile, over mobile data.
    fn lead(&mut self, socket: std::os::fd::RawFd) {
        if let Err(e) = ask(&["lead", &socket.to_string()]) {
            eprintln!("rfe: netplay: {e}");
        }
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        let _ = ask_near(&["leave"]);
    }
}

pub fn host(way: Way, name: &str, band: Band) -> Result<Hosting, String> {
    if way == Way::Usb {
        let hold = usb::Hold::default();
        let (stop, trouble) = (hold.stop.clone(), hold.trouble.clone());
        let (out, given) = channel();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match cable(&stop) {
                    Ok((stream, over)) => {
                        let _ = out.send((stream, usb::there()));
                        // The next one when this has ended
                        while !over.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        let _ = ask_near(&["unplug"]);
                    }
                    Err(e) if !stop.load(Ordering::Relaxed) => {
                        *trouble.lock().unwrap() = Some(e);
                        return;
                    }
                    Err(_) => {}
                }
            }
        });
        return Ok((Some(given), Box::new(hold)));
    }
    wait(&["permit"])?;
    let network = Network;
    let band = match band {
        Band::Auto => "auto",
        Band::Low => "low",
        Band::High => "high",
    };
    ask(&["host", &network_name(name), PASSPHRASE, band])?;
    wait(&["state"])?;
    Ok((None, Box::new(network)))
}

/// A stream through whatever is at the cable, and whether it is over
fn cable(stop: &Arc<AtomicBool>) -> Result<(std::os::fd::OwnedFd, Arc<AtomicBool>), String> {
    use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd};
    // Which devices have already been asked to become an accessory: they leave and come back as one.
    let mut last = Instant::now().checked_sub(PATIENCE).unwrap_or_else(Instant::now);
    while !stop.load(Ordering::Relaxed) {
        let answer = ask(&["usb"])?;
        let words: Vec<&str> = answer.split(' ').collect();
        match words[..] {
            ["accessory", fd] => {
                let file = unsafe { OwnedFd::from_raw_fd(fd.parse().map_err(|_| "?".to_string())?) };
                return usb::as_accessory(file, stop);
            }
            ["device", fd, descriptors] => {
                // Android's object keeps the file, and closes it: this is another one of it.
                let fd = fd.parse().map_err(|_| "?".to_string())?;
                let file = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map_err(|e| e.to_string())?;
                if last.elapsed() > Duration::from_secs(5) || usb::is_accessory(&decode(descriptors)) {
                    last = Instant::now();
                    if let Some(got) = usb::through(file, &decode(descriptors), stop)? {
                        return Ok(got);
                    }
                }
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Err(String::new())
}

/// Base64
fn decode(text: &str) -> Vec<u8> {
    let digit = |c: u8| b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|d| *d == c).map(|n| n as u32);
    let (mut out, mut bits, mut count) = (Vec::new(), 0u32, 0);
    for d in text.bytes().filter_map(digit) {
        (bits, count) = (bits << 6 | d, count + 6);
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

/// Android shows the networks by itself, and which device is at a cable is seen when it is used.
struct There(Place);

impl Search for There {
    fn found(&mut self) -> Result<Vec<Place>, String> {
        Ok(vec![self.0.clone()])
    }
}

pub fn search(way: Way) -> Result<Box<dyn Search>, String> {
    let name = if way == Way::Usb { t!("Connect through the cable") } else { t!("Search for a host...") };
    Ok(Box::new(There(Place { name: name.into(), id: String::new(), hosts: true })))
}

pub fn join(way: Way, _id: &str) -> Result<Joined, String> {
    if way == Way::Usb {
        let hold = usb::Hold::default();
        let (stop, done) = (hold.stop.clone(), Arc::new(AtomicBool::new(false)));
        let connected = done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(PATIENCE);
            if !connected.load(Ordering::Relaxed) {
                stop.store(true, Ordering::Relaxed);
            }
        });
        let (stream, _) = cable(&hold.stop).map_err(|e| if e.is_empty() { t!("The other device did not answer.").into() } else { e })?;
        done.store(true, Ordering::Relaxed);
        return Ok((At::Stream(stream, usb::there()), Box::new(hold)));
    }
    let network = Network;
    ask(&["join", NETWORK, PASSPHRASE])?;
    let answer = wait(&["state"])?;
    let host: IpAddr = answer.strip_prefix("ready ").and_then(|a| a.parse().ok()).ok_or_else(|| t!("No connection").to_string())?;
    Ok((At::Address(SocketAddr::new(host, PORT)), Box::new(network)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64() {
        assert_eq!((super::decode("cmZl"), super::decode("cmY="), super::decode("")), (b"rfe".to_vec(), b"rf".to_vec(), vec![]));
    }
}
