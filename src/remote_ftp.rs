//! Reading over FTP from far away. libcurl logs in anew after each part of a file that it reads, and waits for
//! each answer before the next command: about ten round trips for each part. Here the connection stays, commands
//! that can be are sent together, and the way for the next part's data is opened before it is asked for, so that
//! a part is one round trip. What a server does not take like that is left to libcurl, see `Swift` in `remote`.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum Bad {
    /// The connection is of no use any more.
    Lost(String),
    /// The server's answer to what it would not do
    Refused(u16, String),
}

type Done<T> = Result<T, Bad>;

fn lost(e: impl std::fmt::Display) -> Bad {
    Bad::Lost(e.to_string())
}

/// A way for data that is not used for so long may be closed.
const FRESH: Duration = Duration::from_secs(40);

pub struct Quick {
    to: TcpStream,
    from: BufReader<TcpStream>,
    peer: IpAddr,
    /// The folder that a login leads to
    home: String,
    patience: Duration,
    /// Does it know EPSV? Otherwise it is PASV.
    extended: bool,
    /// Does it know MLSD? Otherwise it is LIST.
    pub exact: bool,
    /// The way for what comes next, and since when
    data: Option<(TcpStream, Instant)>,
    /// Was one asked for, without its answer having been read?
    asked: bool,
    /// Is the answer to the end of a transfer still to come?
    ending: bool,
}

/// The port in "229 ... (|||1234|)" or "227 ... (1,2,3,4,5,6)"
fn port_in(code: u16, text: &str) -> Option<u16> {
    let inside = text.rsplit_once('(').map_or(text, |t| t.1).split(')').next()?;
    if code == 229 {
        return inside.split(inside.chars().next()?).nth(3)?.parse().ok();
    }
    let digits = inside.trim_start_matches(|c: char| !c.is_ascii_digit());
    let digits = &digits[digits.rfind(' ').map_or(0, |i| i + 1)..];
    let numbers: Vec<u16> = digits.trim_end_matches(|c: char| !c.is_ascii_digit()).split(',').map(|n| n.trim().parse::<u8>().map(u16::from)).collect::<Result<_, _>>().ok()?;
    (numbers.len() == 6).then(|| numbers[4] << 8 | numbers[5])
}

/// The path in '257 "/a ""b""" is ...'
fn quoted(text: &str) -> Option<String> {
    let mut rest = text.split_once('"')?.1.chars().peekable();
    let mut out = String::new();
    while let Some(c) = rest.next() {
        if c != '"' {
            out.push(c);
        } else if rest.next_if_eq(&'"').is_some() {
            out.push('"');
        } else {
            return out.starts_with('/').then_some(out);
        }
    }
    None
}

impl Quick {
    pub fn connect(host: &str, port: u16, user: &str, password: &str) -> Done<Quick> {
        let patience = Duration::from_secs(30);
        if [host, user, password].iter().any(|t| t.contains(['\r', '\n'])) {
            return Err(lost("invalid name"));
        }
        let mut last = lost("no address");
        let to = (host.trim_matches(['[', ']']), port).to_socket_addrs().map_err(lost)?.find_map(|a| TcpStream::connect_timeout(&a, Duration::from_secs(15)).map_err(|e| last = lost(e)).ok());
        let Some(to) = to else { return Err(last) };
        let _ = to.set_nodelay(true);
        let peer = to.peer_addr().map_err(lost)?.ip();
        let from = BufReader::new(to.try_clone().map_err(lost)?);
        let mut new = Quick { to, from, peer, home: String::new(), patience, extended: true, exact: true, data: None, asked: false, ending: false };
        new.set_patience(patience);
        new.expect(2)?;
        new.send(&format!("USER {user}\r\nPASS {password}\r\nPWD\r\nTYPE I\r\nEPSV\r\n"))?;
        new.asked = true;
        let named = new.answer()?;
        // Without a password it is in already, and has no use for one.
        let let_in = if named.0 / 100 == 2 { drop(new.answer()?); named } else { new.answer()? };
        if let_in.0 / 100 != 2 {
            return Err(Bad::Refused(let_in.0, let_in.1));
        }
        new.home = quoted(&new.expect(2)?.1).ok_or_else(|| lost("no folder"))?;
        new.expect(2)?;
        Ok(new)
    }

    pub fn set_patience(&mut self, patience: Duration) {
        self.patience = patience;
        let _ = self.to.set_read_timeout(Some(patience));
        let _ = self.to.set_write_timeout(Some(patience));
    }

    /// `path` from the server's top; `rest`: from the home folder
    pub fn from_home(&self, rest: &str) -> String {
        format!("{}/{rest}", self.home.trim_end_matches('/'))
    }

    fn send(&mut self, text: &str) -> Done<()> {
        self.to.write_all(text.as_bytes()).map_err(lost)
    }

    fn line(&mut self) -> Done<String> {
        let mut line = Vec::new();
        let n = (&mut self.from).take(1 << 16).read_until(b'\n', &mut line).map_err(lost)?;
        if n == 0 || line.last() != Some(&b'\n') {
            return Err(lost("the server closed the connection"));
        }
        Ok(String::from_utf8_lossy(&line).trim_end().to_string())
    }

    fn answer(&mut self) -> Done<(u16, String)> {
        let first = self.line()?;
        let code = first.get(..3).and_then(|c| c.parse().ok()).ok_or_else(|| lost("invalid response"))?;
        if first.as_bytes().get(3) == Some(&b'-') {
            let end = format!("{} ", &first[..3]);
            while !self.line()?.starts_with(&end) {}
        }
        // "The service closes."
        if code == 421 { Err(lost(first)) } else { Ok((code, first)) }
    }

    /// One that begins with this digit
    fn expect(&mut self, digit: u16) -> Done<(u16, String)> {
        let (code, text) = self.answer()?;
        if code / 100 == digit { Ok((code, text)) } else { Err(Bad::Refused(code, text)) }
    }

    /// Opens the way for the data of the next command, if it is not there yet.
    pub fn ready(&mut self) -> Done<()> {
        if self.ending {
            // Whether it was sent to its end or not: that was seen from what came.
            self.answer()?;
            self.ending = false;
        }
        if self.data.as_ref().is_some_and(|d| d.1.elapsed() < FRESH) {
            return Ok(());
        }
        self.data = None;
        if !self.asked {
            self.ask()?;
        }
        self.asked = false;
        let mut answer = self.answer()?;
        if answer.0 / 100 == 5 && self.extended {
            self.extended = false;
            self.send("PASV\r\n")?;
            answer = self.answer()?;
        }
        let Some(port) = port_in(answer.0, &answer.1).filter(|_| answer.0 / 100 == 2) else { return Err(Bad::Refused(answer.0, answer.1)) };
        // Not to the address that PASV tells: behind a router that is often wrong.
        let data = TcpStream::connect_timeout(&SocketAddr::new(self.peer, port), self.patience).map_err(lost)?;
        let _ = data.set_read_timeout(Some(self.patience));
        self.data = Some((data, Instant::now()));
        Ok(())
    }

    fn ask(&mut self) -> Done<()> {
        self.asked = true;
        self.send(if self.extended { "EPSV\r\n" } else { "PASV\r\n" })
    }

    /// Sends these commands, of which the last one is answered with data, and gives `sink` that until it returns false.
    fn transfer(&mut self, commands: &[String], sink: &mut dyn FnMut(&[u8]) -> bool) -> Done<()> {
        if commands.iter().any(|c| c.contains(['\r', '\n'])) {
            return Err(Bad::Refused(553, "invalid name".into()));
        }
        self.ready()?;
        self.send(&commands.iter().map(|c| format!("{c}\r\n")).collect::<String>())?;
        // All of the answers, whatever they are
        let mut refused = None;
        for i in 1..=commands.len() {
            let (code, text) = self.answer()?;
            let fine = if i == commands.len() { code / 100 == 1 } else { matches!(code / 100, 2 | 3) };
            // Without data: that was all of an empty one.
            if i == commands.len() && code / 100 == 2 && refused.is_none() {
                self.data = None;
                return self.ask();
            }
            if i == commands.len() && code / 100 == 1 {
                self.ending = true;
            }
            if !fine && refused.is_none() {
                refused = Some(Bad::Refused(code, text));
            }
        }
        let Some((mut data, _)) = self.data.take() else { return Err(lost("no data connection")) };
        if let Some(refused) = refused {
            // This way may have been closed with that.
            drop(data);
            self.ask()?;
            return Err(refused);
        }
        let mut buffer = vec![0; 64 << 10];
        loop {
            match data.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) if sink(&buffer[..n]) => {}
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(lost(e)),
            }
        }
        // To close it is how the server is told to stop.
        drop(data);
        self.ask()
    }

    /// What is in the file at `path`, from the server's top, from `from` on
    pub fn read(&mut self, path: &str, from: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Done<()> {
        self.transfer(&[format!("REST {from}"), format!("RETR {path}")], sink)
    }

    /// The lines that say what is in a folder: `exact` tells of which kind
    pub fn list(&mut self, folder: &str) -> Done<Vec<u8>> {
        loop {
            let mut all = Vec::new();
            let way = if self.exact { "MLSD" } else { "LIST" };
            let result = self.transfer(&[format!("CWD {folder}"), way.into()], &mut |b| {
                all.extend_from_slice(b);
                // No folder is this large.
                all.len() < 64 << 20
            });
            match result {
                Err(Bad::Refused(500..=504, _)) if self.exact => self.exact = false,
                Err(e) => return Err(e),
                Ok(()) if !self.ending => return Ok(all),
                Ok(()) => {
                    // Was that all of it?
                    let (code, text) = self.answer()?;
                    self.ending = false;
                    return if code / 100 == 2 { Ok(all) } else { Err(Bad::Lost(text)) };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        assert_eq!(port_in(229, "229 Entering Extended Passive Mode (|||6446|)"), Some(6446));
        assert_eq!(port_in(227, "227 Entering Passive Mode (192,168,1,2,4,1)."), Some(1025));
        assert_eq!(port_in(227, "227 Entering Passive Mode 192,168,1,2,4,1"), Some(1025));
        assert_eq!((port_in(229, "229 ()"), port_in(227, "227 (1,2,3)"), port_in(227, "227 (1,2,3,4,5,999)"), port_in(229, "")), (None, None, None, None));
        assert_eq!(quoted("257 \"/a \"\"b\"\"\" is it").as_deref(), Some("/a \"b\""));
        assert_eq!((quoted("257 none"), quoted("257 \"/a"), quoted("257 \"a\"")), (None, None, None));
    }

    /// A server with one file, whose bytes count up. Returns its port, and how often it was logged into.
    fn server(extended: bool) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let logins = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = logins.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut to = stream.try_clone().unwrap();
                let mut say = |text: &str| to.write_all(format!("{text}\r\n").as_bytes()).unwrap();
                say("220-Hello\r\n there\r\n220 Ready");
                let (mut data, mut rest) = (None::<TcpListener>, 0usize);
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    let (command, argument) = line.split_once(' ').unwrap_or((&line, ""));
                    match command {
                        "USER" => say("331 password"),
                        "PASS" if argument == "no" => say("530 no"),
                        "PASS" => {
                            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            say("230 in");
                        }
                        "PWD" => say("257 \"/home\" is it"),
                        "TYPE" | "CWD" => say("250 ok"),
                        "EPSV" if extended => {
                            let new = TcpListener::bind("127.0.0.1:0").unwrap();
                            say(&format!("229 passive (|||{}|)", new.local_addr().unwrap().port()));
                            data = Some(new);
                        }
                        "PASV" => {
                            let new = TcpListener::bind("127.0.0.1:0").unwrap();
                            let port = new.local_addr().unwrap().port();
                            // The address is one that is of no use.
                            say(&format!("227 passive (10,9,8,7,{},{})", port >> 8, port & 255));
                            data = Some(new);
                        }
                        "REST" => {
                            rest = argument.parse().unwrap();
                            say("350 ok");
                        }
                        "LIST" => {
                            say("150 here");
                            data.take().unwrap().accept().unwrap().0.write_all(b"-rw-r--r-- 1 a a 5 Jan 1 2020 f\r\n").unwrap();
                            say("226 done");
                        }
                        "RETR" if argument == "/home/f" => {
                            say("150 here");
                            let mut to = data.take().unwrap().accept().unwrap().0;
                            let all: Vec<u8> = (rest..5_000_000).map(|n| (n / 7) as u8).collect();
                            say(if to.write_all(&all).is_ok() { "226 done" } else { "426 stopped" });
                        }
                        "RETR" => say("550 none"),
                        _ => say("502 no"),
                    }
                }
            }
        });
        (port, logins)
    }

    #[test]
    fn many_reads_with_one_login() {
        for extended in [true, false] {
            let (port, logins) = server(extended);
            assert!(matches!(Quick::connect("127.0.0.1", port, "me", "no"), Err(Bad::Refused(530, _))));
            let mut quick = Quick::connect("127.0.0.1", port, "me", "yes").unwrap();
            let path = quick.from_home("f");
            for from in [0usize, 4_000_000, 77, 4_999_990] {
                let mut got = Vec::new();
                quick.read(&path, from as u64, &mut |b| {
                    got.extend_from_slice(b);
                    got.len() < 200_000
                }).unwrap();
                assert!(got.len() >= 200_000.min(5_000_000 - from) && got.iter().enumerate().all(|(i, b)| *b == ((from + i) / 7) as u8));
                // What is not there does no harm, and neither does what is no path.
                assert!(matches!(quick.read("/home/g", 5, &mut |_| true), Err(Bad::Refused(550, _))));
                assert!(quick.read("/home/f\r\nDELE f", 5, &mut |_| true).is_err());
            }
            assert!(quick.list("/home").unwrap().starts_with(b"-rw") && !quick.exact && quick.extended == extended);
            quick.ready().unwrap();
            assert!(quick.data.is_some());
            assert_eq!(logins.load(std::sync::atomic::Ordering::Relaxed), 1);
        }
    }
}
