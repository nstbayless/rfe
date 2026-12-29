//! Finds servers by itself: those that announce themselves in the local network (mDNS, through the
//! system's Avahi), and the computers of the user's tailnet that answer on the usual port. Nothing else is
//! tried: no whole networks, and no computers that others have shared with the user.
//! Without Avahi or Tailscale that part just finds nothing.
use crate::remote::Scheme;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// For a connection, and for each answer
const PATIENCE: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// What to call it: "server", or what it announces
    pub name: String,
    /// Its name in the network, or else the address
    pub host: String,
    pub ip: IpAddr,
    pub port: u16,
    pub tailscale: bool,
    /// It lets anyone in, without a password.
    pub open: bool,
}

impl Found {
    /// For `Address::parse`
    pub fn address(&self, scheme: Scheme, user: &str) -> String {
        let user = if user.is_empty() { String::new() } else { format!("{user}@") };
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        // FTPS has two, and is tried on both if none is given.
        let port = if self.port == usual(scheme) { String::new() } else { format!(":{}", self.port) };
        format!("{}://{user}{host}{port}", scheme.name())
    }

    /// Is it the computer that has this name, or this address?
    pub fn is(&self, name: &str) -> bool {
        let short = self.host.split('.').next().unwrap_or_default();
        !name.is_empty() && (name.eq_ignore_ascii_case(&self.host) || name.eq_ignore_ascii_case(short) || name.parse() == Ok(self.ip))
    }
}

fn usual(scheme: Scheme) -> u16 {
    if scheme == Scheme::Sftp { 22 } else { 21 }
}

/// Goes on beside the window, and ends by itself.
pub struct Search {
    results: Receiver<Found>,
    pub found: Vec<Found>,
    pub done: bool,
}

impl Search {
    pub fn start(scheme: Scheme) -> Search {
        let (out, results) = channel();
        let kinds: &[&str] = match scheme {
            Scheme::Sftp => &["_sftp-ssh._tcp", "_ssh._tcp"],
            Scheme::Ftp => &["_ftp._tcp"],
            Scheme::Ftps => &["_ftps._tcp", "_ftp._tcp"],
            Scheme::File => &[],
        };
        for kind in kinds {
            let out = out.clone();
            std::thread::spawn(move || {
                let said = run("avahi-browse", &["--resolve", "--terminate", "--parsable", "--ignore-local", kind]);
                try_all(scheme, announced(&said), &out);
            });
        }
        if !kinds.is_empty() {
            std::thread::spawn(move || try_all(scheme, peers(&run("tailscale", &["status", "--json"]), usual(scheme)), &out));
        }
        Search { results, found: Vec::new(), done: false }
    }

    /// Is there anything new?
    pub fn update(&mut self) -> bool {
        let mut new = false;
        while !self.done {
            match self.results.try_recv() {
                // It may announce itself in several ways, and on several networks.
                Ok(f) if self.found.iter().any(|o| (&o.host, o.port) == (&f.host, f.port)) => {}
                Ok(f) => {
                    self.found.push(f);
                    new = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => (self.done, new) = (true, true),
            }
        }
        new
    }
}

/// What a program says, or what it has said until it took too long
fn run(program: &str, args: &[&str]) -> String {
    let Ok(mut child) = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return String::new() };
    let Some(mut pipe) = child.stdout.take() else { return String::new() };
    let reader = std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = pipe.read_to_end(&mut said);
        said
    });
    let start = Instant::now();
    while matches!(child.try_wait(), Ok(None)) && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned()
}

/// From `avahi-browse --parsable`: "=;eth0;IPv4;My\032NAS;_ftp._tcp;local;nas.local;192.168.1.5;21;"
fn announced(said: &str) -> Vec<Found> {
    said.lines().filter_map(|line| {
        let f: Vec<&str> = line.split(';').collect();
        if f.len() < 9 || f[0] != "=" {
            return None;
        }
        let ip: IpAddr = f[7].parse().ok()?;
        // Those only mean something together with the network they are in.
        if matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local()) {
            return None;
        }
        Some(Found { name: unescaped(f[3]), host: f[6].trim_end_matches('.').into(), ip, port: f[8].parse().ok()?, tailscale: false, open: false })
    }).collect()
}

/// Avahi writes some bytes as "\032", in decimal, and others as "\.".
fn unescaped(name: &str) -> String {
    let (b, mut out, mut i) = (name.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            let code = b.get(i + 1..i + 4).and_then(|d| std::str::from_utf8(d).ok()).and_then(|d| d.parse::<u8>().ok());
            out.push(code.unwrap_or(b[i + 1]));
            i += if code.is_some() { 4 } else { 2 };
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).chars().filter(|c| !c.is_control()).collect()
}

/// The addresses of the user's other computers that are in their tailnet now. This can take a few seconds.
pub fn tailnet() -> Vec<IpAddr> {
    peers(&run("tailscale", &["status", "--json"]), 0).into_iter().map(|f| f.ip).collect()
}

/// From `tailscale status --json`: the others that are there now
fn peers(said: &str, port: u16) -> Vec<Found> {
    let Ok(status) = serde_json::from_str::<serde_json::Value>(said) else { return Vec::new() };
    let Some(suffix) = status["MagicDNSSuffix"].as_str().filter(|s| !s.is_empty()) else { return Vec::new() };
    let mut all: Vec<Found> = status["Peer"].as_object().into_iter().flat_map(|p| p.values()).filter(|p| p["Online"] == true).filter_map(|p| {
        let host = p["DNSName"].as_str()?.trim_end_matches('.');
        // Computers from elsewhere are other people's, or ways out to the internet.
        let name = host.strip_suffix(suffix)?.strip_suffix('.')?;
        let ip = p["TailscaleIPs"][0].as_str()?.parse().ok()?;
        Some(Found { name: name.into(), host: host.into(), ip, port, tailscale: true, open: false })
    }).collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// Passes on those that do answer, several at a time.
fn try_all(scheme: Scheme, all: Vec<Found>, out: &Sender<Found>) {
    for some in all.chunks(all.len().div_ceil(32).max(1)) {
        let (some, out) = (some.to_vec(), out.clone());
        std::thread::spawn(move || some.into_iter().filter_map(|f| answering(scheme, f)).for_each(|f| drop(out.send(f))));
    }
}

fn answering(scheme: Scheme, mut f: Found) -> Option<Found> {
    match greet(scheme, SocketAddr::new(f.ip, f.port)) {
        Some(open) => f.open = open,
        // Encrypted from the start
        None if scheme == Scheme::Ftps && f.port == 21 => {
            f.port = 990;
            TcpStream::connect_timeout(&SocketAddr::new(f.ip, f.port), PATIENCE).ok()?;
        }
        None => return None,
    }
    // Names stay the same for longer, but this computer has to know them.
    if !(f.host.as_str(), f.port).to_socket_addrs().is_ok_and(|mut a| a.next().is_some()) {
        f.host = f.ip.to_string();
    }
    Some(f)
}

/// Is it really such a server? If so: does it let anyone in?
fn greet(scheme: Scheme, at: SocketAddr) -> Option<bool> {
    let mut stream = TcpStream::connect_timeout(&at, PATIENCE).ok()?;
    if scheme == Scheme::Ftps && at.port() == 990 {
        return Some(false);
    }
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    stream.set_write_timeout(Some(PATIENCE)).ok()?;
    // Whatever it is, it does not get to talk forever.
    let mut lines = BufReader::new(stream.try_clone().ok()?.take(16 << 10));
    if scheme == Scheme::Sftp {
        return line(&mut lines)?.starts_with("SSH-").then_some(false);
    }
    reply(&mut lines).filter(|code| code == "220")?;
    let mut ask = |command: &str| {
        stream.write_all(format!("{command}\r\n").as_bytes()).ok()?;
        reply(&mut lines)
    };
    if scheme == Scheme::Ftps {
        return (ask("AUTH TLS")? == "234").then_some(false);
    }
    let mut code = ask("USER anonymous");
    if code.as_deref() == Some("331") {
        code = ask("PASS anonymous");
    }
    let open = code.as_deref() == Some("230");
    let _ = stream.write_all(b"QUIT\r\n");
    Some(open)
}

fn line(from: &mut impl BufRead) -> Option<String> {
    let mut line = Vec::new();
    from.read_until(b'\n', &mut line).ok().filter(|n| *n > 0)?;
    Some(String::from_utf8_lossy(&line).into_owned())
}

/// The number of an FTP server's answer, which may have many lines: "220-Hello", ..., "220 Ready"
fn reply(from: &mut impl BufRead) -> Option<String> {
    let first = line(from)?;
    let code = first.get(..3).filter(|c| c.bytes().all(|b| b.is_ascii_digit()))?.to_string();
    let mut last = first;
    while last.get(..4) != Some(&format!("{code} ")) && last.trim_end() != code {
        last = line(from)?;
    }
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_avahi_says() {
        let said = "+;eth0;IPv4;My\\032NAS;_ftp._tcp;local\n\
            =;eth0;IPv6;My\\032NAS;_ftp._tcp;local;nas.local;fe80::1;21;\n\
            =;eth0;IPv4;My\\032NAS\\.\\195\\188;_ftp._tcp;local;nas.local;192.168.1.5;2121;\"a;b\"\n";
        let all = announced(said);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].name.as_str(), all[0].address(Scheme::Ftp, "")), ("My NAS.ü", "ftp://nas.local:2121".into()));
        assert_eq!(unescaped("a\\010b\\"), "ab\\");
    }

    #[test]
    fn what_tailscale_says() {
        let peer = |name: &str, online: bool| serde_json::json!({ "DNSName": name, "Online": online, "TailscaleIPs": ["100.64.0.7", "fd7a::7"] });
        let said = serde_json::json!({ "MagicDNSSuffix": "me.ts.net", "Peer": { "a": peer("nas.me.ts.net.", true), "b": peer("off.me.ts.net.", false), "c": peer("theirs.other.ts.net.", true), "d": peer("x.notme.ts.net.", true) } });
        let all = peers(&said.to_string(), 22);
        assert_eq!(all.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["nas"]);
        assert_eq!(all[0].address(Scheme::Sftp, "me"), "sftp://me@nas.me.ts.net");
        assert!(all[0].is("NAS") && all[0].is("100.64.0.7") && !all[0].is("") && !all[0].is("nas2"));
        assert!(peers("not json", 22).is_empty() && peers(r#"{"MagicDNSSuffix":"","Peer":null}"#, 22).is_empty());
    }

    /// Talks like a server, once: it says the first, and each of the others after a line from the client.
    fn server(says: &'static [&'static str]) -> SocketAddr {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut heard = BufReader::new(s.try_clone().unwrap());
            for (i, text) in says.iter().enumerate() {
                if i > 0 {
                    line(&mut heard);
                }
                s.write_all(text.as_bytes()).unwrap();
            }
            line(&mut heard);
        });
        at
    }

    #[test]
    fn greetings() {
        let of = |scheme, says| greet(scheme, server(says));
        assert_eq!(of(Scheme::Ftp, &["220-Hello\r\nthere\r\n220 Ready\r\n", "331 Password?\r\n", "230 In\r\n"]), Some(true));
        assert_eq!(of(Scheme::Ftp, &["220 Ready\r\n", "230 In\r\n"]), Some(true));
        assert_eq!(of(Scheme::Ftp, &["220 Ready\r\n", "331 Password?\r\n", "530 No\r\n"]), Some(false));
        assert_eq!((of(Scheme::Ftps, &["220 Ready\r\n", "234 Go on\r\n"]), of(Scheme::Ftps, &["220 Ready\r\n", "530 No\r\n"])), (Some(false), None));
        assert_eq!((of(Scheme::Sftp, &["SSH-2.0-x\r\n"]), of(Scheme::Sftp, &["220 Ready\r\n"]), of(Scheme::Ftp, &["SSH-2.0-x\r\n"])), (Some(false), None, None));
    }
}
