//! DNS redirection: when a core looks for a host, the first of the user's rules that is about it says which DNS server is
//! asked. Without one it is the system's, as always. That is how games find servers that stand in for ones that are gone,
//! such as those of Nintendo WFC.
use crate::settings::Settings;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::hash::{BuildHasher, RandomState};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub name: String,
    /// Each stands for itself and everything below it.
    pub hosts: Vec<String>,
    /// Its address, and a port if it is not the usual one
    pub server: String,
    pub on: bool,
}

/// How long a server is waited for, and how often it is asked. The game stands still meanwhile.
const PATIENCE: Duration = Duration::from_millis(1500);
const TRIES: usize = 2;
/// How long an answer is kept
const KEPT: Duration = Duration::from_secs(300);

impl Rule {
    /// The one that is there at first
    pub fn kaeru() -> Rule {
        Rule { name: "Kaeru (Nintendo WFC)".into(), hosts: hosts("nintendowifi.net, wfc.kaeru.world"), server: "178.62.43.212".into(), on: true }
    }

    pub fn from_json(v: &Value) -> Option<Rule> {
        let text = |key: &str| Some(v.get(key)?.as_str()?.to_string());
        Some(Rule { name: text("name")?, hosts: hosts(&text("hosts")?), server: text("server")?, on: v.get("enabled") != Some(&Value::Bool(false)) })
    }

    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "hosts": self.hosts.join(", "), "server": self.server, "enabled": self.on })
    }

    fn is_about(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.on && self.hosts.iter().any(|h| h == "*" || host.strip_suffix(h.as_str()).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
    }
}

/// What the user typed, with commas or spaces between them
pub fn hosts(typed: &str) -> Vec<String> {
    let clean = |h: &str| h.strip_prefix("*.").unwrap_or(h).trim_matches('.').to_ascii_lowercase();
    typed.split([',', ' ', ';', '\n']).map(clean).filter(|h| !h.is_empty()).collect()
}

/// None: that is no address
pub fn address(server: &str) -> Option<SocketAddr> {
    let server = server.trim();
    server.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 53)).or_else(|_| server.parse()).ok()
}

/// Where the rules are. They are read when a host is looked for, so changes count at once.
static SETTINGS: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Has a library that was just loaded ask here. `within`: anything in it
pub fn give(within: *const c_void, settings: &Path) {
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some(settings.into());
    // SAFETY: nothing of it runs yet, and these are called just as the functions they replace.
    let n = unsafe {
        crate::netplay::clock::replace_calls(within, |name| match name {
            b"getaddrinfo" => Some(getaddrinfo as *const c_void),
            b"gethostbyname" => Some(gethostbyname as *const c_void),
            _ => None,
        })
    };
    if n > 0 && std::env::var_os("RFE_VERBOSE").is_some() {
        eprintln!("rfe: DNS: the core looks for hosts with the user's rules");
    }
}

/// None: no rule is about it, so the system is asked.
fn redirected(host: &CStr) -> Option<Result<CString, c_int>> {
    let host = host.to_str().ok().filter(|h| !h.is_empty() && h.parse::<IpAddr>().is_err())?;
    let settings = SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    let rule = Settings::new(settings).dns_rules().into_iter().find(|r| r.is_about(host))?;
    let found = find(host, &rule.server);
    if std::env::var_os("RFE_VERBOSE").is_some() {
        eprintln!("rfe: DNS: {host} by \"{}\": {found:?}", rule.name);
    }
    Some(match found {
        Ok(Some(ip)) => Ok(CString::new(ip.to_string()).unwrap_or_default()),
        Ok(None) => Err(libc::EAI_NONAME),
        Err(_) => Err(libc::EAI_AGAIN),
    })
}

unsafe extern "C" fn getaddrinfo(host: *const c_char, service: *const c_char, hints: *const libc::addrinfo, found: *mut *mut libc::addrinfo) -> c_int {
    let rule = if host.is_null() { None } else { redirected(CStr::from_ptr(host)) };
    match rule {
        None => libc::getaddrinfo(host, service, hints, found),
        // The system makes the list, as it is also what frees it.
        Some(Ok(ip)) => libc::getaddrinfo(ip.as_ptr(), service, hints, found),
        Some(Err(e)) => e,
    }
}

unsafe extern "C" fn gethostbyname(host: *const c_char) -> *mut c_void {
    extern "C" {
        #[link_name = "gethostbyname"]
        fn of_system(host: *const c_char) -> *mut c_void;
    }
    let rule = if host.is_null() { None } else { redirected(CStr::from_ptr(host)) };
    match rule {
        None => of_system(host),
        Some(Ok(ip)) => of_system(ip.as_ptr()),
        Some(Err(_)) => std::ptr::null_mut(),
    }
}

/// Asks this server. Ok(None): it knows of no such host.
fn find(host: &str, server: &str) -> Result<Option<Ipv4Addr>, String> {
    type Known = HashMap<(String, String), (Instant, Ipv4Addr)>;
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    let key = (host.to_ascii_lowercase(), server.to_string());
    let known = |f: &mut dyn FnMut(&mut Known)| f(KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default());
    let mut before = None;
    known(&mut |k| before = k.get(&key).filter(|(at, _)| at.elapsed() < KEPT).map(|k| k.1));
    if before.is_some() {
        return Ok(before);
    }
    let to = address(server).ok_or_else(|| format!("{server}: not an address"))?;
    let failed = |e: std::io::Error| format!("{server}: {e}");
    let socket = UdpSocket::bind(if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).map_err(failed)?;
    socket.connect(to).map_err(failed)?;
    let id = RandomState::new().hash_one(host) as u16;
    let question = question(host, id).ok_or_else(|| format!("{host}: not a host's name"))?;
    let mut problem = String::new();
    for _ in 0..TRIES {
        socket.send(&question).map_err(failed)?;
        let until = Instant::now() + PATIENCE;
        while let Some(left) = until.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) {
            socket.set_read_timeout(Some(left)).map_err(failed)?;
            let mut buffer = [0; 1500];
            match socket.recv(&mut buffer) {
                Ok(n) => {
                    // Something else than the answer is passed over.
                    let Some(answer) = answer(&buffer[..n], id) else { continue };
                    if let Ok(Some(ip)) = answer {
                        known(&mut |k| _ = k.insert(key.clone(), (Instant::now(), ip)));
                    }
                    return answer.map_err(|code| format!("{server}: error {code}"));
                }
                Err(e) => {
                    problem = failed(e);
                    break;
                }
            }
        }
    }
    Err(problem)
}

/// As in RFC 1035: the IPv4 address of this host
fn question(host: &str, id: u16) -> Option<Vec<u8>> {
    let mut all = id.to_be_bytes().to_vec();
    // The server is to ask others if it has to; one question
    all.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for part in host.trim_end_matches('.').split('.') {
        if part.is_empty() || part.len() > 63 {
            return None;
        }
        all.push(part.len() as u8);
        all.extend(part.as_bytes());
    }
    all.extend([0, 0, 1, 0, 1]);
    (all.len() <= 12 + 255 + 4).then_some(all)
}

/// None: it is not the answer to that. Err: the server's error
fn answer(all: &[u8], id: u16) -> Option<Result<Option<Ipv4Addr>, u8>> {
    let number = |at: usize| Some(u16::from_be_bytes(all.get(at..at + 2)?.try_into().ok()?));
    if number(0)? != id || all.get(2)? & 0x80 == 0 {
        return None;
    }
    match all.get(3)? & 15 {
        0 => {}
        // No such host
        3 => return Some(Ok(None)),
        code => return Some(Err(code)),
    }
    let after_name = |mut at: usize| loop {
        match *all.get(at)? {
            0 => break Some(at + 1),
            // The rest of it is elsewhere.
            n if n >= 0xc0 => break Some(at + 2),
            n => at += 1 + n as usize,
        }
    };
    let mut at = 12;
    for _ in 0..number(4)? {
        at = after_name(at)? + 4;
    }
    for _ in 0..number(6)? {
        at = after_name(at)?;
        let (kind, size) = (number(at)?, number(at + 8)? as usize);
        let data = all.get(at + 10..at + 10 + size)?;
        if let (1, Ok(ip)) = (kind, <[u8; 4]>::try_from(data)) {
            return Some(Ok(Some(ip.into())));
        }
        at += 10 + size;
    }
    Some(Ok(None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_of_a_rule() {
        let rule = Rule::kaeru();
        assert!(["nas.nintendowifi.net", "NintendoWifi.net.", "gpcm.gs.nintendowifi.net", "wfc.kaeru.world"].iter().all(|h| rule.is_about(h)));
        assert!(!["kaeru.world", "notnintendowifi.net", "nintendowifi.net.example", ""].iter().any(|h| rule.is_about(h)));
        assert!(!Rule { on: false, ..rule.clone() }.is_about("nas.nintendowifi.net"));
        assert_eq!(hosts(" *.A.b,c.d.  "), ["a.b", "c.d"]);
        assert!(Rule { hosts: hosts("*"), ..rule.clone() }.is_about("anything.example"));
        assert_eq!(Rule::from_json(&rule.to_json()), Some(rule));
        assert_eq!(address("1.2.3.4").unwrap().to_string(), "1.2.3.4:53");
        assert_eq!(address(" 1.2.3.4:54 ").unwrap().port(), 54);
        assert!(address("::1").is_some() && address("dns.example").is_none() && address("").is_none());
    }

    #[test]
    fn asks_the_rules_server() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = server.local_addr().unwrap().to_string();
        let asked = std::thread::spawn(move || {
            let mut asked = 0;
            loop {
                let mut buffer = [0; 600];
                let (n, from) = server.recv_from(&mut buffer).unwrap();
                asked += 1;
                let mut all = buffer[..n].to_vec();
                let last = all[13] == b'z';
                all[2] |= 0x80;
                if last {
                    all[3] |= 3;
                } else {
                    // Another name for it comes first.
                    all[7] = 2;
                    all.extend([0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 9, 0, 2, 0xc0, 12]);
                    all.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4, 10, 1, 2, 3]);
                }
                // Not meant for this question
                server.send_to(&[0; 12], from).unwrap();
                server.send_to(&all, from).unwrap();
                if last {
                    break asked;
                }
            }
        });
        let (root, dirs) = crate::warm::tests::dirs("dns");
        let settings = Settings::new(dirs.settings.clone());
        let rule = |name: &str, h: &str, server: &str, on| Rule { name: name.into(), hosts: hosts(h), server: server.into(), on };
        // The first that is about it, but not one that is off
        settings.set_dns_rules(&[rule("off", "*", "127.0.0.1:1", false), rule("a", "test.invalid", &at, true), rule("b", "*", "no address", true)]).unwrap();
        *SETTINGS.lock().unwrap() = Some(dirs.settings.clone());
        for _ in 0..2 {
            let mut found = std::ptr::null_mut();
            let hints = libc::addrinfo { ai_family: libc::AF_INET, ..unsafe { std::mem::zeroed() } };
            unsafe {
                assert_eq!(getaddrinfo(c"game.test.invalid".as_ptr(), c"0".as_ptr(), &hints, &mut found), 0);
                assert_eq!((*((*found).ai_addr as *const libc::sockaddr_in)).sin_addr.s_addr, u32::from_ne_bytes([10, 1, 2, 3]));
                libc::freeaddrinfo(found);
            }
        }
        assert_eq!(redirected(c"z.test.invalid"), Some(Err(libc::EAI_NONAME)));
        assert_eq!(redirected(c"other.invalid"), Some(Err(libc::EAI_AGAIN)));
        assert_eq!(redirected(c"127.0.0.1"), None);
        // The second time it was known.
        assert_eq!(asked.join().unwrap(), 2);
        let _ = std::fs::remove_dir_all(root);
    }
}
