//! The page's server and its connections: HTTP for the page itself, then a WebSocket for fingers one way and buttons and
//! pictures the other way. Each connection has two threads of its own, so a slow one holds nobody up, least of all the game.
//!
//! What a page says, as JSON: {"t": "size", "w", "h"}, {"t": "show", "what", "buttons"}, {"t": "down" | "move" | "up", "i", "x", "y"},
//! {"t": "off"} (no finger is left), {"t": "got", "d"} (a picture was drawn), {"t": "here"}. Of gamepads that are connected
//! there (see `pads`): {"t": "pads", "l": [{"key", "id", "standard", "buttons", "axes", "own"}, ...]}, {"t": "held", "v"} (how far
//! each of `input::TARGETS` is pressed, by all of them), {"t": "guide"}. Another rfe says {"t": "native"} (it is no page, see `guest`)
//! and {"t": "home"} (its user wants the suspend menu).
//! What it is told: {"t": "scene", ...}, {"t": "maps", ...} (what gamepads' buttons do), {"t": "keys", "l": [[picture, left, top], ...]}, {"t": "here"}, {"t": "replaced"}; and
//! as bytes: 1, a number (little endian) and a button's picture (PNG), or 2, a display and its picture (JPEG).
use super::stream::{Encoded, Stream, DISPLAYS};
use super::pads::{self, Pad};
use super::{Config, SELF};
use crate::input::TARGETS;
use crate::dual::{self, Area, Arrangement, Console, Layout, Placed};
use crate::cores::Dirs;
use crate::netplay::find::{self, Notice};
use crate::netplay::identity;
use crate::sdl::Virtual;
use crate::settings::Settings;
use crate::setup::PadType;
use crate::touchpad::{self, lay_out, Face, Touchpad};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("../../assets/web/gamepad.html");

/// So many pages at most, and connections of all kinds
const MOST: usize = 16;
const MOST_CONNECTIONS: usize = 64;
/// What a request's head (with a cookie for each gamepad) and a message from the page may be long
const HEAD: usize = 64 << 10;
const MESSAGE: usize = 8 << 10;
/// A page says something at least each second. After this long without it is gone.
const SILENCE: Duration = Duration::from_millis(4000);
/// A gamepad whose connection was lost stays for this long: it may be back at once, and the game goes on.
const GRACE: Duration = Duration::from_millis(1500);
/// Whoever comes so soon after this began was there before.
const BACK: Duration = Duration::from_millis(4000);
/// To be raised if other versions of rfe could not be a gamepad any more
const PROTOCOL: u64 = 1;
/// The stylus is down for at least this long.
const TAP: Duration = Duration::from_millis(70);
/// So many pictures of a display may be on their way.
const AHEAD: u32 = 2;

/// Why nobody can get here
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

pub fn problem() -> Option<String> {
    lock(&PROBLEM).clone()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What rfe shows now, for one of the gamepads
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    /// The console has two screens.
    pub dual: bool,
    /// None: a menu is there, or no game is.
    pub game: Option<Game>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    /// The emulated pad, if this gamepad is somebody's
    pub pad: Option<PadType>,
    /// Another one was registered before it.
    pub second: bool,
    /// If its picture is two screens, one above the other
    pub console: Option<&'static Console>,
    /// Its picture's width by its height, as it is to be seen
    pub shape: f32,
}

/// Which displays the page shows
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Shows {
    #[default]
    Hide,
    Whole,
    Top,
    Bottom,
    Both,
}

impl Shows {
    fn read(text: &str) -> Shows {
        match text {
            "show" => Shows::Whole,
            "top" => Shows::Top,
            "bottom" => Shows::Bottom,
            "both" => Shows::Both,
            _ => Shows::Hide,
        }
    }
}

/// What is on the page, in a window of this size, and where the game's screens go
fn arrange(scene: &Scene, shows: Shows, buttons: bool, window: (u32, u32)) -> (Face, Vec<Placed>) {
    let Some(game) = &scene.game else { return (Face::Menu, Vec::new()) };
    let face = |shape: f32| match &game.pad {
        Some(pad) => Face::Game(pad.clone(), shape),
        None => Face::Bare(shape),
    };
    if shows == Shows::Hide {
        // As if there were a picture that leaves room for the largest buttons
        return (face(if window.0 >= window.1 { 0.3 } else { 10.0 }), Vec::new());
    }
    let whole = |room: Area| {
        let (w, h) = (room.2 as f32, room.3 as f32);
        let (wide, high) = (w.min(h * game.shape), h.min(w / game.shape));
        vec![Placed { part: dual::WHOLE, at: (room.0 + ((w - wide) / 2.0) as i32, room.1 + ((h - high) / 2.0) as i32, wide as i32, high as i32) }]
    };
    let layouts: &[Layout] = match (game.console, shows) {
        (None, _) => &[],
        (_, Shows::Top) => &[Layout::TopOnly],
        (_, Shows::Bottom) => &[Layout::BottomOnly],
        _ => &[Layout::TopBottom, Layout::LeftRight],
    };
    let fit = |shape: f32, place: &dyn Fn(Area) -> Vec<Placed>| {
        let face = if buttons { face(shape) } else { Face::Nothing };
        let (x, y, w, h) = lay_out(&face, window).room;
        (face, place((x, y, w as i32, h as i32)))
    };
    let Some(console) = game.console else { return fit(game.shape.max(0.1), &whole) };
    let area = |places: &[Placed]| places.iter().map(|p| p.at.2 as i64 * p.at.3 as i64).sum::<i64>();
    let all = layouts.iter().map(|layout| {
        let how = Arrangement { layout: *layout, ..Default::default() };
        fit(console.shape(how).unwrap_or(1.0), &|room| console.place(how, room, None).0)
    });
    all.reduce(|a, b| if area(&b.1) > area(&a.1) { b } else { a }).unwrap_or((Face::Nothing, Vec::new()))
}

/// The one screen of two (true: the upper one) that pages have to themselves, so that rfe need not show it: some show only
/// that, and none only the other
fn elsewhere(all: impl Iterator<Item = Shows>) -> Option<bool> {
    let (mut top, mut bottom) = (false, false);
    all.for_each(|s| (top, bottom) = (top | (s == Shows::Top), bottom | (s == Shows::Bottom)));
    (top != bottom).then_some(top)
}

/// Which of the displays this is
fn display(place: &Placed) -> usize {
    (place.part[1] > 0.0) as usize
}

struct State {
    /// Which of the connections that this gamepad has had is the one now
    connection: u64,
    /// Since when it has none
    gone: Option<Instant>,
    touch: Touchpad,
    /// Gamepads that are connected there, what is held on them, and as bits what was since somebody asked: it may be over.
    /// And whether the guide button was pressed
    others: Vec<Pad>,
    held: [f32; TARGETS],
    fresh: u32,
    guide: bool,
    /// It is another rfe, which wants to know what is played, whatever is connected there.
    native: bool,
    window: (u32, u32),
    shows: Shows,
    buttons: bool,
    scene: Scene,
    places: Vec<Placed>,
    /// The finger on the picture, and where it is. And the last that came down there, with when somebody first asked: it may
    /// be up already.
    pen: Option<(u64, (f32, f32))>,
    tapped: Option<((f32, f32), Option<Instant>)>,
    /// To be sent: what is where, the buttons, and the newest pictures
    news: Option<String>,
    maps: Option<String>,
    keys: bool,
    pictures: [Option<Encoded>; DISPLAYS],
    /// Sent, but not drawn yet
    ahead: [u32; DISPLAYS],
}

impl State {
    /// A bit for each display
    fn wanted(&self) -> u8 {
        if self.gone.is_some() { 0 } else { self.places.iter().map(|p| 1 << display(p)).sum() }
    }

    /// Has everything where it is to be now. `stream`: a display that others see already is there at once.
    fn renew(&mut self, stream: &Stream) {
        if self.window.0 == 0 || self.window.1 == 0 {
            return;
        }
        let before = self.wanted();
        let (face, places) = arrange(&self.scene, self.shows, self.buttons, self.window);
        self.touch.set(&face, self.window);
        if places != self.places {
            (self.places, self.pen, self.tapped) = (places, None, None);
        }
        for d in 0..DISPLAYS {
            match (before >> d & 1, self.wanted() >> d & 1) {
                (0, 1) => self.pictures[d] = stream.last(d),
                (_, 0) => self.pictures[d] = None,
                _ => {}
            }
        }
        let pictures: Vec<Value> = self.places.iter().map(|p| json!([display(p), p.at.0, p.at.1, p.at.2, p.at.3])).collect();
        let game = self.scene.game.as_ref();
        self.news = Some(json!({
            "t": "scene", "dual": self.scene.dual, "game": game.is_some(), "registered": game.is_some_and(|g| g.pad.is_some()), "second": game.is_some_and(|g| g.second), "pictures": pictures,
        }).to_string());
        self.keys = true;
    }

    /// What the gamepads there do, as that may be something else now
    fn renew_maps(&mut self) {
        if !self.others.is_empty() || self.native {
            self.maps = Some(pads::maps(&self.others, self.scene.game.as_ref().and_then(|g| g.pad.as_ref())));
        }
    }

    fn let_go(&mut self) {
        self.touch.let_go();
        (self.held, self.fresh, self.guide) = ([0.0; TARGETS], 0, false);
    }

    /// What is held, by fingers or on gamepads
    fn take(&mut self) -> touchpad::Held {
        let mut all = self.touch.take();
        for (target, far) in all.0.iter_mut().enumerate() {
            *far = far.max(self.held[target]).max((self.fresh >> target & 1) as f32);
        }
        self.fresh = 0;
        all
    }

    /// A message from the page. False: that is none.
    fn hear(&mut self, message: &Value, stream: &Stream) -> bool {
        let number = |key: &str| message[key].as_f64().filter(|n| n.is_finite());
        let finger = || Some((number("i")? as i64 as u64, (number("x")?, number("y")?)));
        match message["t"].as_str() {
            Some("size") => {
                let side = |key| number(key).map_or(0, |n| n.clamp(0.0, 8192.0) as u32);
                self.window = (side("w"), side("h"));
                self.renew(stream);
            }
            Some("show") => {
                (self.shows, self.buttons) = (Shows::read(message["what"].as_str().unwrap_or_default()), message["buttons"] != false);
                self.renew(stream);
            }
            Some("down") => {
                let Some((id, at)) = finger() else { return false };
                if self.touch.down(id, at) {
                    self.keys = true;
                } else if self.pen.is_none() {
                    let at = (at.0 as f32, at.1 as f32);
                    (self.pen, self.tapped) = (Some((id, at)), Some((at, None)));
                }
            }
            Some("move") => {
                let Some((id, at)) = finger() else { return false };
                match &mut self.pen {
                    Some(pen) if pen.0 == id => pen.1 = (at.0 as f32, at.1 as f32),
                    _ => self.keys |= self.touch.moved(id, at),
                }
            }
            Some("up") => {
                let Some(id) = number("i") else { return false };
                let id = id as i64 as u64;
                self.pen.take_if(|p| p.0 == id);
                self.keys |= self.touch.up(id);
            }
            Some("pads") => {
                let Some(all) = Pad::read_all(&message["l"]) else { return false };
                if all.is_empty() {
                    (self.held, self.fresh) = ([0.0; TARGETS], 0);
                }
                self.others = all;
                self.renew_maps();
            }
            Some("held") => {
                let Some(all) = message["v"].as_array().filter(|v| v.len() == TARGETS) else { return false };
                for (target, far) in all.iter().enumerate() {
                    self.held[target] = far.as_f64().map_or(0.0, |f| f.clamp(0.0, 1.0) as f32);
                    // A stick is where it is, and a trigger too.
                    if self.held[target] > 0.5 && target < 16 && !matches!(target, 12 | 13) {
                        self.fresh |= 1 << target;
                    }
                }
            }
            Some("guide") => self.guide = true,
            Some("home") => self.touch.home = true,
            Some("native") => {
                self.native = true;
                self.renew_maps();
            }
            Some("off") => {
                self.let_go();
                (self.pen, self.keys) = (None, true);
            }
            Some("got") => {
                if let Some(n) = number("d").and_then(|d| self.ahead.get_mut(d.max(0.0) as usize)) {
                    *n = n.saturating_sub(1);
                }
            }
            Some("here") => {}
            _ => return false,
        }
        true
    }

    fn lose(&mut self) {
        self.let_go();
        (self.gone, self.pen, self.tapped) = (Some(Instant::now()), None, None);
        self.pictures = Default::default();
    }

    /// Where the stylus is in the core's picture. A short touch lasts for some frames, as games need that.
    fn stylus(&mut self) -> Option<(i16, i16)> {
        if let Some((_, asked)) = &mut self.tapped {
            if asked.get_or_insert_with(Instant::now).elapsed() > TAP {
                self.tapped = None;
            }
        }
        let (x, y) = self.pen.map(|p| p.1).or(self.tapped.map(|t| t.0))?;
        dual::point(&self.places, x, y)
    }

    fn has_news(&self) -> bool {
        self.news.is_some() || self.maps.is_some() || self.keys || (0..DISPLAYS).any(|d| self.pictures[d].is_some() && self.ahead[d] < AHEAD)
    }
}

/// A gamepad on a page, also while its connection is lost for a moment
struct Client {
    /// The page made it up, and keeps it.
    id: String,
    state: Mutex<State>,
    wake: Condvar,
}

impl Client {
    /// What players know it by. The page says it too.
    fn name(&self) -> String {
        format!("#{}", self.id[..4].to_uppercase())
    }
}

struct Shared {
    stop: AtomicBool,
    stream: Stream,
    clients: Mutex<Vec<Arc<Client>>>,
    connections: AtomicUsize,
    /// All that are open, to be closed at the end
    sockets: Mutex<Vec<(u64, TcpStream)>>,
    /// The host that others know this one by
    host: Mutex<String>,
}

/// What a WebSocket has around a message of this kind (1: text, 2: bytes), and the message, from its parts
pub fn frame(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let length: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(length + 10);
    out.push(0x80 | kind);
    match length {
        0..=125 => out.push(length as u8),
        126..=0xffff => {
            out.push(126);
            out.extend((length as u16).to_be_bytes());
        }
        _ => {
            out.push(127);
            out.extend((length as u64).to_be_bytes());
        }
    }
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}

/// The next message from a page: its kind, and what it is. Err: it is not to go on.
fn read_frame(from: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let bad = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string());
    let mut head = [0; 2];
    from.read_exact(&mut head)?;
    // In one piece, and masked as all that browsers send
    if head[0] & 0xf0 != 0x80 || head[1] & 0x80 == 0 {
        return Err(bad("not a whole message"));
    }
    let length = match head[1] & 0x7f {
        126 => {
            let mut long = [0; 2];
            from.read_exact(&mut long)?;
            u16::from_be_bytes(long) as usize
        }
        127 => return Err(bad("too long")),
        n => n as usize,
    };
    if length > MESSAGE {
        return Err(bad("too long"));
    }
    let mut mask = [0; 4];
    from.read_exact(&mut mask)?;
    let mut data = vec![0; length];
    from.read_exact(&mut data)?;
    data.iter_mut().zip(mask.iter().cycle()).for_each(|(d, m)| *d ^= m);
    Ok((head[0] & 0xf, data))
}

struct Request {
    path: String,
    query: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn read(from: &mut impl Read) -> Option<Request> {
        let mut head = Vec::new();
        // Nothing of what follows is to be lost.
        let mut one = [0];
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() >= HEAD || from.read(&mut one).ok()? == 0 {
                return None;
            }
            head.push(one[0]);
        }
        let head = String::from_utf8(head).ok()?;
        let mut lines = head.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, target) = (first.next()?, first.next()?);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).collect();
        (method == "GET").then(|| Request { path: path.into(), query: query.into(), headers })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0 == name).map(|h| h.1.as_str())
    }

    /// Does this come from our own page? Any other that somebody here has open could reach us as well.
    fn is_ours(&self, host: &str) -> bool {
        let Some(origin) = self.header("origin") else { return true };
        let from = origin.split_once("://").map_or(origin, |o| o.1);
        [self.header("host").unwrap_or_default(), host].iter().any(|h| !h.is_empty() && h.eq_ignore_ascii_case(from))
    }
}

/// The page, with its texts in the user's language
fn page() -> String {
    let texts = json!({
        "show": t!("Show"), "hide": t!("Hide"), "top": t!("Top"), "bottom": t!("Bottom"), "both": t!("Both"),
        "screen": t!("Screen"), "buttons": t!("Show gamepad buttons"), "full": t!("Fullscreen"), "settings": t!("Settings"), "orientation": t!("Orientation"), "gamepad": t!("HTTP gamepad"), "quality": t!("Stream quality configurable on host"),
        "unregistered": t!("Gamepad not registered -- tap OK while RFE shows gamepad screen."),
        "lost": t!("Connection lost"), "again": t!("Reconnecting..."), "replaced": t!("This gamepad is open in another tab."), "here": t!("Use it here"),
        "pads": t!("Gamepads connected to this device work too. Press a button on one to see its settings."), "insecure": t!("This browser does not let this page use gamepads that are connected to this device."),
        "custom": t!("custom"), "customize": t!("Customize..."), "restore": t!("Restore defaults"), "press": t!("Press a button..."), "back": t!("Back"), "later": t!("Its buttons can be set once a game is running."),
        "odd": t!("This browser does not know this gamepad. Customize it if its buttons are wrong."), "none": t!("None"), "add": t!("Add"), "clear": t!("Clear"),
    });
    // Nothing in them can end the script.
    PAGE.replace("/*TEXTS*/{}", &texts.to_string().replace('<', "\\u003c"))
}

fn answer(mut to: &TcpStream, status: &str, kind: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n", body.len());
    let _ = to.write_all(head.as_bytes()).and_then(|_| to.write_all(body));
}

/// Waits for connections until `stop` closes.
fn listen(shared: Arc<Shared>, port: u16, stop: UnixStream) {
    let waits = |fds: &mut [libc::pollfd], ms: i32| unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
    let fd = |fd: i32| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    let begun = Instant::now();
    let listener = loop {
        match TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).or_else(|_| TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))) {
            Ok(listener) => break listener,
            // The process before this one may still have it.
            Err(e) if begun.elapsed() > Duration::from_millis(1500) => *lock(&PROBLEM) = Some(t!("Cannot use port {port}: {e}", port, e)),
            Err(_) => {}
        }
        if waits(&mut [fd(stop.as_raw_fd())], 300) != 0 {
            return;
        }
    };
    *lock(&PROBLEM) = None;
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    for number in 1.. {
        waits(&mut [fd(listener.as_raw_fd()), fd(stop.as_raw_fd())], -1);
        if shared.stop.load(Relaxed) {
            return;
        }
        let Ok((stream, _)) = listener.accept() else {
            // Out of files, maybe: not to be tried all the time
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        if shared.connections.fetch_add(1, Relaxed) >= MOST_CONNECTIONS {
            shared.connections.fetch_sub(1, Relaxed);
            continue;
        }
        if let Ok(copy) = stream.try_clone() {
            lock(&shared.sockets).push((number, copy));
        }
        let shared = shared.clone();
        std::thread::spawn(move || {
            if !shared.stop.load(Relaxed) {
                let _ = serve(&shared, number, &stream);
            }
            let _ = stream.shutdown(Shutdown::Both);
            lock(&shared.sockets).retain(|s| s.0 != number);
            shared.connections.fetch_sub(1, Relaxed);
        });
    }
}

fn serve(shared: &Arc<Shared>, number: u64, stream: &TcpStream) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(SILENCE))?;
    stream.set_write_timeout(Some(SILENCE))?;
    let Some(request) = Request::read(&mut { stream }) else { return Ok(()) };
    match request.path.as_str() {
        "/" => answer(stream, "200 OK", "text/html", page().as_bytes()),
        "/alive" => answer(stream, "200 OK", "text/plain", SELF.as_bytes()),
        "/ws" => {
            let id = request.query.strip_prefix("id=").filter(|i| i.len() == 8 && i.bytes().all(|b| b.is_ascii_hexdigit()));
            let is_socket = request.header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
            let (Some(id), Some(key), true) = (id, request.header("sec-websocket-key"), is_socket) else {
                answer(stream, "400 Bad Request", "text/plain", b"");
                return Ok(());
            };
            if !request.is_ours(&lock(&shared.host)) {
                answer(stream, "403 Forbidden", "text/plain", b"");
                return Ok(());
            }
            let Some(client) = shared.take_in(id, number) else {
                answer(stream, "503 Service Unavailable", "text/plain", b"");
                return Ok(());
            };
            let sum = { use sha1::{Digest, Sha1}; Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11")) };
            let sent = { stream }.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", super::to_base64(&sum)).as_bytes());
            if sent.is_ok() {
                std::thread::scope(|threads| {
                    threads.spawn(|| {
                        let _ = tell(&client, number, stream);
                        // The other one ends with it.
                        let _ = stream.shutdown(Shutdown::Both);
                    });
                    let _ = hear(shared, &client, number, stream);
                    let mut state = lock(&client.state);
                    if state.connection == number {
                        state.lose();
                    }
                    client.wake.notify_all();
                });
            } else if lock(&client.state).connection == number {
                lock(&client.state).lose();
            }
        }
        _ => answer(stream, "404 Not Found", "text/plain", b""),
    }
    Ok(())
}

/// Everything that the page says, until it is gone
fn hear(shared: &Shared, client: &Client, number: u64, stream: &TcpStream) -> std::io::Result<()> {
    let mut from = std::io::BufReader::new(stream);
    loop {
        let (kind, data) = read_frame(&mut from)?;
        match kind {
            1 => {
                let Ok(message) = serde_json::from_slice::<Value>(&data) else { return Ok(()) };
                let mut state = lock(&client.state);
                if state.connection != number || !state.hear(&message, &shared.stream) {
                    return Ok(());
                }
                if state.has_news() {
                    client.wake.notify_all();
                }
            }
            // It closes. The others are of no use to us.
            8 => return Ok(()),
            _ => {}
        }
    }
}

/// Everything that the page is told, until this is no longer its connection
fn tell(client: &Client, number: u64, mut stream: &TcpStream) -> std::io::Result<()> {
    // Buttons' pictures that it has, and where it has what
    let mut known: HashSet<u64> = HashSet::new();
    let mut shown: Vec<(u64, (i32, i32))> = Vec::new();
    let mut spoke = Instant::now();
    loop {
        let mut state = lock(&client.state);
        while state.connection == number && state.gone.is_none() && !state.has_news() && spoke.elapsed() < Duration::from_secs(1) {
            state = client.wake.wait_timeout(state, Duration::from_secs(1).saturating_sub(spoke.elapsed())).unwrap_or_else(|e| e.into_inner()).0;
        }
        if state.connection != number {
            drop(state);
            return stream.write_all(&frame(1, &[br#"{"t":"replaced"}"#]));
        }
        if state.gone.is_some() {
            return Ok(());
        }
        let (news, maps) = (state.news.take(), state.maps.take());
        let layers = std::mem::take(&mut state.keys).then(|| state.touch.layers());
        let mut pictures: [Option<Encoded>; DISPLAYS] = Default::default();
        for d in 0..DISPLAYS {
            if state.ahead[d] < AHEAD {
                pictures[d] = state.pictures[d].take();
                state.ahead[d] += pictures[d].is_some() as u32;
            }
        }
        drop(state);
        let mut out = Vec::new();
        // First, as it is needed for what is to be done then
        maps.iter().chain(&news).for_each(|n| out.extend(frame(1, &[n.as_bytes()])));
        if let Some(layers) = layers {
            let now: Vec<_> = layers.iter().map(|l| (l.id, l.at)).collect();
            if now != shown || news.is_some() {
                for layer in layers.into_iter().filter(|l| known.insert(l.id)) {
                    out.extend(frame(2, &[&[1], &(layer.id as u32).to_le_bytes(), &touchpad::png(layer.pixels.to_vec(), layer.size)]));
                }
                let keys: Vec<Value> = now.iter().map(|(id, at)| json!([*id as u32, at.0, at.1])).collect();
                out.extend(frame(1, &[json!({ "t": "keys", "l": keys }).to_string().as_bytes()]));
                shown = now;
            }
        }
        if out.is_empty() && spoke.elapsed() >= Duration::from_secs(1) {
            out = frame(1, &[br#"{"t":"here"}"#]);
        }
        if !out.is_empty() {
            stream.write_all(&out)?;
            spoke = Instant::now();
        }
        for picture in pictures.into_iter().flatten() {
            stream.write_all(&picture)?;
            spoke = Instant::now();
        }
    }
}

impl Shared {
    /// A page has come, maybe back. None: there are too many.
    fn take_in(&self, id: &str, number: u64) -> Option<Arc<Client>> {
        let mut clients = lock(&self.clients);
        let client = match clients.iter().find(|c| c.id.eq_ignore_ascii_case(id)) {
            Some(client) => client.clone(),
            None if clients.len() >= MOST => return None,
            None => {
                let state = State {
                    connection: 0, gone: None, touch: Touchpad::new(), others: Vec::new(), held: [0.0; TARGETS], fresh: 0, guide: false, native: false, window: (0, 0), shows: Shows::Hide, buttons: true, scene: Scene::default(), places: Vec::new(), pen: None, tapped: None,
                    news: None, maps: None, keys: false, pictures: Default::default(), ahead: [0; DISPLAYS],
                };
                clients.push(Arc::new(Client { id: id.into(), state: Mutex::new(state), wake: Condvar::new() }));
                clients.last()?.clone()
            }
        };
        let mut state = lock(&client.state);
        state.let_go();
        (state.others, state.maps, state.native) = (Vec::new(), None, false);
        // It says anew how large it is and what it shows. Until then that is what it was, or the window would flicker.
        (state.connection, state.gone, state.window, state.places, state.ahead) = (number, None, (0, 0), Vec::new(), [0; DISPLAYS]);
        (state.pen, state.tapped, state.news, state.keys, state.pictures) = (None, None, None, false, Default::default());
        client.wake.notify_all();
        drop(state);
        Some(client)
    }

    /// Everyone who shows this display gets the same.
    fn give(&self, display: usize, picture: &Encoded) {
        for client in lock(&self.clients).iter() {
            let mut state = lock(&client.state);
            if state.wanted() >> display & 1 == 1 {
                state.pictures[display] = Some(picture.clone());
                if state.has_news() {
                    client.wake.notify_all();
                }
            }
        }
    }
}

/// While it runs
struct Running {
    shared: Arc<Shared>,
    /// Closing it wakes the thread that listens.
    stop: Option<UnixStream>,
    listener: Option<JoinHandle<()>>,
    encoder: Option<JoinHandle<()>>,
    since: Instant,
    /// Where others ask who is there, as for netplay, and when that was tried last: the process before this one may have it.
    asked: (Option<UdpSocket>, Option<Instant>),
}

impl Running {
    fn start(config: &Config) -> std::io::Result<Running> {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false), stream: Stream::new(), clients: Mutex::default(), connections: AtomicUsize::new(0), sockets: Mutex::default(), host: Mutex::default(),
        });
        let (stop, theirs) = UnixStream::pair()?;
        let (port, own) = (config.port, shared.clone());
        let listener = std::thread::Builder::new().name("http".into()).spawn(move || listen(own, port, theirs))?;
        let own = shared.clone();
        let encoder = std::thread::Builder::new().name("http pictures".into()).spawn(move || own.stream.run(|d, p| own.give(d, p)))?;
        Ok(Running { shared, stop: Some(stop), listener: Some(listener), encoder: Some(encoder), since: Instant::now(), asked: (None, None) })
    }

    /// Tells whoever looks for hosts of HTTP gamepads.
    fn answer(&mut self, notice: impl Fn() -> Notice) {
        let (socket, tried) = &mut self.asked;
        if socket.is_none() && tried.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
            *tried = Some(Instant::now());
            let open = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, super::PORT)).or_else(|_| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, super::PORT)));
            *socket = open.ok().filter(|s| s.set_nonblocking(true).is_ok());
        }
        let Some(socket) = socket else { return };
        let mut data = [0; 256];
        // Not for ever, whoever sends what
        for _ in 0..16 {
            let Ok((n, from)) = socket.recv_from(&mut data) else { return };
            if let Some(answer) = find::answer(&data[..n], &notice) {
                let _ = socket.send_to(&answer, from);
            }
        }
    }
}

impl Drop for Running {
    /// The port is free afterwards: the next process of rfe wants it.
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        self.shared.stream.finish();
        self.stop = None;
        self.listener.take().map(JoinHandle::join);
        self.encoder.take().map(JoinHandle::join);
        lock(&self.shared.sockets).drain(..).for_each(|s| drop(s.1.shutdown(Shutdown::Both)));
    }
}

/// All of it, from the main thread's side. It has to go before SDL does.
pub struct Web {
    config: Config,
    /// The number of changes to the settings when they were read
    changes: Option<u32>,
    running: Option<Running>,
    /// What the gamepad setup shows, and since when that is known: the address may change
    sign: Option<(Instant, Option<super::Sign>)>,
    pads: Vec<(Arc<Client>, Virtual)>,
    /// Those that came (true) and went, for the user to know
    pub news: Vec<(bool, String)>,
    /// What is said to those that look for hosts: its name, and what is played
    dirs: Dirs,
    pub game: String,
    /// The screen of a DS or 3DS that only pages show: the upper one?
    pub elsewhere: Option<bool>,
}

impl Web {
    pub fn new(dirs: &Dirs) -> Web {
        Web { config: Config::default(), changes: None, running: None, sign: None, pads: Vec::new(), news: Vec::new(), dirs: dirs.clone(), game: String::new(), elsewhere: None }
    }

    /// Follows the settings, and has gamepads come and go. `scene`: what the one with this number is to show. Returns who
    /// wants the pause menu.
    pub fn tend(&mut self, settings: &Settings, scene: impl Fn(u32) -> Scene) -> Option<u32> {
        self.follow(settings);
        self.elsewhere = None;
        let running = self.running.as_mut()?;
        running.answer(|| Notice { lobby: super::number(), host: identity::own(&self.dirs).name, game: self.game.clone(), players: self.pads.len(), tcp: true, port: self.config.port, protocol: PROTOCOL });
        let running = &*running;
        let shared = &running.shared;
        let clients = {
            let mut all = lock(&shared.clients);
            all.retain(|c| lock(&c.state).gone.is_none_or(|t| t.elapsed() < GRACE));
            all.clone()
        };
        let news = &mut self.news;
        self.pads.retain(|(c, pad)| {
            let there = clients.iter().any(|o| Arc::ptr_eq(o, c));
            if !there {
                news.push((false, c.name()));
            }
            pad.is_there() && there
        });
        let mut home = None;
        let mut wanted = 0;
        let mut shows = Vec::new();
        for client in &clients {
            if !self.pads.iter().any(|p| Arc::ptr_eq(&p.0, client)) {
                match Virtual::attach(&client.name(), touchpad::WEB_IDS) {
                    Ok(pad) => {
                        // Each game is a new process, and whoever was there before is back at once.
                        if running.since.elapsed() > BACK {
                            self.news.push((true, client.name()));
                        }
                        self.pads.push((client.clone(), pad));
                    }
                    Err(e) => {
                        eprintln!("rfe: HTTP gamepad: {e}");
                        continue;
                    }
                }
            }
            let Some((_, pad)) = self.pads.iter().find(|p| Arc::ptr_eq(&p.0, client)) else { continue };
            let scene = scene(pad.id);
            let mut state = lock(&client.state);
            pad.press(&state.take());
            let guide = std::mem::take(&mut state.guide) && settings.pause_by().guide;
            if std::mem::take(&mut state.touch.home) || guide {
                home = Some(pad.id);
            }
            // The first is for a page that has just said how large it is, and nothing came of that as there was no scene yet.
            if state.scene != scene {
                state.scene = scene;
                state.renew(&shared.stream);
                state.renew_maps();
                client.wake.notify_all();
            }
            wanted |= state.wanted();
            if state.scene.dual {
                shows.push(state.shows);
            }
        }
        self.elsewhere = elsewhere(shows.into_iter());
        shared.stream.want(wanted);
        home
    }

    fn follow(&mut self, settings: &Settings) {
        let changes = crate::settings::changes();
        if self.changes.replace(changes) != Some(changes) {
            self.set(settings.web());
        }
    }

    fn set(&mut self, config: Config) {
        self.sign = None;
        // Not for Android yet, where rfe does not go on in the background.
        let config = Config { on: config.on && !cfg!(target_os = "android"), ..config };
        if !config.on || config.port != self.config.port {
            // Everyone is disconnected and the port is free, at once.
            self.news.extend(self.pads.drain(..).map(|(c, _)| (false, c.name())));
            self.running = None;
            *lock(&PROBLEM) = None;
        }
        if config.on && self.running.is_none() {
            match Running::start(&config) {
                Ok(running) => self.running = Some(running),
                Err(e) => *lock(&PROBLEM) = Some(e.to_string()),
            }
        }
        if let Some(running) = &self.running {
            *lock(&running.shared.host) = config.url().split_once("://").map_or("", |u| u.1.trim_end_matches('/')).to_string();
            running.shared.stream.set(config.rate, config.scale);
        }
        self.config = config;
    }

    /// Where the player with this gamepad touches the game's picture
    pub fn stylus(&self, id: u32) -> Option<(i16, i16)> {
        let (client, _) = self.pads.iter().find(|p| p.1.id == id)?;
        let mut state = lock(&client.state);
        state.stylus()
    }

    /// Where the game's pictures go to, if somebody shows them
    pub fn stream(&self) -> Option<Pictures> {
        self.running.as_ref().map(|r| Pictures(r.shared.clone()))
    }

    pub fn sign(&mut self, settings: &Settings) -> Option<super::Sign> {
        self.follow(settings);
        if self.sign.as_ref().is_none_or(|s| s.0.elapsed() > Duration::from_secs(2)) {
            self.sign = Some((Instant::now(), super::Sign::of(&self.config)));
        }
        self.sign.as_ref()?.1.clone()
    }
}

/// `Stream` for whoever draws the game
#[derive(Clone)]
pub struct Pictures(Arc<Shared>);

impl std::ops::Deref for Pictures {
    type Target = Stream;

    fn deref(&self) -> &Stream {
        &self.0.stream
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::Setup;

    fn pad(system: &str) -> PadType {
        Setup::new(system, "", &[], &[]).ports[0][0].clone()
    }

    fn scene(system: &str, registered: bool) -> Scene {
        let console = dual::console(system);
        Scene { dual: console.is_some(), game: Some(Game { pad: registered.then(|| pad(system)), second: false, console, shape: if console.is_some() { 0.667 } else { 4.0 / 3.0 } }) }
    }

    const PHONES: [(u32, u32); 3] = [(2400, 1080), (1080, 2300), (1536, 2048)];

    #[test]
    fn arranging() {
        for window in PHONES {
            assert_eq!(arrange(&Scene::default(), Shows::Both, false, window), (Face::Menu, Vec::new()));
            let (face, places) = arrange(&scene("snes", true), Shows::Hide, false, window);
            // Without a picture there are always buttons.
            assert!(matches!(face, Face::Game(..)) && places.is_empty());
            for (system, shows, displays) in [("snes", Shows::Whole, vec![0]), ("snes", Shows::Bottom, vec![0]), ("nds", Shows::Top, vec![0]), ("nds", Shows::Bottom, vec![1]), ("nds", Shows::Both, vec![0, 1]), ("3ds", Shows::Whole, vec![0, 1])] {
                for (registered, buttons) in [(true, true), (true, false), (false, true)] {
                    let (face, places) = arrange(&scene(system, registered), shows, buttons, window);
                    assert_eq!(places.iter().map(display).collect::<Vec<_>>(), displays, "{system} {shows:?}");
                    assert_eq!(face == Face::Nothing, !buttons);
                    // Beside all buttons
                    let laid = lay_out(&face, window);
                    for p in &places {
                        assert!(p.at.0 >= laid.room.0 && p.at.1 >= laid.room.1 && p.at.0 + p.at.2 <= laid.room.0 + laid.room.2 as i32 && p.at.1 + p.at.3 <= laid.room.1 + laid.room.3 as i32, "{system} {window:?} {p:?}");
                        assert!(p.at.2 > 300, "{system} {window:?} {p:?}");
                    }
                }
            }
        }
        // As large as it can be
        assert_eq!(arrange(&scene("nds", true), Shows::Bottom, false, (2400, 1080)).1[0].at, (480, 0, 1440, 1080));
    }

    #[test]
    fn one_screen_elsewhere() {
        use Shows::*;
        for (all, expected) in [(vec![], None), (vec![Hide, Both], None), (vec![Bottom], Some(false)), (vec![Top, Hide, Both, Top], Some(true)), (vec![Top, Bottom], None)] {
            assert_eq!(elsewhere(all.iter().copied()), expected, "{all:?}");
        }
    }

    fn sent(kind: u8, data: &[u8]) -> Vec<u8> {
        let mut out = frame(kind, &[data]);
        let mask = [1, 2, 3, 4];
        let start = out.len() - data.len();
        out[1] |= 0x80;
        out[start..].iter_mut().zip(mask.iter().cycle()).for_each(|(d, m)| *d ^= m);
        out.splice(start..start, mask);
        out
    }

    #[test]
    fn frames() {
        for length in [0, 5, 125, 126, 1000] {
            let data = vec![b'x'; length];
            assert_eq!(read_frame(&mut &sent(1, &data)[..]).unwrap(), (1, data));
        }
        assert!(read_frame(&mut &sent(1, &[0; MESSAGE + 1])[..]).is_err());
        assert!(read_frame(&mut &frame(1, &[b"not masked"])[..]).is_err());
        assert_eq!(frame(2, &[&[0; 40000], &[0; 40000]])[..10], [0x82, 127, 0, 0, 0, 0, 0, 1, 0x38, 0x80]);
    }

    #[test]
    fn requests() {
        let read = |text: &str| Request::read(&mut text.as_bytes());
        let ours = |origin: &str| read(&format!("GET /ws?id=1 HTTP/1.1\r\nHost: 192.168.1.5:5139\r\n{origin}\r\n\r\n")).unwrap().is_ours("pc.lan");
        assert!(ours("X: y") && ours("Origin: http://192.168.1.5:5139") && ours("origin: https://PC.lan"));
        assert!(!ours("Origin: http://evil.example") && !ours("Origin: null") && !ours("Origin: http://192.168.1.5"));
        assert!(read("POST / HTTP/1.1\r\n\r\n").is_none() && read("GET / HT").is_none());
        assert!(read(&format!("GET / HTTP/1.1\r\nA: {}\r\n\r\n", "x".repeat(HEAD))).is_none());
        assert!(page().contains("Use it here") && !page().contains("/*TEXTS*/{}"));
    }

    /// With a server and a page's side of the connection
    struct Page {
        stream: TcpStream,
    }

    impl Page {
        fn open(port: u16, id: &str, origin: &str) -> (Page, String) {
            let mut stream = (0..200).find_map(|_| { std::thread::sleep(Duration::from_millis(5)); TcpStream::connect((Ipv4Addr::LOCALHOST, port)).ok() }).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            stream.write_all(format!("GET /ws?id={id} HTTP/1.1\r\nHost: a\r\nOrigin: {origin}\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").as_bytes()).unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut one = [0];
                stream.read_exact(&mut one).unwrap();
                head.push(one[0]);
            }
            (Page { stream }, String::from_utf8(head).unwrap())
        }

        fn say(&mut self, message: Value) {
            self.stream.write_all(&sent(1, message.to_string().as_bytes())).unwrap();
        }

        /// The next message that is of interest
        fn hear(&mut self, is: impl Fn(u8, &[u8]) -> bool) -> Vec<u8> {
            loop {
                let mut head = [0; 2];
                self.stream.read_exact(&mut head).unwrap();
                let mut length = vec![0; match head[1] { 126 => 2, 127 => 8, _ => 0 }];
                self.stream.read_exact(&mut length).unwrap();
                let length = if length.is_empty() { head[1] as usize } else { length.iter().fold(0, |n, b| n << 8 | *b as usize) };
                let mut data = vec![0; length];
                self.stream.read_exact(&mut data).unwrap();
                if is(head[0] & 0xf, &data) {
                    return data;
                }
            }
        }

        fn told(&mut self, what: &str) -> Value {
            let what = format!("\"t\":\"{what}\"");
            serde_json::from_slice(&self.hear(|kind, data| kind == 1 && String::from_utf8_lossy(data).contains(&what))).unwrap()
        }
    }

    #[test]
    fn connections() {
        use crate::webpad::stream::Raw;
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        let running = Running::start(&Config { port, ..Default::default() }).unwrap();
        let shared = running.shared.clone();
        assert!(Page::open(port, "0123abcd", "http://evil.example").1.contains(" 403 "));
        assert!(Page::open(port, "../..", "http://a").1.contains(" 400 "));
        let (mut one, head) = Page::open(port, "0123abcd", "http://a");
        assert!(head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{head}");
        let (mut two, _) = Page::open(port, "11111111", "http://a");
        let clients = lock(&shared.clients).clone();
        assert_eq!(clients.iter().map(|c| c.name()).collect::<Vec<_>>(), ["#0123", "#1111"]);
        for page in [&mut one, &mut two] {
            page.say(json!({ "t": "size", "w": 2400, "h": 1080 }));
            assert_eq!(page.told("scene")["game"], false);
            assert!(page.told("keys")["l"].as_array().unwrap().len() > 4);
        }
        for c in &clients {
            let mut state = lock(&c.state);
            state.scene = scene("nds", true);
            state.renew(&shared.stream);
            c.wake.notify_all();
        }
        one.say(json!({ "t": "show", "what": "bottom", "buttons": false }));
        two.say(json!({ "t": "show", "what": "both", "buttons": true }));
        while one.told("scene")["pictures"].as_array().unwrap().len() != 1 {}
        while two.told("scene")["pictures"].as_array().unwrap().len() != 2 {}
        assert_eq!([0, 1].map(|i: usize| lock(&clients[i].state).wanted()), [2, 3]);
        shared.stream.want(3);
        // The same picture for both of them
        shared.stream.put(1, Raw { pixels: vec![90; 256 * 192 * 4], size: (256, 192), shrink: 1, rotation: 0 });
        let of_lower = |kind: u8, data: &[u8]| kind == 2 && data[..2] == [2, 1];
        assert_eq!(one.hear(of_lower), two.hear(of_lower));
        // A finger on it: the lower screen's middle is three quarters down.
        one.say(json!({ "t": "down", "i": 5, "x": 1200, "y": 540 }));
        one.say(json!({ "t": "up", "i": 5 }));
        // It was quicker than anyone asked.
        assert!((0..500).any(|_| { std::thread::sleep(Duration::from_millis(2)); let state = lock(&clients[0].state); state.tapped.is_some() && state.pen.is_none() }));
        let at = (0..500).find_map(|_| { std::thread::sleep(Duration::from_millis(2)); lock(&clients[0].state).stylus() }).unwrap();
        assert!(at.0.abs() < 200 && (at.1 - 16384).abs() < 200, "{at:?}");
        assert_eq!(lock(&clients[0].state).stylus(), Some(at));
        std::thread::sleep(TAP);
        assert!(lock(&clients[0].state).stylus().is_none());
        // The same gamepad again, in another tab
        let (_again, _) = Page::open(port, "0123ABCD", "http://a");
        one.told("replaced");
        assert_eq!(lock(&shared.clients).len(), 2);
        // Gone, but not at once
        drop(two);
        assert!((0..500).any(|_| { std::thread::sleep(Duration::from_millis(2)); lock(&clients[1].state).gone.is_some() }));
        assert_eq!(lock(&clients[1].state).wanted(), 0);
        drop(running);
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    }
}
