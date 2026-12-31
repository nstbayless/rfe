//! The connection between the devices: the host's to each client, or a client's to the host. It is one of `Way`, never two
//! of them. Nothing here waits: `receive` is to be called often, and does what is due.
//!
//! Over UDP, what has to arrive goes in numbered pieces (`SURE`), which are sent again until they are acknowledged. Turns
//! and what is measured do without, as `Session` sends the former again itself.
use super::wire::{Medium, Message, Part, Reader, ACK, PACKET};
use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

pub const PORT: u16 = 5893;

/// How devices are connected, as the user chooses it
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Tcp,
    Udp,
    /// A network of the host's own, and UDP in it
    WifiDirect,
    Usb,
}

impl Way {
    pub const ALL: [Way; 4] = [Way::Tcp, Way::Udp, Way::WifiDirect, Way::Usb];

    pub fn name(self) -> &'static str {
        match self {
            Way::Tcp => t!("TCP/IP"),
            Way::Udp => t!("UDP/IP"),
            Way::WifiDirect => t!("Wi-Fi Direct"),
            Way::Usb => t!("Direct USB"),
        }
    }

    /// Is there a port that others can find or enter?
    pub fn is_ip(self) -> bool {
        matches!(self, Way::Tcp | Way::Udp)
    }
}

/// What a connection needs besides its sockets, such as the host's own network. It ends when this is dropped.
pub trait Carrier: Send {
    /// What went wrong with it since, if anything. Then it does not work any more.
    fn problem(&mut self) -> Option<String>;

    /// This socket is to go through it, if the system does not see to that by itself.
    fn lead(&mut self, _socket: RawFd) {}
}

/// Connections that something else makes, and who is at the other end: made up, for those that have no such address
pub type Given = Receiver<(OwnedFd, SocketAddr)>;

/// From a client: its key (8), and what else it has to say
const HELLO: u8 = 0x00;
/// The client's number, and what the host has to say
const WELCOME: u8 = 0x01;
/// Number of the piece (4), whether it is the last (1), kind, data
const SURE: u8 = 0x03;
/// The next piece that is wanted
const SURE_ACK: u8 = 0x04;
/// When it was sent, and then sent back
const PING: u8 = 0x05;
const PONG: u8 = 0x06;
const REFUSED: u8 = 0x07;
/// "Who hosts a game here?", and the answer: see `find`
pub const QUERY: u8 = 0x08;
pub const LOBBY: u8 = 0x09;
/// Over TCP, a piece of what is too long for one part: whether it is the last (1), kind, data
const LONG: u8 = 0x0A;
/// The first kind that others may use for what has to arrive, up to `LONGEST`
pub const FREE: u8 = 0x11;

/// Of `PACKET`: it has to arrive.
pub const RELIABLE: u8 = 1;

const PIECE: usize = 1100;
/// Over TCP, the most in a part
const PART: usize = 60_000;
/// So many pieces are on their way at most.
const WINDOW: usize = 128;
const PING_EVERY: Duration = Duration::from_millis(500);
/// So many answers are what is recent.
const RECENT: usize = 5;
/// Who says nothing for so long is gone.
const SILENCE: Duration = Duration::from_secs(8);
/// What one message may grow to
const LONGEST: usize = 1 << 20;

#[derive(Debug, PartialEq)]
pub enum Incoming {
    Message(u8, Message),
    /// Somebody wants to join and says this. To be answered with `accept` or `refuse`
    Knock(SocketAddr, Vec<u8>),
    /// For a client: its number, and what the host said
    Welcome(u8, Vec<u8>),
    /// The host does not want us, and why
    Refused(String),
    /// This peer is not there any more.
    Gone(u8),
    /// Somebody looks for lobbies and says this. To be answered with `reply`, if at all
    Asked(SocketAddr, Vec<u8>),
}

/// See `Link::recent_ping`. None: there are not enough of them yet.
fn recent(mut pings: Vec<f64>) -> Option<(f64, f64)> {
    if pings.len() < RECENT {
        return None;
    }
    let newest = pings[RECENT - 1];
    pings.sort_by(f64::total_cmp);
    let middle = pings[RECENT / 2];
    let mut off: Vec<f64> = pings.iter().map(|p| (p - middle).abs()).collect();
    off.sort_by(f64::total_cmp);
    // Not while they get shorter: that is a change, too.
    Some((pings[RECENT - 2], if newest < middle { 0.0 } else { off[RECENT / 2] }))
}

struct Peer {
    addr: SocketAddr,
    key: u64,
    stream: Option<TcpStream>,
    /// Of a stream: what is not a whole message yet, and what could not be sent yet
    read: Vec<u8>,
    unsent: VecDeque<u8>,
    broken: bool,
    /// Pieces that are not acknowledged, the number of the first, and when they were sent last
    pieces: VecDeque<(Vec<u8>, Option<Instant>)>,
    first: u32,
    /// The next piece that is wanted, those that came too early, and the message so far
    wanted: u32,
    early: BTreeMap<u32, Vec<u8>>,
    whole: Vec<u8>,
    ack_due: bool,
    heard: Instant,
    pinged: Instant,
    /// Milliseconds there and back, and how much that varies
    ping: Option<(f64, f64)>,
    /// The last few by themselves, in milliseconds, the newest last
    pings: VecDeque<f64>,
    /// What it was welcomed with, for when that was lost
    welcome: Vec<u8>,
}

impl Peer {
    fn new(addr: SocketAddr, key: u64, stream: Option<TcpStream>) -> Peer {
        let now = Instant::now();
        Peer {
            addr, key, stream, read: Vec::new(), unsent: VecDeque::new(), broken: false, pieces: VecDeque::new(), first: 0, wanted: 0, early: BTreeMap::new(), whole: Vec::new(),
            ack_due: false, heard: now, pinged: now.checked_sub(PING_EVERY).unwrap_or(now), ping: None, pings: VecDeque::new(), welcome: Vec::new(),
        }
    }
}

enum Socket {
    Udp(UdpSocket),
    /// For a host: where others knock
    Stream(Medium, Option<Door>),
}

enum Door {
    Tcp(TcpListener),
    /// Whether anybody may knock now, too: whoever makes them goes on doing so.
    Given(Given, bool),
}

pub struct Link {
    socket: Socket,
    /// By their numbers. For a client that is only the host, 0
    peers: BTreeMap<u8, Peer>,
    /// They have not been accepted yet, or this client has not.
    knocking: Vec<Peer>,
    /// What this client says when it knocks, until it is welcome
    hello: Option<Vec<u8>>,
    /// For a host over TCP: where others ask who is there
    asked: Option<UdpSocket>,
    /// What has to last as long as this does
    carrier: Option<Box<dyn Carrier>>,
    /// See `SILENCE`.
    patience: Duration,
    start: Instant,
    #[cfg(test)]
    pub lose: u32,
}

pub fn random() -> u64 {
    let mut b = [0u8; 8];
    unsafe { libc::getrandom(b.as_mut_ptr().cast(), 8, 0) };
    u64::from_le_bytes(b)
}

fn would_block(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}

pub fn single(kind: u8, data: Vec<u8>) -> Message {
    Message { epoch: 0, step: 0, parts: vec![Part { kind, data }] }
}

impl Link {
    fn new(socket: Socket) -> Link {
        Link { socket, peers: BTreeMap::new(), knocking: Vec::new(), hello: None, asked: None, carrier: None, patience: SILENCE, start: Instant::now(), #[cfg(test)] lose: 0 }
    }

    /// Waits for clients, over IPv6 and IPv4.
    pub fn host(tcp: bool, port: u16) -> std::io::Result<Link> {
        let any = |v6: bool| SocketAddr::new(if v6 { std::net::Ipv6Addr::UNSPECIFIED.into() } else { std::net::Ipv4Addr::UNSPECIFIED.into() }, port);
        // Some systems have no IPv6.
        if tcp {
            let mut link = Link::new(Socket::Stream(Medium::Tcp, None));
            link.open_door(port)?;
            // Without it others can still join by the address.
            let there = link.port().unwrap_or(port);
            link.asked = UdpSocket::bind(SocketAddr::new(any(true).ip(), there)).or_else(|_| UdpSocket::bind(SocketAddr::new(any(false).ip(), there))).and_then(|s| {
                s.set_nonblocking(true)?;
                Ok(s)
            }).map_err(|e| eprintln!("netplay: port {there}: {e}")).ok();
            return Ok(link);
        }
        let socket = UdpSocket::bind(any(true)).or_else(|_| UdpSocket::bind(any(false)))?;
        socket.set_nonblocking(true)?;
        Ok(Link::new(Socket::Udp(socket)))
    }

    /// Others may knock from now on, also after `close_door`.
    pub fn open_door(&mut self, port: u16) -> std::io::Result<()> {
        match &mut self.socket {
            Socket::Stream(Medium::Tcp, door @ None) => {
                let listener = TcpListener::bind((std::net::Ipv6Addr::UNSPECIFIED, port)).or_else(|_| TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port)))?;
                listener.set_nonblocking(true)?;
                *door = Some(Door::Tcp(listener));
            }
            Socket::Stream(_, Some(Door::Given(_, open))) => *open = true,
            _ => {}
        }
        Ok(())
    }

    /// Waits for clients whose connections come from there.
    pub fn host_given(medium: Medium, from: Given) -> Link {
        Link::new(Socket::Stream(medium, Some(Door::Given(from, true))))
    }

    /// Knocks at a host's, through a connection that is there already.
    pub fn join_given(medium: Medium, stream: OwnedFd, host: SocketAddr, hello: Vec<u8>) -> std::io::Result<Link> {
        let stream = TcpStream::from(stream);
        stream.set_nonblocking(true)?;
        let mut link = Link::new(Socket::Stream(medium, None));
        link.knocking.push(Peer::new(host, random(), Some(stream)));
        link.hello = Some(hello);
        Ok(link)
    }

    pub fn carried_by(mut self, mut carrier: Box<dyn Carrier>) -> Link {
        if let Socket::Udp(s) = &self.socket {
            carrier.lead(s.as_raw_fd());
        }
        self.carrier = Some(carrier);
        self
    }

    /// See `Carrier::problem`.
    pub fn problem(&mut self) -> Option<String> {
        self.carrier.as_mut()?.problem()
    }

    /// Of a stream
    fn medium(&self) -> Medium {
        match self.socket {
            Socket::Stream(medium, _) => medium,
            Socket::Udp(_) => Medium::Udp { key: 0 },
        }
    }

    /// How long the others may say nothing: longer while they load a game. None: as usual
    pub fn wait_for(&mut self, patience: Option<Duration>) {
        self.patience = patience.unwrap_or(SILENCE);
        self.peers.values_mut().for_each(|p| p.heard = Instant::now());
    }

    /// To somebody who `Asked`
    pub fn reply(&self, to: SocketAddr, data: Vec<u8>) {
        let socket = match &self.socket {
            Socket::Udp(s) => Some(s),
            Socket::Stream(..) => self.asked.as_ref(),
        };
        if let (Some(socket), Some(data)) = (socket, single(LOBBY, data).encode(Medium::Udp { key: 0 })) {
            let _ = socket.send_to(&data, to);
        }
    }

    /// Knocks at a host's. This can take a few seconds over TCP, if nobody is there.
    pub fn join(tcp: bool, host: SocketAddr, hello: Vec<u8>) -> std::io::Result<Link> {
        let key = random();
        let mut link = if tcp {
            let stream = TcpStream::connect_timeout(&host, Duration::from_secs(5))?;
            stream.set_nodelay(true)?;
            stream.set_nonblocking(true)?;
            let mut link = Link::new(Socket::Stream(Medium::Tcp, None));
            link.knocking.push(Peer::new(host, key, Some(stream)));
            link
        } else {
            let socket = UdpSocket::bind(SocketAddr::new(if host.is_ipv6() { std::net::Ipv6Addr::UNSPECIFIED.into() } else { std::net::Ipv4Addr::UNSPECIFIED.into() }, 0))?;
            socket.set_nonblocking(true)?;
            let mut link = Link::new(Socket::Udp(socket));
            link.knocking.push(Peer::new(host, key, None));
            link
        };
        link.hello = Some(hello);
        Ok(link)
    }

    pub fn port(&self) -> Option<u16> {
        match &self.socket {
            Socket::Udp(s) => s.local_addr(),
            Socket::Stream(_, Some(Door::Tcp(l))) => l.local_addr(),
            Socket::Stream(..) => return None,
        }.ok().map(|a| a.port())
    }

    /// Does nothing get lost by itself?
    pub fn is_stream(&self) -> bool {
        matches!(self.socket, Socket::Stream(..))
    }

    /// Milliseconds there and back, and how much that varies
    pub fn ping(&self, id: u8) -> Option<(f64, f64)> {
        self.peers.get(&id)?.ping
    }

    /// As `ping`, but only from the last few answers, so that it follows a change at once. A single late one does not count: it
    /// is the second longest, and by how much half of them differ from the one in the middle.
    pub fn recent_ping(&self, id: u8) -> Option<(f64, f64)> {
        recent(self.peers.get(&id)?.pings.iter().copied().collect())
    }

    /// Bytes that this peer has not got yet
    pub fn behind(&self, id: u8) -> usize {
        self.peers.get(&id).map_or(0, |p| p.unsent.len() + p.pieces.iter().map(|p| p.0.len()).sum::<usize>())
    }

    /// Nobody else may join from now on, over TCP not even knock.
    pub fn close_door(&mut self) {
        if let Socket::Stream(_, door) = &mut self.socket {
            match door {
                Some(Door::Given(_, open)) => *open = false,
                _ => *door = None,
            }
        }
        self.knocking.clear();
    }

    pub fn accept(&mut self, addr: SocketAddr, id: u8, says: &[u8]) {
        let Some(at) = self.knocking.iter().position(|p| p.addr == addr) else { return };
        let mut peer = self.knocking.remove(at);
        peer.welcome = [&[id], says].concat();
        let welcome = single(WELCOME, peer.welcome.clone());
        self.peers.insert(id, peer);
        self.send(id, &welcome);
    }

    pub fn refuse(&mut self, addr: SocketAddr, why: &str) {
        let Some(at) = self.knocking.iter().position(|p| p.addr == addr) else { return };
        let mut peer = self.knocking.remove(at);
        self.put(&mut peer, &single(REFUSED, why.into()));
    }

    pub fn has(&self, id: u8) -> bool {
        self.peers.contains_key(&id)
    }

    pub fn address(&self, id: u8) -> Option<SocketAddr> {
        self.peers.get(&id).map(|p| p.addr)
    }

    /// Ends the connection to one of them with a last word. Nobody sees to it that it arrives, so it is said more than once.
    pub fn say_goodbye(&mut self, id: u8, kind: u8, data: &[u8]) {
        for _ in 0..if self.is_stream() { 1 } else { 3 } {
            self.send(id, &single(kind, data.to_vec()));
        }
        self.remove(id);
    }

    /// Ends the connection to one of them.
    pub fn remove(&mut self, id: u8) {
        self.peers.remove(&id);
    }

    /// Over UDP it may get lost.
    pub fn send(&mut self, to: u8, m: &Message) {
        if let Some(mut peer) = self.peers.remove(&to) {
            self.put(&mut peer, m);
            self.peers.insert(to, peer);
        }
    }

    /// This arrives, and in the order in which it was sent, or else the peer will be `Gone`.
    pub fn send_sure(&mut self, to: u8, kind: u8, data: Vec<u8>) {
        if self.is_stream() {
            if data.len() <= PART {
                return self.send(to, &single(kind, data));
            }
            let count = data.len().div_ceil(PART);
            for (i, chunk) in data.chunks(PART).enumerate() {
                self.send(to, &single(LONG, [&[(i + 1 == count) as u8, kind], chunk].concat()));
            }
            return;
        }
        let Some(peer) = self.peers.get_mut(&to) else { return };
        let mut chunks = data.chunks(PIECE).peekable();
        let mut number = peer.first.wrapping_add(peer.pieces.len() as u32);
        loop {
            let chunk = chunks.next().unwrap_or(&[]);
            let last = chunks.peek().is_none();
            peer.pieces.push_back(([&number.to_le_bytes()[..], &[last as u8, kind], chunk].concat(), None));
            number = number.wrapping_add(1);
            if last {
                break;
            }
        }
        self.send_pieces(to);
    }

    fn send_pieces(&mut self, to: u8) {
        let Some(mut peer) = self.peers.remove(&to) else { return };
        // A little longer than an answer takes
        let patience = Duration::from_secs_f64(peer.ping.map_or(200.0, |p| (p.0 + 4.0 * p.1 + 10.0).clamp(20.0, 1000.0)) / 1000.0);
        let due: Vec<Vec<u8>> = peer.pieces.iter_mut().take(WINDOW).filter(|p| p.1.is_none_or(|t| t.elapsed() > patience)).map(|p| {
            p.1 = Some(Instant::now());
            p.0.clone()
        }).collect();
        for data in due {
            self.put(&mut peer, &single(SURE, data));
        }
        self.peers.insert(to, peer);
    }

    fn put(&self, peer: &mut Peer, m: &Message) {
        let medium = if self.is_stream() { self.medium() } else { Medium::Udp { key: peer.key } };
        let Some(data) = m.encode(medium) else {
            eprintln!("netplay: a message is too long to be sent");
            return;
        };
        match (&self.socket, &peer.stream) {
            (Socket::Udp(socket), _) => {
                #[cfg(test)]
                if self.lose > 0 && random() % 100 < self.lose as u64 {
                    return;
                }
                // Whatever goes wrong here is as if it had got lost.
                let _ = socket.send_to(&data, peer.addr);
            }
            (_, Some(_)) => {
                peer.unsent.extend(data);
                flush(peer);
            }
            _ => {}
        }
    }

    /// What has come since. Also sends what is due.
    pub fn receive(&mut self) -> Vec<Incoming> {
        let mut all = Vec::new();
        match &self.socket {
            Socket::Udp(_) => self.receive_datagrams(&mut all),
            Socket::Stream(..) => self.receive_streams(&mut all),
        }
        if let Some(socket) = &self.asked {
            let mut buf = [0u8; 2048];
            for _ in 0..256 {
                match socket.recv_from(&mut buf) {
                    Ok((n, from)) => all.extend(Message::decode(&buf[..n], Medium::Udp { key: 0 }).ok().flatten().and_then(|(m, _)| query(&m)).map(|q| Incoming::Asked(from, q))),
                    Err(e) if would_block(&e) => break,
                    Err(_) => {}
                }
            }
        }
        self.upkeep(&mut all);
        all
    }

    fn receive_datagrams(&mut self, all: &mut Vec<Incoming>) {
        let mut buf = vec![0u8; 1 << 16];
        // Not for ever, even if somebody sends without end
        for _ in 0..4096 {
            let Socket::Udp(socket) = &self.socket else { return };
            let (n, from) = match socket.recv_from(&mut buf) {
                Ok(got) => got,
                Err(e) if would_block(&e) => return,
                // An answer that nobody listens there: time will tell.
                Err(_) => continue,
            };
            let data = &buf[..n];
            let id = self.peers.iter().find(|p| p.1.addr == from).map(|p| *p.0);
            if let Some(m) = id.and_then(|id| Message::decode(data, Medium::Udp { key: self.peers[&id].key }).ok()?) {
                self.take(id.unwrap(), m.0, all);
            } else if self.hello.is_some() {
                let key = self.knocking.first().filter(|p| p.addr == from).map(|p| p.key);
                if let Some((m, _)) = key.and_then(|key| Message::decode(data, Medium::Udp { key }).ok()?) {
                    self.answered(m, all);
                }
            } else if let Ok(Some((m, _))) = Message::decode(data, Medium::Udp { key: 0 }) {
                if let Some(asks) = query(&m) {
                    all.push(Incoming::Asked(from, asks));
                    continue;
                }
                let Some((key, says)) = hello(&m) else { continue };
                match id.and_then(|id| self.peers.get(&id).filter(|p| p.key == key).map(|p| (id, p.welcome.clone()))) {
                    Some((id, welcome)) => self.send(id, &single(WELCOME, welcome)),
                    // Again and again until there is an answer
                    None if self.knocking.iter().any(|p| p.addr == from) || self.knocking.len() >= 16 => {}
                    None => {
                        self.knocking.push(Peer::new(from, key, None));
                        all.push(Incoming::Knock(from, says));
                    }
                }
            }
        }
    }

    fn receive_streams(&mut self, all: &mut Vec<Incoming>) {
        let medium = self.medium();
        match &self.socket {
            Socket::Stream(_, Some(Door::Tcp(listener))) => {
                while let Ok((stream, addr)) = listener.accept() {
                    if self.knocking.len() < 16 && stream.set_nonblocking(true).is_ok() && stream.set_nodelay(true).is_ok() {
                        self.knocking.push(Peer::new(addr, 0, Some(stream)));
                    }
                }
            }
            Socket::Stream(_, Some(Door::Given(from, open))) => {
                // Those that come while nobody may are ended by being dropped.
                for (stream, addr) in from.try_iter().filter(|_| *open) {
                    let stream = TcpStream::from(stream);
                    if self.knocking.len() < 16 && stream.set_nonblocking(true).is_ok() {
                        self.knocking.push(Peer::new(addr, 0, Some(stream)));
                    }
                }
            }
            _ => {}
        }
        for i in (0..self.knocking.len()).rev() {
            let peer = &mut self.knocking[i];
            flush(peer);
            fill(peer);
            match Message::decode(&peer.read, medium) {
                Ok(Some((m, n))) => {
                    peer.read.drain(..n);
                    if self.hello.is_some() {
                        self.answered(m, all);
                    } else if let Some((key, says)) = hello(&m).filter(|_| peer.key == 0) {
                        peer.key = key;
                        all.push(Incoming::Knock(peer.addr, says));
                    } else {
                        self.knocking.remove(i);
                    }
                }
                Ok(None) if !peer.broken && peer.read.len() < LONGEST => {}
                _ => {
                    self.knocking.remove(i);
                    if self.hello.take().is_some() {
                        all.push(Incoming::Gone(0));
                    }
                }
            }
        }
        for id in self.peers.keys().copied().collect::<Vec<_>>() {
            let Some(peer) = self.peers.get_mut(&id) else { continue };
            fill(peer);
            let mut data = std::mem::take(&mut peer.read);
            let mut at = 0;
            loop {
                match Message::decode(&data[at..], medium) {
                    Ok(Some((m, n))) => {
                        at += n;
                        self.take(id, m, all);
                    }
                    Ok(None) => break,
                    Err(()) => {
                        // Nothing after this can be understood.
                        self.peers.get_mut(&id).into_iter().for_each(|p| p.broken = true);
                        break;
                    }
                }
            }
            data.drain(..at);
            if let Some(peer) = self.peers.get_mut(&id) {
                peer.broken |= data.len() > LONGEST;
                peer.read = data;
            }
        }
    }

    /// What the host says to this client while it knocks
    fn answered(&mut self, m: Message, all: &mut Vec<Incoming>) {
        let Some(part) = m.parts.into_iter().next() else { return };
        match part.kind {
            WELCOME if !part.data.is_empty() => {
                self.hello = None;
                let mut peer = self.knocking.remove(0);
                peer.heard = Instant::now();
                self.peers.insert(0, peer);
                all.push(Incoming::Welcome(part.data[0], part.data[1..].to_vec()));
            }
            REFUSED => {
                self.hello = None;
                self.knocking.clear();
                all.push(Incoming::Refused(String::from_utf8_lossy(&part.data).into_owned()));
            }
            _ => {}
        }
    }

    /// From a peer: does what is the connection's own business, and passes on the rest.
    fn take(&mut self, id: u8, mut m: Message, all: &mut Vec<Incoming>) {
        let start = self.start;
        let Some(peer) = self.peers.get_mut(&id) else { return };
        peer.heard = Instant::now();
        let mut pong = None;
        let mut done = Vec::new();
        m.parts.retain(|part| {
            let mut r = Reader(&part.data);
            match part.kind {
                PING => pong = Some(part.data.clone()),
                PONG => {
                    if let Some(sent) = r.u64() {
                        let ms = (start.elapsed().as_micros() as u64).saturating_sub(sent) as f64 / 1000.0;
                        peer.pings.push_back(ms);
                        if peer.pings.len() > RECENT {
                            peer.pings.pop_front();
                        }
                        let (mean, varies) = peer.ping.unwrap_or((ms, 0.0));
                        peer.ping = Some((mean + (ms - mean) / 8.0, varies + ((ms - mean).abs() - varies) / 4.0));
                    }
                }
                SURE => {
                    peer.ack_due = true;
                    let Some(number) = r.u32() else { return false };
                    if number.wrapping_sub(peer.wanted) < 2 * WINDOW as u32 {
                        peer.early.insert(number, r.0.to_vec());
                    }
                    while let Some(piece) = peer.early.remove(&peer.wanted) {
                        peer.wanted = peer.wanted.wrapping_add(1);
                        let [last, kind, data @ ..] = &piece[..] else { continue };
                        peer.whole.extend(data);
                        if *last != 0 {
                            done.push(single(*kind, std::mem::take(&mut peer.whole)));
                        } else if peer.whole.len() > LONGEST {
                            peer.broken = true;
                        }
                    }
                }
                LONG => {
                    let [last, kind, data @ ..] = r.0 else { return false };
                    peer.whole.extend(data);
                    if *last != 0 {
                        done.push(single(*kind, std::mem::take(&mut peer.whole)));
                    } else if peer.whole.len() > LONGEST {
                        peer.broken = true;
                    }
                }
                SURE_ACK => {
                    if let Some(next) = r.u32() {
                        let gone = next.wrapping_sub(peer.first) as usize;
                        if gone <= peer.pieces.len() {
                            peer.pieces.drain(..gone);
                            peer.first = next;
                        }
                    }
                }
                HELLO | WELCOME | REFUSED => {}
                _ => return true,
            }
            false
        });
        if let Some(data) = pong {
            self.send(id, &single(PONG, data));
        }
        if !m.parts.is_empty() {
            all.push(Incoming::Message(id, m));
        }
        all.extend(done.into_iter().map(|m| Incoming::Message(id, m)));
    }

    fn upkeep(&mut self, all: &mut Vec<Incoming>) {
        if let Some(says) = self.hello.clone() {
            let Some(mut peer) = self.knocking.pop() else { return };
            if peer.heard.elapsed() > SILENCE {
                self.hello = None;
                all.push(Incoming::Gone(0));
                return;
            }
            // Over TCP it is enough to say it once.
            if peer.pinged.elapsed() >= PING_EVERY / 2 && !(self.is_stream() && !peer.welcome.is_empty()) {
                let m = single(HELLO, [&peer.key.to_le_bytes()[..], &says].concat());
                let key = std::mem::take(&mut peer.key);
                self.put(&mut peer, &m);
                (peer.key, peer.pinged, peer.welcome) = (key, Instant::now(), vec![0]);
            }
            self.knocking.push(peer);
        } else {
            self.knocking.retain(|p| p.heard.elapsed() < SILENCE);
        }
        for id in self.peers.keys().copied().collect::<Vec<_>>() {
            let peer = &self.peers[&id];
            if peer.broken || peer.heard.elapsed() > self.patience {
                self.peers.remove(&id);
                all.push(Incoming::Gone(id));
                continue;
            }
            if peer.pinged.elapsed() >= PING_EVERY {
                let now = self.start.elapsed().as_micros() as u64;
                self.send(id, &single(PING, now.to_le_bytes().to_vec()));
                self.peers.get_mut(&id).expect("it is there").pinged = Instant::now();
            }
            if std::mem::take(&mut self.peers.get_mut(&id).expect("it is there").ack_due) {
                let wanted = self.peers[&id].wanted;
                self.send(id, &single(SURE_ACK, wanted.to_le_bytes().to_vec()));
            }
            self.send_pieces(id);
            self.peers.get_mut(&id).into_iter().for_each(flush);
        }
    }

    /// How things stand, for another process that goes on with this connection: the game's, and the main screen's afterwards.
    /// The files it names have to be left open for that one, and only one of the two may use them at a time.
    pub fn describe(&self) -> serde_json::Value {
        let peers: Vec<_> = self.peers.iter().map(|(id, p)| {
            let pieces: Vec<&Vec<u8>> = p.pieces.iter().map(|p| &p.0).collect();
            serde_json::json!({
                "id": id, "addr": p.addr.to_string(), "key": p.key, "file": p.stream.as_ref().map(|s| s.as_raw_fd()), "read": p.read, "unsent": p.unsent, "pieces": pieces,
                "first": p.first, "wanted": p.wanted, "early": p.early.iter().collect::<Vec<_>>(), "whole": p.whole, "ping": p.ping, "welcome": p.welcome,
            })
        }).collect();
        let file = match &self.socket {
            Socket::Udp(s) => Some(s.as_raw_fd()),
            // Nobody joins during a game.
            Socket::Stream(..) => None,
        };
        let medium = match self.medium() {
            Medium::Tcp => "tcp",
            Medium::Udp { .. } => "udp",
            Medium::Usb => "usb",
        };
        serde_json::json!({ "medium": medium, "file": file, "peers": peers })
    }

    /// The files of a description
    pub fn files(described: &serde_json::Value) -> Vec<RawFd> {
        let of = |v: &serde_json::Value| v["file"].as_i64().map(|n| n as RawFd);
        of(described).into_iter().chain(described["peers"].as_array().into_iter().flatten().filter_map(of)).collect()
    }

    /// Goes on with what another process described, whose files this one was given.
    pub fn take_over(described: &serde_json::Value) -> Option<Link> {
        let files = Link::files(described);
        let is_socket = |fd: RawFd| unsafe {
            let mut s: libc::stat = std::mem::zeroed();
            fd > 2 && libc::fstat(fd, &mut s) == 0 && s.st_mode & libc::S_IFMT == libc::S_IFSOCK
        };
        let once = files.iter().collect::<std::collections::BTreeSet<_>>().len() == files.len();
        if !once || !files.iter().all(|f| is_socket(*f)) {
            return None;
        }
        // Not for what this process starts
        files.iter().for_each(|f| unsafe {
            libc::fcntl(*f, libc::F_SETFD, libc::FD_CLOEXEC);
        });
        let own = |v: &serde_json::Value| v["file"].as_i64().map(|n| unsafe { OwnedFd::from_raw_fd(n as RawFd) });
        let socket = match described["medium"].as_str()? {
            "tcp" => Socket::Stream(Medium::Tcp, None),
            "usb" => Socket::Stream(Medium::Usb, None),
            _ => Socket::Udp(own(described)?.into()),
        };
        let mut link = Link::new(socket);
        for p in described["peers"].as_array()? {
            let peer = Peer::new(p["addr"].as_str()?.parse().ok()?, p["key"].as_u64()?, own(p).map(TcpStream::from));
            link.peers.insert(p["id"].as_u64()? as u8, peer);
        }
        link.resume(described)?;
        Some(link)
    }

    /// After another process used this connection: what that one says about it. Who is not in it is gone.
    pub fn resume(&mut self, described: &serde_json::Value) -> Option<()> {
        let of = |v: &serde_json::Value| serde_json::from_value::<Vec<u8>>(v.clone()).ok();
        let mut here = Vec::new();
        for p in described["peers"].as_array()? {
            let id = p["id"].as_u64()? as u8;
            let Some(peer) = self.peers.get_mut(&id) else { continue };
            here.push(id);
            (peer.read, peer.whole, peer.welcome, peer.unsent) = (of(&p["read"])?, of(&p["whole"])?, of(&p["welcome"])?, of(&p["unsent"])?.into());
            // All of them are sent again: none of them does harm twice.
            peer.pieces = serde_json::from_value::<Vec<Vec<u8>>>(p["pieces"].clone()).ok()?.into_iter().map(|p| (p, None)).collect();
            peer.early = serde_json::from_value::<Vec<(u32, Vec<u8>)>>(p["early"].clone()).ok()?.into_iter().collect();
            (peer.first, peer.wanted) = (p["first"].as_u64()? as u32, p["wanted"].as_u64()? as u32);
            peer.ping = serde_json::from_value(p["ping"].clone()).ok()?;
            (peer.heard, peer.ack_due) = (Instant::now(), true);
        }
        self.peers.retain(|id, _| here.contains(id));
        Some(())
    }

    /// Something from a core to the same core elsewhere: from whom, to whom (`0xFFFF`: all) and its flags
    pub fn send_packet(&mut self, to: u8, [from, target]: [u16; 2], flags: u8, data: &[u8]) {
        let data = [&from.to_le_bytes()[..], &target.to_le_bytes(), &[flags], data].concat();
        if flags & RELIABLE != 0 {
            self.send_sure(to, PACKET, data);
        } else {
            self.send(to, &single(PACKET, data));
        }
    }
}

fn hello(m: &Message) -> Option<(u64, Vec<u8>)> {
    let part = m.parts.first().filter(|p| p.kind == HELLO)?;
    let mut r = Reader(&part.data);
    let key = r.u64().filter(|k| *k != 0)?;
    Some((key, r.0.to_vec()))
}

fn query(m: &Message) -> Option<Vec<u8>> {
    m.parts.first().filter(|p| p.kind == QUERY).map(|p| p.data.clone())
}

fn flush(peer: &mut Peer) {
    let Some(stream) = &mut peer.stream else { return };
    while !peer.unsent.is_empty() {
        match stream.write(peer.unsent.as_slices().0) {
            Ok(0) => peer.broken = true,
            Ok(n) => {
                peer.unsent.drain(..n);
                continue;
            }
            Err(e) if would_block(&e) => {}
            Err(_) => peer.broken = true,
        }
        return;
    }
}

fn fill(peer: &mut Peer) {
    let Some(stream) = &mut peer.stream else { return };
    let mut buf = [0u8; 1 << 16];
    while peer.read.len() < LONGEST {
        match stream.read(&mut buf) {
            Ok(0) => {
                peer.broken = true;
                return;
            }
            Ok(n) => peer.read.extend(&buf[..n]),
            Err(e) if would_block(&e) => return,
            Err(_) => {
                peer.broken = true;
                return;
            }
        }
    }
}

/// Is this for `Session::receive`?
pub fn is_turn(m: &Message) -> bool {
    m.step > 0 || m.parts.iter().any(|p| p.kind == ACK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_pings() {
        assert_eq!((recent(vec![20.0; 4]), recent(vec![20.0, 21.0, 300.0, 19.0, 20.0])), (None, Some((21.0, 1.0))));
        // Two of them are a change, in both directions without taking it for something that varies.
        assert_eq!((recent(vec![20.0, 20.0, 20.0, 90.0, 90.0]), recent(vec![90.0, 90.0, 20.0, 20.0, 20.0]), recent(vec![90.0, 20.0, 20.0, 20.0, 20.0])), (Some((90.0, 0.0)), Some((90.0, 0.0)), Some((20.0, 0.0))));
        assert_eq!(recent(vec![160.0, 150.0, 90.0, 20.0, 20.0]), Some((150.0, 0.0)));
        assert_eq!(recent(vec![20.0, 60.0, 40.0, 25.0, 55.0]), Some((55.0, 15.0)));
    }

    fn pump(links: &mut [&mut Link], until: &mut dyn FnMut(usize, Incoming, &mut Link) -> bool) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            for (i, link) in links.iter_mut().enumerate() {
                for incoming in link.receive() {
                    if until(i, incoming, link) {
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("it never came");
    }

    fn pair(tcp: bool, host: &str) -> (Link, Link) {
        let mut a = Link::host(tcp, 0).unwrap();
        let addr = SocketAddr::new(host.parse().unwrap(), a.port().unwrap());
        let mut b = Link::join(tcp, addr, b"me".to_vec()).unwrap();
        pump(&mut [&mut a, &mut b], &mut |i, incoming, link| match incoming {
            Incoming::Knock(addr, says) => {
                assert_eq!((i, &says[..]), (0, &b"me"[..]));
                link.accept(addr, 3, b"hi");
                false
            }
            Incoming::Welcome(id, says) => {
                assert_eq!((i, id, &says[..]), (1, 3, &b"hi"[..]));
                true
            }
            other => panic!("{other:?}"),
        });
        (a, b)
    }

    /// As when a game's process goes on with the main screen's connection, and that one afterwards
    #[test]
    fn handed_over_and_back() {
        for tcp in [false, true] {
            let mut host = Link::host(tcp, 0).unwrap();
            let addr = SocketAddr::new("127.0.0.1".parse().unwrap(), host.port().unwrap());
            let mut client = Link::join(tcp, addr, vec![1]).unwrap();
            let wait = |a: &mut Link, b: &mut Link, n: usize| {
                let (mut got, begun) = (Vec::new(), Instant::now());
                while got.len() < n && begun.elapsed() < Duration::from_secs(5) {
                    b.receive();
                    got.extend(a.receive());
                    std::thread::sleep(Duration::from_millis(1));
                }
                got
            };
            let Some(Incoming::Knock(who, _)) = wait(&mut host, &mut client, 1).pop() else { panic!("nobody knocks") };
            host.accept(who, 3, &[]);
            assert!(matches!(wait(&mut client, &mut host, 1)[..], [Incoming::Welcome(3, _)]));
            // More than is on its way at once: not all of it has arrived when it is handed over.
            let long = vec![7u8; if tcp { 50_000 } else { 2 * WINDOW * PIECE }];
            host.send_sure(3, FREE, long.clone());
            let early = client.receive();
            let mut said = host.describe();
            let copies: Vec<RawFd> = Link::files(&said).iter().map(|f| unsafe { libc::dup(*f) }).collect();
            let mut copies = copies.into_iter();
            if !said["file"].is_null() {
                said["file"] = copies.next().unwrap().into();
            }
            for p in said["peers"].as_array_mut().unwrap().iter_mut().filter(|p| !p["file"].is_null()) {
                p["file"] = copies.next().unwrap().into();
            }
            let said = serde_json::from_str(&said.to_string()).unwrap();
            let mut game = Link::take_over(&said).unwrap();
            let late = wait(&mut client, &mut game, 1 - early.len());
            assert!(early.into_iter().chain(late).eq([Incoming::Message(0, single(FREE, long))]), "it arrives once, whole");
            client.send_sure(0, FREE, vec![1, 2]);
            assert_eq!(wait(&mut game, &mut client, 1), [Incoming::Message(3, single(FREE, vec![1, 2]))]);
            let after = game.describe();
            drop(game);
            host.resume(&after).unwrap();
            client.send_sure(0, FREE, vec![3]);
            assert_eq!(wait(&mut host, &mut client, 1), [Incoming::Message(3, single(FREE, vec![3]))]);
        }
        assert!(Link::take_over(&serde_json::json!({ "medium": "udp", "file": 0, "peers": [] })).is_none());
    }

    #[test]
    fn joining_and_sending() {
        for tcp in [true, false] {
            for host in ["127.0.0.1", "::1"] {
                let (mut a, mut b) = pair(tcp, host);
                b.send_packet(0, [3, 0xFFFF], 0, b"hello");
                pump(&mut [&mut a, &mut b], &mut |i, incoming, _| {
                    let Incoming::Message(from, m) = incoming else { panic!("{incoming:?}") };
                    assert_eq!((i, from, m.parts[0].kind, &m.parts[0].data[..]), (0, 3, PACKET, &[3, 0, 255, 255, 0, b'h', b'e', b'l', b'l', b'o'][..]));
                    true
                });
                drop(b);
                let gone = std::cell::Cell::new(false);
                if tcp {
                    pump(&mut [&mut a], &mut |_, incoming, _| {
                        gone.set(incoming == Incoming::Gone(3));
                        gone.get()
                    });
                }
            }
        }
    }

    #[test]
    fn what_has_to_arrive_does() {
        for (tcp, lose) in [(true, 0), (false, 0), (false, 20)] {
            let (mut a, mut b) = pair(tcp, "127.0.0.1");
            (a.lose, b.lose) = (lose, lose);
            let sent: Vec<Vec<u8>> = (0..40usize).map(|i| (0..i * i * 100).map(|n| (n * 7 + i) as u8).collect()).collect();
            for data in &sent {
                a.send_sure(3, FREE, data.clone());
            }
            let mut got = Vec::new();
            pump(&mut [&mut a, &mut b], &mut |_, incoming, _| {
                if let Incoming::Message(0, m) = incoming {
                    got.extend(m.parts.into_iter().map(|p| p.data));
                }
                got.len() == sent.len()
            });
            assert!(got == sent, "tcp {tcp}, losing {lose}%");
        }
    }

    #[test]
    fn refused() {
        for tcp in [true, false] {
            let mut a = Link::host(tcp, 0).unwrap();
            let mut b = Link::join(tcp, SocketAddr::new("127.0.0.1".parse().unwrap(), a.port().unwrap()), Vec::new()).unwrap();
            pump(&mut [&mut a, &mut b], &mut |_, incoming, link| match incoming {
                Incoming::Knock(addr, _) => {
                    link.refuse(addr, "no");
                    false
                }
                other => {
                    assert_eq!(other, Incoming::Refused("no".into()));
                    true
                }
            });
        }
    }

    #[test]
    fn rubbish_does_no_harm() {
        let (mut a, mut b) = pair(false, "127.0.0.1");
        let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
        for n in 0..200usize {
            let junk: Vec<u8> = (0..n * 7).map(|_| random() as u8).collect();
            stranger.send_to(&junk, ("127.0.0.1", a.port().unwrap())).unwrap();
        }
        assert_eq!(a.receive(), []);
        b.send_sure(0, FREE, b"still here".to_vec());
        pump(&mut [&mut a, &mut b], &mut |_, incoming, _| matches!(incoming, Incoming::Message(3, _)));
    }
}
