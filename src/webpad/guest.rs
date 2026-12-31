//! The other side of `server`, for rfe itself: it is an HTTP gamepad of another rfe, with its own gamepads and window
//! (qt/guest.rs). What is sent is what the page sends, except that it says to be no page: then it is told enough of the
//! emulated pad to know by itself which button does what.
use super::server::frame;
use crate::input::TARGETS;
use crate::setup::PadType;
use serde_json::{json, Value};
use std::io::{BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_millis(4000);
const LONGEST: usize = 32 << 20;

/// An RGBA picture
#[derive(Clone, Default)]
pub struct Image {
    pub size: (u32, u32),
    pub pixels: Vec<u8>,
}

/// Where a display's picture is to be: left, top, width, height
pub type Place = (usize, [i32; 4]);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    pub dual: bool,
    pub game: bool,
    /// Somebody plays with this.
    pub registered: bool,
    pub places: Vec<Place>,
    /// What is played with it, and for which system
    pub pad: Option<PadType>,
}

#[derive(Default)]
struct State {
    /// Counts the connections; 0: there was none yet
    count: u64,
    connected: bool,
    problem: String,
    /// Somebody else has the same number.
    replaced: bool,
    seen: Seen,
    pictures: [Option<Image>; 2],
    over: bool,
    socket: Option<TcpStream>,
    out: Option<Sender<Value>>,
}

pub struct Guest {
    /// Whom it is a gamepad of
    pub host: String,
    state: Arc<Mutex<State>>,
    /// What was said last, by which connection
    said: (u64, Option<(u32, u32)>, String, String),
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Host and port of an address as the page has it: "http://192.168.1.5:5139/", or without what is usual
pub fn parse(url: &str) -> Result<(String, u16), String> {
    let wrong = || t!("Not an address.").to_string();
    let url = url.trim();
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let usual = match scheme.to_lowercase().as_str() {
        "" => super::PORT,
        "http" => 80,
        "https" => return Err(t!("HTTPS is not supported here. Use the address that begins with http://").into()),
        _ => return Err(wrong()),
    };
    let rest = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let port = |p: &str| p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(wrong);
    let (host, port) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((host, "")) => (host, usual),
        Some((host, p)) => (host, port(p.strip_prefix(':').ok_or_else(wrong)?)?),
        None if rest.matches(':').count() > 1 => (rest, usual),
        None => match rest.split_once(':') {
            Some((host, p)) => (host, port(p)?),
            None => (rest, usual),
        },
    };
    let fits = |c: char| c.is_alphanumeric() || ".-_:%".contains(c);
    if host.is_empty() || !host.chars().all(fits) { Err(wrong()) } else { Ok((host.into(), port)) }
}

/// As pages send it: masked
fn masked(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = frame(kind, &[data]);
    let start = out.len() - data.len();
    let mask = (crate::netplay::link::random() as u32).to_le_bytes();
    out[1] |= 0x80;
    out[start..].iter_mut().zip(mask.iter().cycle()).for_each(|(d, m)| *d ^= m);
    out.splice(start..start, mask);
    out
}

fn read_frame(from: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0; 2];
    from.read_exact(&mut head)?;
    let mut length = vec![0; match head[1] & 0x7f { 126 => 2, 127 => 8, _ => 0 }];
    from.read_exact(&mut length)?;
    let length = if length.is_empty() { (head[1] & 0x7f) as u64 } else { length.iter().fold(0, |n, b| n << 8 | *b as u64) };
    if length > LONGEST as u64 || head[1] & 0x80 != 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; length as usize];
    from.read_exact(&mut data)?;
    Ok((head[0] & 0xf, data))
}

fn open(host: &str, port: u16, id: &str) -> Result<TcpStream, String> {
    let all: Vec<_> = (host, port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.collect();
    let mut problem = t!("Invalid address: {address}", address = host);
    // Of a computer that has both, IPv4 is more often set up as it should be.
    for at in all.iter().filter(|a| a.is_ipv4()).chain(all.iter().filter(|a| a.is_ipv6())) {
        let mut stream = match TcpStream::connect_timeout(at, PATIENCE) {
            Ok(stream) => stream,
            Err(e) => {
                problem = e.to_string();
                continue;
            }
        };
        let shaken = (|| {
            stream.set_nodelay(true)?;
            stream.set_read_timeout(Some(PATIENCE))?;
            stream.set_write_timeout(Some(PATIENCE))?;
            stream.write_all(format!("GET /ws?id={id} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: cmZlLWh0dHAtZ2FtZXBhZA==\r\n\r\n").as_bytes())?;
            let mut head = Vec::new();
            let mut one = [0];
            while !head.ends_with(b"\r\n\r\n") && head.len() < 8192 {
                stream.read_exact(&mut one)?;
                head.push(one[0]);
            }
            Ok::<_, std::io::Error>(head)
        })();
        match shaken {
            Ok(head) if head.starts_with(b"HTTP/1.1 101") => return Ok(stream),
            Ok(head) if head.starts_with(b"HTTP/1.1 503") => return Err(t!("It has too many gamepads.").into()),
            Ok(_) => problem = t!("There is no HTTP gamepad of ReallyFriendlyEmulator at this address.").into(),
            Err(e) => problem = e.to_string(),
        }
    }
    Err(problem)
}

/// Sends what there is, and says each second that this is still there.
fn tell(mut stream: TcpStream, messages: Receiver<Value>) {
    loop {
        let message = match messages.recv_timeout(Duration::from_secs(1)) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => json!({ "t": "here" }),
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if stream.write_all(&masked(1, message.to_string().as_bytes())).is_err() {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

fn pad_of(play: &Value) -> Option<PadType> {
    let targets = play["targets"].as_array()?.iter().filter_map(|t| Some((t[0].as_u64().filter(|t| *t < TARGETS as u64)? as usize, t[1].as_str()?.chars().take(60).collect()))).collect();
    Some(PadType {
        device: 0, name: String::new(), drawing: "", targets, aims: play["aims"] == true, turns: play["turns"] == true, system: play["system"].as_str()?.into(), of_melonds: play["melonds"] == true,
    })
}

/// Until the connection ends
fn hear(stream: TcpStream, state: &Mutex<State>) {
    let mut from = BufReader::new(stream);
    while let Ok((kind, data)) = read_frame(&mut from) {
        match kind {
            1 => {
                let Ok(message) = serde_json::from_slice::<Value>(&data) else { return };
                let mut state = lock(state);
                match message["t"].as_str() {
                    Some("scene") => {
                        let is = |key: &str| message[key] == true;
                        let places = message["pictures"].as_array().into_iter().flatten().filter_map(|p| {
                            let n = |i: usize| p[i].as_i64().map(|n| n.clamp(0, 1 << 16) as i32);
                            Some((n(0).filter(|d| *d < 2)? as usize, [n(1)?, n(2)?, n(3)?, n(4)?]))
                        }).collect();
                        state.seen = Seen { dual: is("dual"), game: is("game"), registered: is("registered"), places, pad: state.seen.pad.take().filter(|_| is("game") && is("registered")) };
                    }
                    Some("maps") => state.seen.pad = pad_of(&message["play"]),
                    Some("replaced") => {
                        state.replaced = true;
                        return;
                    }
                    _ => {}
                }
            }
            2 if data.len() > 2 && data[0] == 2 && data[1] < 2 => {
                let display = data[1] as usize;
                let picture = image::load_from_memory_with_format(&data[2..], image::ImageFormat::Jpeg).ok().map(|i| i.into_rgba8());
                let mut state = lock(state);
                if let Some(picture) = picture {
                    state.pictures[display] = Some(Image { size: picture.dimensions(), pixels: picture.into_raw() });
                }
                if let Some(out) = &state.out {
                    let _ = out.send(json!({ "t": "got", "d": display }));
                }
            }
            8 => return,
            _ => {}
        }
    }
}

impl Guest {
    /// `id`: eight hexadecimal digits, the same each time, so that it gets its place back
    pub fn join(host: String, port: u16, id: String) -> Guest {
        let state: Arc<Mutex<State>> = Arc::default();
        let (shared, name) = (state.clone(), host.clone());
        std::thread::spawn(move || {
            while !lock(&shared).over {
                match open(&name, port, &id) {
                    Ok(stream) => {
                        let copies = (stream.try_clone(), stream.try_clone());
                        if let (Ok(own), Ok(other)) = copies {
                            let (out, messages) = channel();
                            let _ = out.send(json!({ "t": "native" }));
                            {
                                let mut state = lock(&shared);
                                if state.over {
                                    return;
                                }
                                (state.connected, state.problem, state.seen, state.pictures) = (true, String::new(), Seen::default(), Default::default());
                                (state.socket, state.out) = (Some(own), Some(out));
                                state.count += 1;
                            }
                            let teller = std::thread::spawn(move || tell(other, messages));
                            hear(stream, &shared);
                            let mut state = lock(&shared);
                            (state.connected, state.out, state.seen, state.pictures) = (false, None, Seen::default(), Default::default());
                            state.socket.take().map(|s| s.shutdown(Shutdown::Both));
                            let ends = state.replaced;
                            drop(state);
                            let _ = teller.join();
                            if ends {
                                return;
                            }
                        }
                    }
                    Err(e) => lock(&shared).problem = e,
                }
                std::thread::sleep(Duration::from_millis(600));
            }
        });
        Guest { host, state, said: (0, None, String::new(), String::new()) }
    }

    pub fn seen(&self) -> Seen {
        lock(&self.state).seen.clone()
    }

    /// Whether there is a connection now, whether there was one before, and what is wrong
    pub fn standing(&self) -> (bool, bool, String) {
        let state = lock(&self.state);
        (state.connected, state.count > 0, state.problem.clone())
    }

    pub fn is_replaced(&self) -> bool {
        lock(&self.state).replaced
    }

    /// The newest picture of this display, if it is a new one
    pub fn picture(&self, display: usize) -> Option<Image> {
        lock(&self.state).pictures[display].take()
    }

    pub fn say(&self, message: Value) {
        if let Some(out) = &lock(&self.state).out {
            let _ = out.send(message);
        }
    }

    fn follow(&mut self) {
        let count = lock(&self.state).count;
        if self.said.0 != count {
            self.said = (count, None, String::new(), String::new());
        }
    }

    /// How large the window is, and which of its displays it shows: "show", "hide", "top", "bottom", "both"
    pub fn show(&mut self, size: (u32, u32), what: &str) {
        self.follow();
        if self.said.2 != what {
            self.say(json!({ "t": "show", "what": what, "buttons": false }));
            self.said.2 = what.into();
        }
        if self.said.1 != Some(size) {
            self.say(json!({ "t": "size", "w": size.0, "h": size.1 }));
            self.said.1 = Some(size);
        }
    }

    /// How far each target is pressed
    pub fn hold(&mut self, held: &[f32; TARGETS]) {
        self.follow();
        let held: Vec<f32> = held.iter().map(|h| (h * 256.0).round() / 256.0).collect();
        let message = json!({ "t": "held", "v": held });
        let text = message.to_string();
        if self.said.3 != text {
            self.say(message);
            self.said.3 = text;
        }
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.over = true;
        state.out = None;
        state.socket.take().map(|s| s.shutdown(Shutdown::Both));
    }
}

/// Pictures in a window, which have the rest of it black
#[derive(Default)]
pub struct View {
    size: (u32, u32),
    places: Vec<Place>,
    pictures: [Option<Image>; 2],
    pixels: Vec<u8>,
    stale: bool,
}

impl View {
    pub fn is_empty(&self) -> bool {
        !self.places.iter().any(|p| self.pictures[p.0].is_some())
    }

    pub fn put(&mut self, display: usize, picture: Image) {
        (self.pictures[display], self.stale) = (Some(picture), true);
    }

    pub fn place(&mut self, places: Vec<Place>) {
        if self.places != places {
            (self.places, self.stale) = (places, true);
            for display in 0..2 {
                if !self.places.iter().any(|p| p.0 == display) {
                    self.pictures[display] = None;
                }
            }
        }
    }

    /// It has to be drawn, whether anything is new or not.
    pub fn renew(&mut self) {
        self.stale = true;
    }

    /// The window as RGBA, if there is something new in it
    pub fn draw(&mut self, size: (u32, u32)) -> Option<&mut Vec<u8>> {
        if !std::mem::take(&mut self.stale) && self.size == size {
            return None;
        }
        self.size = size;
        let (width, height) = (size.0 as usize, size.1 as usize);
        self.pixels.clear();
        self.pixels.resize(width * height * 4, 0);
        self.pixels.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        for (display, [left, top, wide, high]) in &self.places {
            if let Some(picture) = &self.pictures[*display] {
                paint(picture, &mut self.pixels, (width, height), (*left as usize, *top as usize, *wide as usize, *high as usize));
            }
        }
        Some(&mut self.pixels)
    }
}

/// Puts a picture there, as large as that. Large pixels stay sharp.
fn paint(from: &Image, to: &mut [u8], (width, height): (usize, usize), (left, top, wide, high): (usize, usize, usize, usize)) {
    let (w, h) = (from.size.0 as usize, from.size.1 as usize);
    let (right, bottom) = ((left + wide).min(width), (top + high).min(height));
    if w == 0 || h == 0 || left >= right || top >= bottom || from.pixels.len() < w * h * 4 {
        return;
    }
    let sharp = wide >= 2 * w;
    // Which of its pixels, the next one, and of 256 how much of that
    let along = |at: usize, of: usize, size: usize| {
        if sharp {
            let n = (at * size / of).min(size - 1);
            return (n, n, 0);
        }
        let exact = (((at as f32 + 0.5) * size as f32 / of as f32) - 0.5).max(0.0);
        let n = (exact as usize).min(size - 1);
        (n, (n + 1).min(size - 1), ((exact - n as f32) * 256.0) as u32)
    };
    let columns: Vec<(usize, usize, u32)> = (left..right).map(|x| along(x - left, wide, w)).collect();
    let load = |x: usize, y: usize| { let p = &from.pixels[(y * w + x) * 4..]; u32::from_le_bytes([p[0], p[1], p[2], p[3]]) };
    let mix = |a: u32, b: u32, part: u32| {
        let two = |a: u32, b: u32| ((a & 0xff00ff) * (256 - part) + (b & 0xff00ff) * part) >> 8 & 0xff00ff;
        two(a, b) | two(a >> 8, b >> 8) << 8
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let rows = (bottom - top).div_ceil(threads);
    std::thread::scope(|s| {
        for (i, part) in to[top * width * 4..bottom * width * 4].chunks_mut(rows * width * 4).enumerate() {
            let columns = &columns;
            s.spawn(move || {
                for (j, line) in part.chunks_mut(width * 4).enumerate() {
                    let (y, below, down) = along(i * rows + j, high, h);
                    for (out, (x, next, across)) in line[left * 4..right * 4].chunks_exact_mut(4).zip(columns) {
                        let pixel = if sharp { load(*x, y) } else { mix(mix(load(*x, y), load(*next, y), *across), mix(load(*x, below), load(*next, below), *across), down) };
                        out.copy_from_slice(&(pixel | 0xff00_0000).to_le_bytes());
                    }
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let p = |t: &str| parse(t).map(|(h, p)| format!("{h} {p}")).unwrap_or_default();
        assert_eq!(p("http://192.168.1.5:5139/"), "192.168.1.5 5139");
        assert_eq!(p(" HTTP://pc.lan "), "pc.lan 80");
        assert_eq!(p("192.168.1.5"), "192.168.1.5 5139");
        assert_eq!(p("pc:6000/x?y"), "pc 6000");
        assert_eq!(p("http://[fe80::1%2]:77/"), "fe80::1%2 77");
        for wrong in ["", "https://pc", "ftp://pc", "http://", "pc:x", "pc:0", "a b"] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn pictures_are_painted_where_they_belong() {
        let mut view = View::default();
        let picture = Image { size: (2, 1), pixels: vec![255, 0, 0, 255, 0, 0, 255, 255] };
        view.place(vec![(0, [2, 1, 4, 2])]);
        assert!(view.is_empty());
        view.put(0, picture);
        let out = view.draw((8, 4)).unwrap().clone();
        let at = |x: usize, y: usize| &out[(y * 8 + x) * 4..][..3];
        assert_eq!([at(1, 1), at(2, 1), at(3, 2), at(4, 1), at(5, 2), at(6, 1), at(2, 3)], [&[0, 0, 0][..], &[255, 0, 0], &[255, 0, 0], &[0, 0, 255], &[0, 0, 255], &[0, 0, 0], &[0, 0, 0]]);
        assert!(view.draw((8, 4)).is_none() && view.draw((4, 2)).is_some());
        // Beyond the window, and smoothly
        view.place(vec![(0, [3, 0, 3, 9])]);
        assert!(view.draw((5, 4)).is_some());
        view.place(Vec::new());
        assert!(view.is_empty());
    }
}
