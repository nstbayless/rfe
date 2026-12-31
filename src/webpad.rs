//! The HTTP gamepad: a page that rfe serves, which is a gamepad on whatever has a browser, usually a phone. It can show the
//! game too, or one screen of a DS or 3DS. To the rest of rfe it is a gamepad like any (`Model::is_web`), which SDL is made
//! to believe in. What is on it and what fingers do is touchpad.rs's, as on Android; the page (assets/web/gamepad.html)
//! only draws, and says where its fingers are.
//!
//! This has what the settings are and how others get here; `server` has the connections, `stream` the pictures.
mod guest;
mod pads;
mod server;
pub mod stream;

pub use guest::{parse, Guest, Image, Seen, View};
pub use pads::in_menus;
pub use server::{problem, Game, Pictures, Scene, Web};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const PORT: u16 = 5139;

/// How others are told where the page is
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Display {
    #[default]
    Qr,
    Url,
    Both,
}

const DISPLAYS: [(Display, &str, &str); 3] = [(Display::Qr, "qr", mark!("QR only")), (Display::Url, "url", mark!("URL")), (Display::Both, "qr+url", mark!("QR+URL"))];

impl Display {
    pub fn all() -> impl Iterator<Item = Display> {
        DISPLAYS.iter().map(|d| d.0)
    }

    pub fn id(self) -> &'static str {
        DISPLAYS[self as usize].1
    }

    pub fn from_id(id: &str) -> Display {
        DISPLAYS.iter().find(|d| d.1 == id).map_or_else(Display::default, |d| d.0)
    }

    pub fn name(self) -> &'static str {
        crate::text::of(DISPLAYS[self as usize].2)
    }
}

/// How many of the game's frames are sent
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rate {
    /// One of so many
    Each(u32),
    /// One in so many milliseconds
    Every(u32),
}

pub const RATES: [Rate; 13] = [
    Rate::Each(1), Rate::Each(2), Rate::Each(3), Rate::Each(4), Rate::Each(6), Rate::Each(8), Rate::Each(12), Rate::Each(15), Rate::Every(500), Rate::Every(1000), Rate::Every(2000), Rate::Every(3000), Rate::Every(5000),
];

impl Rate {
    /// As it is stored: "max", "1:2", "0.5 s"
    pub fn id(self) -> String {
        match self {
            Rate::Each(1) => "max".into(),
            Rate::Each(n) => format!("1:{n}"),
            Rate::Every(ms) => format!("{} s", ms as f64 / 1000.0),
        }
    }

    pub fn from_id(id: &str) -> Rate {
        RATES.into_iter().find(|r| r.id() == id).unwrap_or(RATES[0])
    }

    pub fn name(self) -> String {
        if self == RATES[0] { t!("Max").into() } else { self.id() }
    }
}

/// The pictures are so many times smaller than the core's.
pub const SCALES: [u32; 5] = [1, 2, 3, 4, 8];

pub fn scale_name(scale: u32) -> String {
    match scale {
        1 => "100%".into(),
        2 => "50%".into(),
        n => format!("1/{n}"),
    }
}

/// The next of these, or the one before; None: once around
pub fn turned<T: PartialEq + Copy>(all: &[T], now: T, up: Option<bool>) -> T {
    let at = all.iter().position(|v| *v == now).unwrap_or(0);
    all[match up {
        None => (at + 1) % all.len(),
        Some(true) => (at + 1).min(all.len() - 1),
        Some(false) => at.saturating_sub(1),
    }]
}

/// What the page's address has for this device
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Hostname {
    /// Its address in the local network
    #[default]
    Automatic,
    /// Whatever address this network interface has at the time
    Interface(String),
    /// A name or an address, maybe with a port
    Typed(String),
}

/// A network interface with an address that others may reach
#[derive(Clone, Debug, PartialEq)]
pub struct Interface {
    pub name: String,
    pub address: IpAddr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub on: bool,
    pub port: u16,
    pub host: Hostname,
    pub display: Display,
    pub scale: u32,
    pub rate: Rate,
}

impl Default for Config {
    fn default() -> Config {
        Config { on: false, port: PORT, host: Hostname::Automatic, display: Display::default(), scale: 1, rate: RATES[0] }
    }
}

/// "http://" or what was typed instead, the host, and its port if it has one
fn parts(typed: &str) -> (&'static str, &str, Option<u16>) {
    let typed = typed.trim();
    let (scheme, rest) = match typed.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("https") => ("https://", rest),
        Some((_, rest)) => ("http://", rest),
        None => ("http://", typed),
    };
    let rest = rest.split('/').next().unwrap_or_default();
    match rest.rsplit_once(':') {
        // Not the last part of an IPv6 address
        Some((host, port)) if (!host.contains(':') || host.ends_with(']')) && port.parse::<u16>().is_ok_and(|p| p > 0) => (scheme, host, port.parse().ok()),
        _ => (scheme, rest, None),
    }
}

impl Config {
    /// What was typed for the host, if it can be one. Nothing: automatic
    pub fn host_from(typed: &str) -> Result<Hostname, String> {
        let typed = typed.trim();
        let is_v6 = |a: &str| a.parse::<std::net::Ipv6Addr>().is_ok();
        let (_, host, _) = parts(typed);
        let fine = match host.strip_prefix('[') {
            Some(rest) => rest.strip_suffix(']').is_some_and(is_v6),
            None => !host.is_empty() && host.chars().all(|c| c.is_alphanumeric() || "-._".contains(c)),
        };
        match typed {
            "" => Ok(Hostname::Automatic),
            _ if is_v6(typed) => Ok(Hostname::Typed(format!("[{typed}]"))),
            _ if fine => Ok(Hostname::Typed(typed.trim_end_matches('/').into())),
            _ => Err(t!("“{typed}” is not a valid hostname.", typed)),
        }
    }

    pub fn port_from(typed: &str) -> Result<u16, String> {
        match typed.trim() {
            "" => Ok(PORT),
            typed => typed.parse().ok().filter(|p| *p > 0).ok_or_else(|| t!("“{typed}” is not a valid port.", typed)),
        }
    }

    /// The host as the settings show it: an interface with the address that it has now
    pub fn shown_host(&self) -> String {
        match &self.host {
            Hostname::Automatic => local_address(),
            Hostname::Typed(host) => host.clone(),
            Hostname::Interface(name) => match interfaces().into_iter().find(|i| i.name == *name) {
                Some(i) => i.shown(),
                None => t!("{name} - no address", name),
            },
        }
    }

    fn url_at(&self, host: &str) -> String {
        let (scheme, host, port) = parts(host);
        // One behind something else that has https is not at our port.
        let usual = if scheme == "https://" { 443 } else { 80 };
        let port = port.unwrap_or(if scheme == "https://" { usual } else { self.port });
        let port = if port == usual { String::new() } else { format!(":{port}") };
        format!("{scheme}{host}{port}/")
    }

    /// Where others find the page. An interface that has no address now is of no use.
    pub fn url(&self) -> String {
        self.url_at(&match &self.host {
            Hostname::Typed(host) => host.clone(),
            Hostname::Interface(name) => interfaces().into_iter().find(|i| i.name == *name).map_or_else(local_address, |i| i.host()),
            Hostname::Automatic => local_address(),
        })
    }
}

impl Interface {
    /// As in "wlan0 - 192.168.1.5"
    pub fn shown(&self) -> String {
        format!("{} - {}", self.name, self.address)
    }

    /// As an address has it
    fn host(&self) -> String {
        if self.address.is_ipv6() { format!("[{}]", self.address) } else { self.address.to_string() }
    }
}

/// What this device calls itself, which may be known in the network or in a VPN
pub fn system_name() -> Option<String> {
    let mut name = [0u8; 256];
    let known = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) } == 0;
    let name = String::from_utf8_lossy(name.split(|b| *b == 0).next()?).into_owned();
    (known && !name.is_empty() && name != "localhost" && matches!(Config::host_from(&name), Ok(Hostname::Typed(_)))).then_some(name)
}

/// Is it in a network at home, and not in a VPN such as Tailscale's (100.64.0.0/10)?
fn is_home(a: &Ipv4Addr) -> bool {
    a.is_private()
}

/// The best of this device's addresses: the one it goes out by if that is in a home network
fn choose(out: Option<Ipv4Addr>, all: &[Ipv4Addr]) -> Ipv4Addr {
    out.filter(is_home).or_else(|| all.iter().copied().find(is_home)).or(out).or(all.first().copied()).unwrap_or(Ipv4Addr::LOCALHOST)
}

/// This device's address in the local network
pub fn local_address() -> String {
    static KNOWN: Mutex<Option<(Instant, String)>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, address)) = known.as_ref().filter(|k| k.0.elapsed() < Duration::from_secs(5)) {
        return address.clone();
    }
    // Nothing is sent: it only asks which way that would be.
    let out = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|s| s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).and_then(|_| s.local_addr())).ok();
    let out = out.and_then(|a| if let IpAddr::V4(a) = a.ip() { Some(a) } else { None });
    let all: Vec<Ipv4Addr> = interfaces().iter().filter_map(|i| if let IpAddr::V4(a) = i.address { Some(a) } else { None }).collect();
    let address = choose(out, &all).to_string();
    *known = Some((Instant::now(), address.clone()));
    address
}

/// All that have an address now, each with one: an IPv4 address if there is one
pub fn interfaces() -> Vec<Interface> {
    let mut all: Vec<Interface> = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return all;
    }
    let mut at = list;
    while let Some(i) = unsafe { at.as_ref() } {
        at = i.ifa_next;
        let has = |flag: libc::c_int| i.ifa_flags as libc::c_int & flag != 0;
        let Some(addr) = (unsafe { i.ifa_addr.as_ref() }).filter(|_| has(libc::IFF_UP) && has(libc::IFF_RUNNING) && !has(libc::IFF_LOOPBACK)) else { continue };
        let address = match addr.sa_family as libc::c_int {
            libc::AF_INET => IpAddr::from(Ipv4Addr::from(u32::from_be(unsafe { &*i.ifa_addr.cast::<libc::sockaddr_in>() }.sin_addr.s_addr))),
            libc::AF_INET6 => IpAddr::from(unsafe { &*i.ifa_addr.cast::<libc::sockaddr_in6>() }.sin6_addr.s6_addr),
            _ => continue,
        };
        // Browsers cannot be told which way a link-local one is.
        if matches!(address, IpAddr::V6(a) if a.is_unicast_link_local()) {
            continue;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(i.ifa_name) }.to_string_lossy().into_owned();
        match all.iter_mut().find(|o| o.name == name) {
            Some(other) if other.address.is_ipv6() && address.is_ipv4() => other.address = address,
            Some(_) => {}
            None => all.push(Interface { name, address }),
        }
    }
    unsafe { libc::freeifaddrs(list) };
    all
}

/// What this process answers at /alive, so that it knows itself from others
static SELF: LazyLock<String> = LazyLock::new(|| {
    use std::hash::{BuildHasher, Hasher};
    format!("rfe {:016x}", std::collections::hash_map::RandomState::new().build_hasher().finish())
});

/// The same as a number, for those that look for HTTP gamepads' hosts
pub fn number() -> u64 {
    SELF.rsplit(' ').next().and_then(|n| u64::from_str_radix(n, 16).ok()).unwrap_or_default()
}

/// Does rfe find itself at this address? None: that is not known yet. It is looked for again after a while.
pub fn is_reached(url: &str) -> Option<bool> {
    #[derive(Default)]
    struct Reach {
        url: String,
        asked: Option<Instant>,
        found: Option<bool>,
    }
    static REACH: LazyLock<Mutex<Reach>> = LazyLock::new(Default::default);
    let mut reach = REACH.lock().unwrap_or_else(|e| e.into_inner());
    if reach.url != url {
        *reach = Reach { url: url.into(), ..Default::default() };
    }
    // Sooner if it may only be about to begin
    let again = Duration::from_millis(if reach.found == Some(true) { 5000 } else { 2000 });
    if reach.asked.is_none_or(|t| t.elapsed() > again) {
        reach.asked = Some(Instant::now());
        let url = url.to_string();
        std::thread::spawn(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_millis(1800))).build().into();
            let found = agent.get(format!("{url}alive")).call().ok().and_then(|mut r| r.body_mut().with_config().limit(100).read_to_string().ok()).is_some_and(|said| said == *SELF);
            let mut reach = REACH.lock().unwrap_or_else(|e| e.into_inner());
            if reach.url == url {
                reach.found = Some(found);
            }
        });
    }
    reach.found
}

/// A red plug and a socket, apart: as a PNG for the settings
pub fn disconnected() -> Vec<u8> {
    use anyrender::{ImageRenderer, PaintScene};
    use kurbo::{Affine, BezPath, Rect, RoundedRect, Shape, Stroke};
    let red = peniko::Color::from_rgb8(0xff, 0x4a, 0x4a);
    let mut pixels = Vec::new();
    anyrender_vello_cpu::VelloCpuImageRenderer::new(64, 64).render_to_vec(|scene| {
        // Each half from the middle outwards, turned by 45 degrees
        for (turn, plug) in [(-45.0f64, true), (135.0, false)] {
            let place = Affine::translate((32.0, 32.0)) * Affine::rotate(turn.to_radians());
            let mut fill = |path: BezPath| scene.fill(peniko::Fill::NonZero, place, red, None, &path, Default::default());
            fill(RoundedRect::new(9.0, -11.0, 23.0, 11.0, 5.0).to_path(0.1));
            fill(Rect::new(8.0, -11.0, 16.0, 11.0).to_path(0.1));
            if plug {
                fill(Rect::new(1.0, -7.5, 9.0, -3.5).to_path(0.1));
                fill(Rect::new(1.0, 3.5, 9.0, 7.5).to_path(0.1));
            }
            let mut cord = BezPath::new();
            cord.move_to((22.0, 0.0));
            cord.line_to((38.0, 0.0));
            scene.stroke(&Stroke::new(5.0), place, red, None, &cord, Default::default());
        }
    }, &mut pixels);
    crate::touchpad::png(pixels, (64, 64))
}

fn to_base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    bytes.chunks(3).flat_map(|c| {
        let n = c.iter().fold(0u32, |n, b| n << 8 | *b as u32) << (8 * (3 - c.len()));
        (0..4).map(move |i| if i <= c.len() { LETTERS[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' })
    }).collect()
}

/// The choices for the hostname: what each is, its name and what is said about it
pub fn hosts() -> Vec<(Hostname, String, String)> {
    let mut all = vec![(Hostname::Automatic, format!("{} - {}", t!("Automatic"), local_address()), t!("This device's address in the local network").to_string())];
    all.extend(interfaces().into_iter().map(|i| (Hostname::Interface(i.name.clone()), i.shown(), t!("Follows network interface {name}", name = i.name))));
    all.extend(system_name().map(|name| (Hostname::Typed(name.clone()), name, t!("This device's name, for networks that know it, such as Tailscale's").to_string())));
    all
}

/// What the gamepad setup shows for others to find the page
#[derive(Clone, Debug, PartialEq)]
pub struct Sign {
    /// A picture, as a PNG
    pub qr: Option<Vec<u8>>,
    pub url: Option<String>,
}

impl Sign {
    pub fn of(config: &Config) -> Option<Sign> {
        let url = config.url();
        config.on.then(|| Sign { qr: (config.display != Display::Url).then(|| qr(&url)).flatten(), url: (config.display != Display::Qr).then_some(url) })
    }

    /// The picture's address on a page
    pub fn picture(&self) -> Option<String> {
        self.qr.as_ref().map(|png| format!("data:image/png;base64,{}", to_base64(png)))
    }
}

/// The margin is narrower than it should be: cameras do not mind.
fn qr(text: &str) -> Option<Vec<u8>> {
    const MARGIN: i32 = 2;
    const DOT: i32 = 8;
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Low).ok()?;
    let size = (code.size() + 2 * MARGIN) * DOT;
    let pixels = (0..size * size).flat_map(|i| if code.get_module(i % size / DOT - MARGIN, i / size / DOT - MARGIN) { [0, 0, 0, 255] } else { [255; 4] }).collect();
    Some(crate::touchpad::png(pixels, (size as u32, size as u32)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let url = |host: &str, port: u16| Config { port, ..Default::default() }.url_at(host);
        assert_eq!(url("192.168.1.5", 5139), "http://192.168.1.5:5139/");
        assert_eq!(url("192.168.1.5", 80), "http://192.168.1.5/");
        assert_eq!(url("pc.lan", 5139), "http://pc.lan:5139/");
        assert_eq!(url("pc.lan:80", 5139), "http://pc.lan/");
        assert_eq!(url("pc.lan:8000", 80), "http://pc.lan:8000/");
        assert_eq!(url("https://play.example.org", 5139), "https://play.example.org/");
        assert_eq!(url("HTTP://pc.lan/", 5139), "http://pc.lan:5139/");
        assert_eq!(url("[fe80::1]:81", 5139), "http://[fe80::1]:81/");
        assert_eq!(url("[fe80::1]", 5139), "http://[fe80::1]:5139/");
    }

    #[test]
    fn typing() {
        assert_eq!(Config::host_from(" pc.lan:80/ "), Ok(Hostname::Typed("pc.lan:80".into())));
        assert_eq!(Config::host_from("  "), Ok(Hostname::Automatic));
        assert!(Config::host_from("two words").is_err() && Config::host_from("\"><b>").is_err() && Config::host_from("http://").is_err());
        assert!(["pc.lan:", "pc.lan:70000", "[pc.lan]", "a:b:80"].iter().all(|h| Config::host_from(h).is_err()));
        assert_eq!((Config::host_from("fd00::1"), Config::host_from("[fd00::1]:81")), (Ok(Hostname::Typed("[fd00::1]".into())), Ok(Hostname::Typed("[fd00::1]:81".into()))));
        assert_eq!((Config::port_from("80"), Config::port_from("")), (Ok(80), Ok(PORT)));
        assert!(Config::port_from("0").is_err() && Config::port_from("70000").is_err() && Config::port_from("x").is_err());
    }

    #[test]
    fn own_address() {
        let a = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(choose(Some(a("192.168.1.5")), &[a("10.0.0.1")]), a("192.168.1.5"));
        // Everything goes through a VPN.
        assert_eq!(choose(Some(a("100.90.1.2")), &[a("100.90.1.2"), a("192.168.1.5")]), a("192.168.1.5"));
        assert_eq!(choose(Some(a("100.90.1.2")), &[]), a("100.90.1.2"));
        assert_eq!(choose(None, &[]), Ipv4Addr::LOCALHOST);
    }

    #[test]
    fn own_interfaces() {
        let v6 = Interface { name: "tun0".into(), address: "fd00::1".parse().unwrap() };
        assert_eq!((v6.shown().as_str(), v6.host().as_str()), ("tun0 - fd00::1", "[fd00::1]"));
        // One that is not there now: where the page is found all the same
        let gone = Config { host: Hostname::Interface("no such one".into()), ..Default::default() };
        assert!(gone.shown_host().starts_with("no such one - ") && gone.url() == Config::default().url());
        for i in interfaces() {
            let config = Config { host: Hostname::Interface(i.name.clone()), ..Default::default() };
            assert_eq!((config.shown_host(), config.url()), (i.shown(), format!("http://{}:5139/", i.host())));
        }
    }

    #[test]
    fn steps() {
        assert!(RATES.iter().all(|r| Rate::from_id(&r.id()) == *r) && Rate::from_id("?") == Rate::Each(1));
        assert_eq!(RATES.map(Rate::id).join(" "), "max 1:2 1:3 1:4 1:6 1:8 1:12 1:15 0.5 s 1 s 2 s 3 s 5 s");
        assert_eq!((turned(&SCALES, 8, Some(true)), turned(&SCALES, 8, None), turned(&SCALES, 1, Some(false)), turned(&SCALES, 2, Some(true))), (8, 1, 1, 3));
        assert!(Display::all().all(|d| Display::from_id(d.id()) == d));
    }

    #[test]
    fn signs() {
        assert_eq!(["", "f", "fo", "foo", "foob"].map(|s| to_base64(s.as_bytes())), ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
        let sign = |display| Sign::of(&Config { on: true, display, host: Hostname::Typed("pc.lan".into()), ..Default::default() }).unwrap();
        let (qr, url, both) = (sign(Display::Qr), sign(Display::Url), sign(Display::Both));
        assert!(qr.qr.is_some() && qr.url.is_none() && url.qr.is_none() && url.url.as_deref() == Some("http://pc.lan:5139/") && both.qr == qr.qr && both.url == url.url);
        assert!(Sign::of(&Config::default()).is_none());
        // Two light modules all around, and then the corner of the first square
        let picture = image::load_from_memory(&qr.qr.unwrap()).unwrap().to_luma8();
        assert_eq!((picture.get_pixel(15, 15).0, picture.get_pixel(16, 16).0), ([255], [0]));
    }
}
