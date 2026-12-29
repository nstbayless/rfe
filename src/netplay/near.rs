//! Connections without a network that is there already: Wi-Fi Direct and USB. What the system has for them is in
//! the modules below; all of them give streams (`At::Stream`), or an address in a network that they have set up.
//! Everything here may take a while, so it is called from threads.
use super::link::{Carrier, Given, Link, Way, PORT};
use super::wire::Medium;
use std::net::{Ipv6Addr, SocketAddr};
use std::os::fd::OwnedFd;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as system;
#[cfg(not(target_os = "android"))]
mod linux;
#[cfg(not(target_os = "android"))]
use linux as system;
#[cfg(not(target_os = "android"))]
mod network;
mod usb;

/// The hosts' networks are called this and the host's name. The first nine letters are as Wi-Fi Direct wants them.
pub const NETWORK: &str = "DIRECT-rf-";
/// The user is not asked for one, and everybody with rfe may knock: the host sees who comes, and can kick them. So this is no secret.
pub const PASSPHRASE: &str = "ReallyFriendlyEmulator";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Band {
    #[default]
    Auto,
    Low,
    High,
}

impl Band {
    pub fn next(self, up: bool) -> Band {
        match (self, up) {
            (Band::Auto, true) | (Band::High, false) => Band::Low,
            (Band::Low, true) | (Band::Auto, false) => Band::High,
            _ => Band::Auto,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Band::Auto => t!("Auto"),
            Band::Low => t!("2.4 GHz"),
            Band::High => t!("5 GHz"),
        }
    }
}

/// A device that may be a host
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub name: String,
    /// What the system calls it
    pub id: String,
    /// Is it known to host a game?
    pub hosts: bool,
}

pub enum At {
    Stream(OwnedFd, SocketAddr),
    Address(SocketAddr),
}

/// Looks for hosts until it is dropped.
pub trait Search: Send {
    /// Those that are there now
    fn found(&mut self) -> Result<Vec<Place>, String>;
}

/// Something that has an address of 48 bits, or none that says anything. Kicked players are known by it.
fn made_up(kind: u16, number: u64) -> SocketAddr {
    let [a, b, c, d] = [48, 32, 16, 0].map(|n| (number >> n) as u16);
    SocketAddr::new(Ipv6Addr::new(0xFD58, kind, 0, 0, a, b, c, d).into(), 1)
}

/// The network of a host with this name
fn network_name(user: &str) -> String {
    let mut name = NETWORK.to_string();
    for c in user.chars() {
        if name.len() + c.len_utf8() > 32 {
            break;
        }
        name.push(c);
    }
    name
}

/// Waits for others in one of these ways. `name`: the user's
pub fn host(way: Way, name: &str, band: Band) -> Result<Link, String> {
    let (given, carrier) = system::host(way, name, band)?;
    let link = match given {
        Some(given) => Link::host_given(Medium::Usb, given),
        None => Link::host(false, PORT).map_err(|e| t!("Port {port}: {e}", port = PORT, e))?,
    };
    Ok(link.carried_by(carrier))
}

pub fn search(way: Way) -> Result<Box<dyn Search>, String> {
    system::search(way)
}

pub fn join(way: Way, id: &str, hello: Vec<u8>) -> Result<Link, String> {
    let (at, carrier) = system::join(way, id)?;
    let link = match at {
        At::Stream(stream, from) => Link::join_given(Medium::Usb, stream, from, hello),
        At::Address(at) => Link::join(false, at, hello),
    };
    Ok(link.map_err(|e| e.to_string())?.carried_by(carrier))
}

type Hosting = (Option<Given>, Box<dyn Carrier>);
type Joined = (At, Box<dyn Carrier>);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(network_name("Ann"), "DIRECT-rf-Ann");
        assert_eq!(network_name("ééééééééééééééé"), format!("DIRECT-rf-{}", "é".repeat(11)));
        assert!(made_up(1, 5) != made_up(1, 6) && made_up(1, 5) != made_up(2, 5));
        assert_eq!([Band::Auto.next(true), Band::Low.next(true), Band::High.next(true), Band::Auto.next(false)], [Band::Low, Band::High, Band::Auto, Band::High]);
    }

    /// `RFE_NEAR="wifi host"` or `"usb join"`, for trying the real thing: one of two devices, which play ping-pong.
    #[test]
    #[ignore]
    fn near() {
        use super::super::link::{single, Incoming, FREE};
        use std::time::{Duration, Instant};
        let what = std::env::var("RFE_NEAR").unwrap();
        let (way, role) = what.split_once(' ').unwrap();
        let way = if way == "usb" { Way::Usb } else { Way::WifiDirect };
        let begun = Instant::now();
        let is_host = role == "host";
        let mut link = if is_host { host(way, "Ann", Band::Auto).unwrap() } else if role == "accessory" {
            // This process was given the other end, which something passes on to a real or imitated cable.
            use std::os::fd::FromRawFd;
            let file = unsafe { OwnedFd::from_raw_fd(std::env::var("RFE_FILE").unwrap().parse().unwrap()) };
            Link::join_given(Medium::Usb, usb::as_accessory(file, &Default::default()).unwrap().0, usb::there(), b"hi".to_vec()).unwrap()
        } else {
            let mut search = search(way).unwrap();
            let place = loop {
                let all = search.found().unwrap();
                if let Some(p) = all.iter().find(|p| p.hosts || way == Way::Usb) { break p.clone() }
                assert!(begun.elapsed() < Duration::from_secs(40), "nobody: {all:?}");
                std::thread::sleep(Duration::from_millis(100));
            };
            println!("found {place:?} after {:?}", begun.elapsed());
            drop(search);
            join(way, &place.id, b"hi".to_vec()).unwrap()
        };
        println!("{role} is ready after {:?}", begun.elapsed());
        let (mut other, mut sent, mut bytes, mut since) = (None, Instant::now(), 0, Instant::now());
        while begun.elapsed() < Duration::from_secs(90) {
            assert_eq!(link.problem(), None);
            for i in link.receive() {
                match i {
                    Incoming::Knock(from, says) => {
                        assert_eq!(says, b"hi");
                        println!("{from} knocks");
                        link.accept(from, 1, b"yes");
                        link.send_sure(1, FREE, vec![7; 300_000]);
                        other = Some(1);
                    }
                    Incoming::Welcome(..) => (other, since) = (Some(0), Instant::now()),
                    Incoming::Message(_, m) if m.parts[0].data.len() > 1000 => {
                        bytes = m.parts[0].data.len();
                        println!("{bytes} bytes in {:?}", since.elapsed());
                        since = Instant::now();
                    }
                    Incoming::Message(id, m) if is_host => link.send(id, &m),
                    Incoming::Gone(_) => {
                        println!("gone; ping {:?}", other.and_then(|o| link.ping(o)));
                        return assert!(is_host);
                    }
                    _ => {}
                }
            }
            if let Some(to) = other.filter(|_| !is_host && sent.elapsed() > Duration::from_millis(16)) {
                sent = Instant::now();
                link.send(to, &single(FREE, vec![1; 40]));
                if bytes > 0 && since.elapsed() > Duration::from_secs(8) {
                    println!("ping {:?}", link.ping(0));
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("nothing came of it");
    }
}
