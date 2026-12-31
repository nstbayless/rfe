//! Finds hosts: asks everybody in the networks that this device is in (IPv4 broadcast, and IPv6 without any addresses given
//! out, which also does between two devices with only a cable), and each computer of the user's tailnet. Hosts answer if
//! they want to be found. This goes over UDP, also for sessions over TCP, as that cannot ask everybody.
use super::link::{single, LOBBY, PORT, QUERY};
use super::wire::{Medium, Message};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// How often it asks
const AGAIN: Duration = Duration::from_millis(1500);
/// Who has not answered for so long is not there any more.
const GONE: Duration = Duration::from_secs(6);

/// To be raised with every change after which different versions would not understand each other, or their games would drift
/// apart: to what is sent, or to what all devices have to do alike
pub const PROTOCOL: u64 = 8;

/// What a host says about its lobby
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    /// It may be found at several addresses.
    pub lobby: u64,
    pub host: String,
    /// Empty: none is chosen yet.
    pub game: String,
    pub players: usize,
    pub tcp: bool,
    pub port: u16,
    pub protocol: u64,
}

impl Notice {
    /// The answer to `question`
    pub fn answer(&self, question: &[u8]) -> Vec<u8> {
        let words = json!({ "lobby": self.lobby, "host": self.host, "game": self.game, "players": self.players, "tcp": self.tcp, "port": self.port, "protocol": self.protocol });
        [&question[..question.len().min(8)], words.to_string().as_bytes()].concat()
    }

    fn read(data: &[u8]) -> Option<Notice> {
        let v: Value = serde_json::from_slice(data).ok()?;
        Some(Notice {
            lobby: v["lobby"].as_u64()?, host: super::identity::cleaned(v["host"].as_str()?)?, game: v["game"].as_str()?.chars().filter(|c| !c.is_control()).take(120).collect(),
            players: v["players"].as_u64()? as usize, tcp: v["tcp"].as_bool()?, port: u16::try_from(v["port"].as_u64()?).ok()?, protocol: v["protocol"].as_u64()?,
        })
    }
}

/// The answer to what came in, if that is a question
pub fn answer(data: &[u8], notice: &dyn Fn() -> Notice) -> Option<Vec<u8>> {
    let (message, _) = Message::decode(data, Medium::Udp { key: 0 }).ok().flatten()?;
    let question = message.parts.into_iter().next().filter(|p| p.kind == QUERY)?;
    single(LOBBY, notice().answer(&question.data)).encode(Medium::Udp { key: 0 })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub notice: Notice,
    pub at: SocketAddr,
    pub tailscale: bool,
}

pub struct Finder {
    sockets: Vec<UdpSocket>,
    /// Those that answer have to repeat it.
    question: [u8; 8],
    tailnet: Vec<IpAddr>,
    asking: Option<Receiver<Vec<IpAddr>>>,
    asked: Option<Instant>,
    found: Vec<(Found, Instant)>,
    since: Instant,
    /// Where hosts listen
    port: u16,
}

impl Finder {
    pub fn new() -> Finder {
        Finder::at(PORT)
    }

    /// Looks for those that have HTTP gamepads instead.
    pub fn for_gamepads() -> Finder {
        Finder::at(crate::webpad::PORT)
    }

    fn at(port: u16) -> Finder {
        let open = |ip: IpAddr| {
            let s = UdpSocket::bind((ip, 0))?;
            s.set_nonblocking(true)?;
            if ip.is_ipv4() {
                s.set_broadcast(true)?;
            }
            Ok::<_, std::io::Error>(s)
        };
        let sockets = [IpAddr::V4(Ipv4Addr::UNSPECIFIED), Ipv6Addr::UNSPECIFIED.into()].into_iter().filter_map(|ip| open(ip).ok()).collect();
        let mut finder = Finder { sockets, question: super::link::random().to_le_bytes(), tailnet: Vec::new(), asking: None, asked: None, found: Vec::new(), since: Instant::now(), port };
        finder.again();
        finder
    }

    /// Forgets what it has found, and looks anew.
    pub fn again(&mut self) {
        let (out, asking) = channel();
        std::thread::spawn(move || out.send(crate::discover::tailnet()));
        (self.asking, self.asked, self.since) = (Some(asking), None, Instant::now());
        self.found.clear();
    }

    /// The first answers may still be on their way.
    pub fn is_new(&self) -> bool {
        self.since.elapsed() < Duration::from_secs(3)
    }

    /// Those that are there now, the first found first
    pub fn found(&self) -> Vec<Found> {
        self.found.iter().map(|f| f.0.clone()).collect()
    }

    /// Asks and listens. To be called often. Has anything changed?
    pub fn update(&mut self) -> bool {
        if let Some(all) = self.asking.as_ref().and_then(|a| a.try_recv().ok()) {
            (self.tailnet, self.asking, self.asked) = (all, None, None);
        }
        if self.asked.is_none_or(|a| a.elapsed() > AGAIN) {
            self.asked = Some(Instant::now());
            self.ask();
        }
        let mut changed = false;
        let mut buf = [0u8; 2048];
        for socket in &self.sockets {
            // Not for ever, whoever sends what
            for _ in 0..256 {
                let (n, from) = match socket.recv_from(&mut buf) {
                    Ok(got) => got,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    // Nobody listens at one of them.
                    Err(_) => continue,
                };
                let part = Message::decode(&buf[..n], Medium::Udp { key: 0 }).ok().flatten().and_then(|(m, _)| m.parts.into_iter().next());
                let Some(data) = part.filter(|p| p.kind == LOBBY && p.data.starts_with(&self.question)).map(|p| p.data[8..].to_vec()) else { continue };
                let Some(notice) = Notice::read(&data) else { continue };
                let new = Found { at: with_port(from, notice.port), tailscale: self.tailnet.contains(&from.ip()), notice };
                let count = self.found.len();
                match self.found.iter_mut().find(|f| f.0.notice.lobby == new.notice.lobby) {
                    Some((old, heard)) => {
                        *heard = Instant::now();
                        // The shortest way counts.
                        if way(&new) < way(old) || way(&new) == way(old) && new.notice != old.notice {
                            changed |= *old != new;
                            *old = new;
                        }
                    }
                    None if count < 100 => {
                        self.found.push((new, Instant::now()));
                        changed = true;
                    }
                    None => {}
                }
            }
        }
        let before = self.found.len();
        self.found.retain(|f| f.1.elapsed() < GONE);
        changed || self.found.len() != before
    }

    fn ask(&self) {
        let Some(question) = single(QUERY, self.question.to_vec()).encode(Medium::Udp { key: 0 }) else { return };
        let mut all = everybody();
        all.extend(self.tailnet.iter().map(|ip| SocketAddr::new(*ip, 0)));
        for to in all {
            for socket in self.sockets.iter().filter(|s| s.local_addr().is_ok_and(|a| a.is_ipv4() == to.is_ipv4())) {
                let _ = socket.send_to(&question, with_port(to, self.port));
            }
        }
    }
}

/// How good an address is, 0 the best
fn way(f: &Found) -> u8 {
    match f.at.ip() {
        _ if f.tailscale => 2,
        IpAddr::V4(_) => 0,
        IpAddr::V6(_) => 1,
    }
}

fn with_port(mut at: SocketAddr, port: u16) -> SocketAddr {
    at.set_port(port);
    at
}

/// The addresses that reach all devices in each of this one's networks
fn everybody() -> Vec<SocketAddr> {
    // Also what runs on this device
    let mut all = vec![SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0)];
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return all;
    }
    let mut at = list;
    while let Some(i) = unsafe { at.as_ref() } {
        at = i.ifa_next;
        let has = |flag: libc::c_int| i.ifa_flags as libc::c_int & flag != 0;
        let Some(addr) = (unsafe { i.ifa_addr.as_ref() }).filter(|_| has(libc::IFF_UP) && !has(libc::IFF_LOOPBACK)) else { continue };
        match addr.sa_family as libc::c_int {
            libc::AF_INET if has(libc::IFF_BROADCAST) => {
                // In a union with where a tunnel leads to
                let Some(to) = (unsafe { i.ifa_ifu.cast::<libc::sockaddr_in>().as_ref() }) else { continue };
                all.push(SocketAddr::new(Ipv4Addr::from(u32::from_be(to.sin_addr.s_addr)).into(), 0));
            }
            libc::AF_INET6 if has(libc::IFF_MULTICAST) => {
                let scope = unsafe { libc::if_nametoindex(i.ifa_name) };
                // All devices of the network
                all.push(SocketAddrV6::new(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1), 0, 0, scope).into());
            }
            _ => {}
        }
    }
    unsafe { libc::freeifaddrs(list) };
    let mut seen = std::collections::HashSet::new();
    all.retain(|a| seen.insert(*a));
    all
}

/// What the user typed: "192.168.1.5", "pc.local:6000", "[fe80::1%eth0]:6000", "fe80::1%2". None: that is none.
pub fn parse(typed: &str) -> Option<(String, u16)> {
    let typed = typed.trim();
    let port = |p: &str| p.parse::<u16>().ok().filter(|p| *p > 0);
    let (host, port) = match typed.strip_prefix('[').and_then(|t| t.split_once(']')) {
        Some((host, "")) => (host, PORT),
        Some((host, rest)) => (host, port(rest.strip_prefix(':')?)?),
        None if typed.matches(':').count() > 1 => (typed, PORT),
        None => match typed.split_once(':') {
            Some((host, p)) => (host, port(p)?),
            None => (typed, PORT),
        },
    };
    let fits = |c: char| c.is_alphanumeric() || ".-_:%".contains(c);
    (!host.is_empty() && host.chars().all(fits)).then(|| (host.to_string(), port))
}

/// Where that is. It may take a while.
pub fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    // The system's own function knows neither names nor numbers of networks here.
    if let Some((ip, network)) = host.split_once('%') {
        let ip: Ipv6Addr = ip.parse().map_err(|_| t!("Invalid address: {address}", address = host))?;
        let name = std::ffi::CString::new(network).unwrap_or_default();
        let scope = network.parse().unwrap_or_else(|_| unsafe { libc::if_nametoindex(name.as_ptr()) });
        return Ok(SocketAddrV6::new(ip, port, 0, scope).into());
    }
    let all: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.collect();
    // Of a computer that has both, IPv4 is more often set up as it should be.
    all.iter().find(|a| a.is_ipv4()).or(all.first()).copied().ok_or_else(|| t!("Invalid address: {address}", address = host))
}

#[cfg(test)]
mod tests {
    use super::super::link::{Incoming, Link};
    use super::*;

    #[test]
    fn addresses_as_typed() {
        let p = |t: &str| parse(t).map(|(h, p)| format!("{h} {p}"));
        assert_eq!(p(" 192.168.1.5 "), Some("192.168.1.5 5893".into()));
        assert_eq!(p("pc.local:6000"), Some("pc.local 6000".into()));
        assert_eq!(p("fe80::1%eth0"), Some("fe80::1%eth0 5893".into()));
        assert_eq!(p("[fe80::1%2]:77"), Some("fe80::1%2 77".into()));
        for wrong in ["", "pc:", "pc:0", "pc:99999", "[::1", "[::1]x", "a b"] {
            assert_eq!(p(wrong), None, "{wrong}");
        }
        assert_eq!(resolve("fe80::1%2", 9).unwrap().to_string(), "[fe80::1%2]:9");
    }

    #[test]
    fn a_lobby_is_found_once() {
        for tcp in [false, true] {
            let mut host = Link::host(tcp, 0).unwrap();
            let notice = Notice { lobby: 7, host: "Ann".into(), game: "Game".into(), players: 2, tcp, port: host.port().unwrap(), protocol: PROTOCOL };
            let mut finder = Finder::at(notice.port);
            let start = Instant::now();
            while finder.found().is_empty() && start.elapsed() < Duration::from_secs(5) {
                for incoming in host.receive() {
                    if let Incoming::Asked(from, question) = incoming {
                        host.reply(from, notice.answer(&question));
                    }
                }
                finder.update();
                std::thread::sleep(Duration::from_millis(2));
            }
            let found = finder.found();
            assert_eq!(found.len(), 1);
            assert_eq!((&found[0].notice, found[0].at.port()), (&notice, notice.port));
        }
    }
}
