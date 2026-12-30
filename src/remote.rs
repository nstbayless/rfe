//! Games on other computers: addresses such as sftp://me@nas/roms, and reading from there.
//! SFTP goes through the system's ssh, so that everything in the user's ~/.ssh counts: names of
//! computers, keys, the agent, jump hosts and known hosts. FTP goes through `quick`, or like FTPS
//! through libcurl. A folder
//! of this computer can be treated like one on a server too: file:///mnt/slow/roms.
//! Servers are only ever read from: there is nothing here that writes, renames or deletes, and there
//! must not be.
use crate::secrets::Secrets;
use crate::settings::Settings;
use curl::easy::{Easy, InfoType};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "android"))]
use std::process::{Child, Command, Stdio};
#[cfg(not(target_os = "android"))]
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scheme {
    Sftp,
    Ftp,
    Ftps,
    /// This computer
    File,
}

impl Scheme {
    pub fn name(self) -> &'static str {
        match self {
            Scheme::Sftp => "sftp",
            Scheme::Ftp => "ftp",
            Scheme::Ftps => "ftps",
            Scheme::File => "file",
        }
    }
}

/// A place on a server. As text it is a URL, but without %20 and the like: names are as they are.
#[derive(Clone, Debug, PartialEq)]
pub struct Address {
    pub scheme: Scheme,
    /// Empty: whatever ssh takes, or "anonymous"
    pub user: String,
    host: String,
    port: Option<u16>,
    /// Starts with "/", and has no other needless ones. "/~" is the folder one gets to at first.
    pub path: String,
}

/// Is this an address, and not a file here?
pub fn is_remote(path: &Path) -> bool {
    path.to_str().and_then(|p| p.split_once("://")).is_some_and(|(s, _)| scheme(s).is_some())
}

fn scheme(name: &str) -> Option<Scheme> {
    match name.to_ascii_lowercase().as_str() {
        "sftp" | "ssh" => Some(Scheme::Sftp),
        "ftp" => Some(Scheme::Ftp),
        "ftps" | "ftpes" => Some(Scheme::Ftps),
        "file" => Some(Scheme::File),
        _ => None,
    }
}

/// What the user knows the games folder on a server by that a file is in: its host, or the name of a mounted one, and
/// as much of its path as it takes to tell it from their other `folders`
pub fn name_of(folders: &[std::path::PathBuf], file: &Path) -> String {
    // The most to say is after the least.
    let names = |folder: &Path| -> Vec<String> {
        let address = Address::of(folder);
        let path = address.as_ref().map_or_else(|| folder.to_string_lossy().into_owned(), |a| a.path.clone());
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        match address.filter(|a| a.scheme != Scheme::File) {
            Some(a) => (0..=parts.len()).map(|n| [&[a.host.as_str()], &parts[..n]].concat().join("/")).collect(),
            None => (1..=parts.len()).map(|n| parts[parts.len() - n..].join("/")).collect(),
        }
    };
    let own = folders.iter().filter(|f| file.starts_with(f)).max_by_key(|f| f.as_os_str().len());
    let own = own.map(|f| f.as_path()).or_else(|| file.parent()).unwrap_or(file);
    let others: Vec<Vec<String>> = folders.iter().filter(|f| *f != own).map(|f| names(f)).collect();
    let is_clear = |n: usize, name: &String| !others.iter().any(|o| o.get(n).or(o.last()) == Some(name));
    let all = names(own);
    all.iter().enumerate().find(|(n, name)| is_clear(*n, name)).map_or_else(|| own.to_string_lossy().into_owned(), |(_, name)| name.clone())
}

/// Could a server's file have this name here? Nothing may get out of the folder it is put into.
fn is_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains('/') && !name.chars().any(char::is_control) && name.len() <= 255
}

impl Address {
    /// Also a password, if there is one in it: it is never kept as a part of the address.
    pub fn parse(text: &str) -> Result<(Address, Option<String>), String> {
        let text = text.trim();
        let Some((scheme, rest)) = text.split_once("://").and_then(|(s, rest)| Some((scheme(s)?, rest))) else {
            return Err(t!("The address must start with sftp://, ftps://, ftp:// or file://").into());
        };
        let (server, path) = rest.find('/').map_or((rest, None), |at| (&rest[..at], Some(&rest[at..])));
        let (login, server) = server.rsplit_once('@').unwrap_or(("", server));
        let (user, password) = login.split_once(':').map_or((login, None), |(u, p)| (u, Some(p.to_string())));
        let (host, port) = match server.strip_prefix('[').and_then(|s| s.split_once(']')) {
            Some((host, port)) => (host, port.strip_prefix(':')),
            None => server.split_once(':').map_or((server, None), |(h, p)| (h, Some(p))),
        };
        // These become arguments of ssh.
        let here = scheme == Scheme::File;
        if here && !server.is_empty() {
            return Err(t!("file:// requires a local path, e.g. file:///mnt/roms").into());
        }
        if !here && host.is_empty() || host.starts_with('-') || !host.chars().all(|c| c.is_alphanumeric() || "._-:%".contains(c)) {
            return Err(t!("Invalid hostname: \"{host}\"", host));
        }
        if user.starts_with('-') || user.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(t!("Invalid username: \"{user}\"", user));
        }
        let port = match port {
            None | Some("") => None,
            Some(p) => Some(p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| t!("Invalid port: \"{p}\"", p))?),
        };
        let usual = match scheme {
            Scheme::Sftp => 22,
            Scheme::Ftp => 21,
            // It may be either of two.
            Scheme::Ftps | Scheme::File => 0,
        };
        // ssh_config tells names apart by their case.
        let mut address = Address { scheme, user: user.into(), host: if scheme == Scheme::Sftp { host.into() } else { host.to_lowercase() }, port: port.filter(|p| *p != usual), path: String::new() };
        for name in path.unwrap_or("~").split('/').filter(|n| !matches!(*n, "" | ".")) {
            if !is_name(name) {
                return Err(t!("Unsupported characters in address: \"{name}\"", name = name.escape_debug()));
            }
            address.path += "/";
            address.path += name;
        }
        if address.path.is_empty() {
            address.path = "/".into();
        }
        Ok((address, password))
    }

    pub fn of(path: &Path) -> Option<Address> {
        Address::parse(path.to_str().filter(|_| is_remote(path))?).ok().map(|a| a.0)
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// Without the path
    pub fn server(&self) -> String {
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        let port = self.port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{}://{user}{host}{port}", self.scheme.name())
    }

    pub fn at(&self, path: &str) -> Address {
        Address { path: path.into(), ..self.clone() }
    }

    pub fn to_path(&self) -> PathBuf {
        self.to_string().into()
    }

    /// The name of its password in secrets.json
    pub fn secret(&self) -> String {
        format!("password for {}", self.server())
    }

    /// From the folder that one gets to at first, if it is given like that
    fn from_home(&self, path: &str) -> Option<String> {
        path.strip_prefix("/~").filter(|p| p.is_empty() || p.starts_with('/')).map(|p| p.trim_start_matches('/').to_string())
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}{}", self.server(), self.path)
    }
}

/// The folder's path with a name in it
pub fn join(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}

/// The folder it is in; that of "/" is itself.
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("/", |(folder, _)| if folder.is_empty() { "/" } else { folder })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String,
    pub folder: bool,
    pub size: u64,
    /// When it was changed, or just a number that changes with it, below 2^32
    pub time: u64,
}

impl Item {
    pub fn signature(&self) -> String {
        format!("{}-{}", self.size, self.time)
    }
}

/// Why there is no connection
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    /// There is none, or it is wrong.
    Password,
    /// The server is not known yet: the fingerprint of its key.
    HostKey(String),
    /// Nobody vouches for its certificate: the key's fingerprint, and whether it was another before.
    Certificate(String, bool),
    Other(String),
}

impl Trouble {
    /// For when nobody can be asked
    pub fn explain(&self, address: &Address) -> String {
        let server = address.server();
        match self {
            Trouble::Password => t!("{server}: authentication failed. Reconnect in Settings > Library > Games folders.", server),
            Trouble::HostKey(_) | Trouble::Certificate(_, false) => t!("{server}: host not trusted. Reconnect in Settings > Library > Games folders.", server),
            Trouble::Certificate(_, true) => t!("{server}: certificate changed. Reconnect in Settings > Library > Games folders.", server),
            Trouble::Other(e) => format!("{server}: {e}"),
        }
    }
}

/// Why something could not be read
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// The connection is gone; otherwise it is only about this file or folder.
    pub lost: bool,
    pub text: String,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

fn lost(e: impl std::fmt::Display) -> Failure {
    Failure { lost: true, text: t!("connection lost ({e})", e) }
}

/// A connection. Paths are those of `Address`.
pub trait Server: Send {
    /// Does what can be done before the next `read` is known, so that it begins sooner.
    fn ready(&mut self) {}
    /// Does it cost little to end a `read` early? Otherwise as much as is asked for comes anyway.
    fn may_stop(&self) -> bool {
        true
    }
    /// Someone waits: rather give up soon and connect again than hope that a transfer goes on.
    fn hurry(&mut self) {}
    /// Without what cannot be a file here
    fn list(&mut self, folder: &str) -> Result<Vec<Item>, Failure>;
    /// Several at once, which is a lot faster if the server is far away. Err: the connection is lost.
    fn list_many(&mut self, folders: &[String]) -> Result<Vec<Result<Vec<Item>, Failure>>, Failure> {
        let mut all = Vec::new();
        for folder in folders {
            match self.list(folder) {
                Err(e) if e.lost => return Err(e),
                result => all.push(result),
            }
        }
        Ok(all)
    }
    /// Gives `sink` what is in the file from `from` on, up to `len` bytes, until it returns false.
    fn read(&mut self, path: &str, from: u64, len: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Failure>;
}

/// `trust`: a key's fingerprint from `Trouble::HostKey` that the user has agreed to
pub fn connect(address: &Address, secrets: &Secrets, settings: &Settings, trust: Option<&str>) -> Result<Box<dyn Server>, Trouble> {
    match address.scheme {
        Scheme::Sftp => Ok(Box::new(Sftp::connect(address, trust)?)),
        Scheme::File => Ok(Box::new(Here)),
        Scheme::Ftp => Ok(Box::new(Swift::connect(address, &secrets.get(&address.secret()))?)),
        _ => Ok(Box::new(Ftp::connect(address, &secrets.get(&address.secret()), settings.certificate(&address.server()))?)),
    }
}

/// This computer, treated like a server
struct Here;

impl Here {
    fn place(path: &str) -> PathBuf {
        match path.strip_prefix("/~").filter(|p| p.is_empty() || p.starts_with('/')) {
            Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or("/".into())).join(rest.trim_start_matches('/')),
            None => path.into(),
        }
    }
}

impl Server for Here {
    fn list(&mut self, folder: &str) -> Result<Vec<Item>, Failure> {
        let all = Here::place(folder).read_dir().map_err(|e| Failure { lost: false, text: format!("{folder}: {e}") })?;
        // Links are followed; one that leads nowhere stays out.
        let item = |entry: std::fs::DirEntry| {
            let (name, facts) = (entry.file_name().into_string().ok().filter(|n| is_name(n))?, entry.path().metadata().ok()?);
            let time = facts.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |t| t.as_secs() & 0xffff_ffff);
            (facts.is_dir() || facts.is_file()).then(|| Item { name, folder: facts.is_dir(), size: facts.len(), time })
        };
        Ok(all.flatten().filter_map(item).collect())
    }

    fn read(&mut self, path: &str, from: u64, len: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Failure> {
        use std::io::{Seek, SeekFrom};
        let failed = |e: std::io::Error| Failure { lost: false, text: format!("{path}: {e}") };
        let mut file = std::fs::File::open(Here::place(path)).map_err(failed)?;
        file.seek(SeekFrom::Start(from)).map_err(failed)?;
        let (mut file, mut part) = (file.take(len), vec![0; 256 << 10]);
        loop {
            let n = file.read(&mut part).map_err(failed)?;
            if n == 0 || !sink(&part[..n]) {
                return Ok(());
            }
        }
    }
}

/// The computers that the user's ssh knows by name, with what else is known of them
pub fn ssh_hosts() -> Vec<(String, String)> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Vec::new() };
    let mut all = Vec::new();
    read_ssh_config(&home.join(".ssh/config"), &home.join(".ssh"), 0, &mut all);
    all.into_iter().filter(|h| !h.git && Address::parse(&format!("sftp://{}", h.name)).is_ok_and(|a| a.0.host == h.name)).map(|h| (h.name, h.real)).collect()
}

#[derive(Default)]
struct SshHost {
    name: String,
    /// What it is really called
    real: String,
    /// It is there for git, and has no files to show.
    git: bool,
}

fn read_ssh_config(file: &Path, folder: &Path, depth: usize, all: &mut Vec<SshHost>) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    // From here on in `all`: what the lines are about
    let mut about = all.len();
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
        let (key, value) = line.split_once(|c: char| c.is_whitespace() || c == '=').unwrap_or((line, ""));
        let value = value.trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim();
        let words = value.split_whitespace().map(|w| w.trim_matches('"'));
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                about = all.len();
                for name in words.take_while(|w| !w.starts_with('#')).filter(|w| !w.contains(['*', '?', '!'])) {
                    if !all.iter().any(|h| h.name == name) {
                        all.push(SshHost { name: name.into(), ..Default::default() });
                    }
                }
            }
            "match" => about = all.len(),
            "hostname" => all[about..].iter_mut().for_each(|h| h.real = value.trim_matches('"').into()),
            "user" => all[about..].iter_mut().for_each(|h| h.git = value == "git"),
            "include" if depth < 8 => {
                for name in words {
                    let path = name.strip_prefix("~/").map_or_else(|| folder.join(name), |n| folder.with_file_name(n));
                    included(&path).iter().for_each(|f| read_ssh_config(f, folder, depth + 1, all));
                }
                about = all.len();
            }
            _ => {}
        }
    }
}

/// The files that an Include names, which may have a * in the last part
fn included(path: &Path) -> Vec<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let Some((start, end)) = name.split_once('*') else { return vec![path.into()] };
    let fits = |n: &str| n.len() >= start.len() + end.len() && n.starts_with(start) && n.ends_with(end) && (!n.starts_with('.') || start.starts_with('.'));
    let folder = path.parent().unwrap_or(Path::new("/"));
    let mut all: Vec<PathBuf> = folder.read_dir().into_iter().flatten().flatten().filter(|e| e.file_name().to_str().is_some_and(fits)).map(|e| e.path()).collect();
    all.sort();
    all
}

// --------------------------------------------------------------------------
// SFTP, version 3
// --------------------------------------------------------------------------

/// ssh runs rfe itself to ask for things. These tell that process what it is for.
const ASKPASS: &str = "RFE_ASKPASS";
const TRUST: &str = "RFE_TRUST";
/// What it says to this one, among ssh's own messages
const KEY_MARK: &str = "rfe-host-key:";
const PASSWORD_MARK: &str = "rfe-needs-password";

/// If this process was started by ssh with a question: answers it.
pub fn answer_ssh() -> Option<std::process::ExitCode> {
    let server = std::env::var(ASKPASS).ok()?;
    let question = std::env::args().nth(1).unwrap_or_default();
    if let Some(print) = fingerprint(&question).filter(|_| question.contains("yes/no")) {
        let agreed = std::env::var(TRUST).is_ok_and(|t| t == print);
        if !agreed {
            eprintln!("{KEY_MARK} {print}");
        }
        println!("{}", if agreed { "yes" } else { "no" });
        return Some(std::process::ExitCode::SUCCESS);
    }
    let secrets = Secrets { path: crate::cores::Dirs::from_env().ok()?.secrets };
    let password = Address::parse(&server).map(|a| secrets.get(&a.0.secret())).unwrap_or_default();
    if password.is_empty() || question.contains("yes/no") {
        eprintln!("{PASSWORD_MARK}");
        return Some(std::process::ExitCode::FAILURE);
    }
    println!("{password}");
    Some(std::process::ExitCode::SUCCESS)
}

/// "ED25519 key fingerprint is SHA256:abc." has one.
fn fingerprint(text: &str) -> Option<String> {
    let at = text.find("SHA256:")?;
    Some(text[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || ":+/=".contains(*c)).collect())
}

#[cfg(not(target_os = "android"))]
fn ssh_trouble(said: &str) -> Trouble {
    if said.contains("IDENTIFICATION HAS CHANGED") {
        return Trouble::Other(t!("host key changed: server reinstalled, or connection intercepted. Remove the old key with ssh-keygen -R to accept the new one.").into());
    }
    if let Some(print) = said.split_once(KEY_MARK).and_then(|s| fingerprint(s.1)) {
        return Trouble::HostKey(print);
    }
    if let Some(ways) = said.split_once("Permission denied (").map(|s| s.1.split(')').next().unwrap_or_default()) {
        if !ways.contains("password") && !ways.contains("keyboard-interactive") {
            return Trouble::Other(t!("missing SSH key").into());
        }
        return Trouble::Password;
    }
    if said.contains(PASSWORD_MARK) {
        return Trouble::Password;
    }
    if said.contains("subsystem request failed") {
        return Trouble::Other(t!("SFTP not available").into());
    }
    let last = said.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or(t!("no response"));
    Trouble::Other(last.trim_start_matches("ssh: ").into())
}

struct Sftp {
    /// ssh, or on Android libssh2's connection: what holds the channel open
    #[cfg(not(target_os = "android"))]
    child: Child,
    #[cfg(target_os = "android")]
    _connection: Box<dyn std::any::Any + Send>,
    to: Box<dyn Write + Send>,
    from: std::io::BufReader<Box<dyn Read + Send>>,
    last: u32,
    address: Address,
    /// The file that was read last, and its handle
    reading: Option<(String, Vec<u8>)>,
}

#[cfg(not(target_os = "android"))]
impl Drop for Sftp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(any(target_os = "android", test))]
// On the desktop only its tests use it.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[path = "remote_ssh2.rs"]
mod ssh2_channel;

const PART: u32 = 32 << 10;
/// So many parts are asked for before the first has come: otherwise distance makes it slow. If a lot is read, it
/// becomes more and more, up to the other.
const AHEAD: usize = 64;
const MOST_AHEAD: usize = 512;

mod kind {
    pub const INIT: u8 = 1;
    pub const VERSION: u8 = 2;
    pub const OPEN: u8 = 3;
    pub const CLOSE: u8 = 4;
    pub const READ: u8 = 5;
    pub const OPENDIR: u8 = 11;
    pub const READDIR: u8 = 12;
    pub const STAT: u8 = 17;
    pub const STATUS: u8 = 101;
    pub const HANDLE: u8 = 102;
    pub const DATA: u8 = 103;
    pub const NAME: u8 = 104;
    pub const ATTRS: u8 = 105;
}

/// Takes a packet apart. What is not there is a broken packet.
struct Packet<'a>(&'a [u8]);

impl<'a> Packet<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Failure> {
        let (first, rest) = self.0.split_at_checked(n).ok_or_else(|| lost(t!("invalid response")))?;
        self.0 = rest;
        Ok(first)
    }

    fn u32(&mut self) -> Result<u32, Failure> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap_or_default()))
    }

    fn u64(&mut self) -> Result<u64, Failure> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap_or_default()))
    }

    fn string(&mut self) -> Result<&'a [u8], Failure> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    /// Its size, time and kind
    fn attributes(&mut self) -> Result<(u64, u64, u32), Failure> {
        let flags = self.u32()?;
        let size = if flags & 1 != 0 { self.u64()? } else { 0 };
        if flags & 2 != 0 {
            self.take(8)?;
        }
        let mode = if flags & 4 != 0 { self.u32()? } else { 0 };
        let time = if flags & 8 != 0 { (self.u32()?, self.u32()?).1 } else { 0 };
        if flags & 0x8000_0000 != 0 {
            for _ in 0..self.u32()? {
                self.string()?;
                self.string()?;
            }
        }
        Ok((size, time as u64, mode & 0o170000))
    }
}

const FOLDER: u32 = 0o040000;
const LINK: u32 = 0o120000;
const FILE: u32 = 0o100000;

impl Sftp {
    #[cfg(target_os = "android")]
    fn connect(address: &Address, trust: Option<&str>) -> Result<Sftp, Trouble> {
        let channel = ssh2_channel::open(address, trust)?;
        let from = std::io::BufReader::with_capacity(256 << 10, channel.from);
        let mut sftp = Sftp { _connection: channel.keep, to: channel.to, from, last: 0, address: address.clone(), reading: None };
        match sftp.send(kind::INIT, &3u32.to_be_bytes()).and_then(|()| sftp.receive()) {
            Ok((kind::VERSION, _)) => Ok(sftp),
            Ok(_) => Err(Trouble::Other(t!("unexpected response").into())),
            Err(e) => Err(Trouble::Other(e.text)),
        }
    }

    #[cfg(not(target_os = "android"))]
    fn connect(address: &Address, trust: Option<&str>) -> Result<Sftp, Trouble> {
        let exe = crate::cores::program().map_err(|e| Trouble::Other(e.to_string()))?;
        let mut ssh = Command::new("ssh");
        for option in [
            "ConnectTimeout=15", "ServerAliveInterval=15", "ServerAliveCountMax=3", "NumberOfPasswordPrompts=1", "ForwardAgent=no", "ForwardX11=no",
            "ClearAllForwardings=yes", "PermitLocalCommand=no", "ControlMaster=no", "RequestTTY=no", "RemoteCommand=none", "LogLevel=ERROR",
        ] {
            ssh.arg("-o").arg(option);
        }
        if let Some(port) = address.port {
            ssh.arg("-p").arg(port.to_string());
        }
        if !address.user.is_empty() {
            ssh.arg("-l").arg(&address.user);
        }
        ssh.arg("-s").arg("--").arg(&address.host).arg("sftp");
        ssh.env("SSH_ASKPASS", exe).env("SSH_ASKPASS_REQUIRE", "force").env(ASKPASS, address.server()).env("LC_ALL", "C").env_remove(TRUST);
        if let Some(print) = trust {
            ssh.env(TRUST, print);
        }
        let mut child = ssh.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| {
            Trouble::Other(if e.kind() == std::io::ErrorKind::NotFound { t!("OpenSSH client (ssh) is not installed").into() } else { e.to_string() })
        })?;
        let (Some(to), Some(from), Some(mut errors)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            return Err(Trouble::Other(t!("cannot start ssh").into()));
        };
        let said = Arc::new(Mutex::new(Vec::new()));
        let shared = said.clone();
        // It has to be read for as long as ssh runs, or that would come to a halt.
        let listener = std::thread::spawn(move || {
            let mut buf = [0; 1024];
            while let Ok(n @ 1..) = errors.read(&mut buf) {
                let mut said = shared.lock().unwrap_or_else(|e| e.into_inner());
                if said.len() < 64 << 10 {
                    said.extend_from_slice(&buf[..n]);
                }
            }
        });
        let from: Box<dyn Read + Send> = Box::new(from);
        let mut sftp = Sftp { child, to: Box::new(to), from: std::io::BufReader::with_capacity(256 << 10, from), last: 0, address: address.clone(), reading: None };
        let hello = sftp.send(kind::INIT, &3u32.to_be_bytes()).and_then(|()| sftp.receive());
        match hello {
            Ok((kind::VERSION, _)) => Ok(sftp),
            _ => {
                let _ = sftp.child.kill();
                let _ = sftp.child.wait();
                let _ = listener.join();
                let said = said.lock().unwrap_or_else(|e| e.into_inner());
                Err(ssh_trouble(&String::from_utf8_lossy(&said)))
            }
        }
    }

    fn send(&mut self, kind: u8, body: &[u8]) -> Result<(), Failure> {
        let mut packet = (body.len() as u32 + 1).to_be_bytes().to_vec();
        packet.push(kind);
        packet.extend_from_slice(body);
        self.to.write_all(&packet).and_then(|()| self.to.flush()).map_err(lost)
    }

    fn receive(&mut self) -> Result<(u8, Vec<u8>), Failure> {
        let mut head = [0; 5];
        self.from.read_exact(&mut head).map_err(lost)?;
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if !(1..=1 << 20).contains(&len) {
            return Err(lost(t!("invalid response")));
        }
        let mut body = vec![0; len - 1];
        self.from.read_exact(&mut body).map_err(lost)?;
        Ok((head[4], body))
    }

    /// Returns the request's number.
    fn ask(&mut self, kind: u8, parts: &[&[u8]]) -> Result<u32, Failure> {
        self.last = self.last.wrapping_add(1);
        let body = [&self.last.to_be_bytes()[..]].iter().chain(parts).copied().collect::<Vec<_>>().concat();
        self.send(kind, &body)?;
        Ok(self.last)
    }

    /// The answer, without the number. An error's text, if that is what it was
    fn answer(&mut self) -> Result<(u32, Result<(u8, Vec<u8>), (u32, String)>), Failure> {
        let (kind, mut body) = self.receive()?;
        let id = Packet(&body).u32()?;
        body.drain(..4);
        if kind == kind::STATUS {
            let mut p = Packet(&body);
            let code = p.u32()?;
            let text = p.string().map(|t| String::from_utf8_lossy(t).into_owned()).unwrap_or_default();
            return Ok((id, Err((code, text))));
        }
        Ok((id, Ok((kind, body))))
    }

    /// As the protocol has strings
    fn path(&self, path: &str) -> Vec<u8> {
        let path = match self.address.from_home(path) {
            Some(p) if p.is_empty() => ".".into(),
            Some(p) => p,
            None => path.to_string(),
        };
        [&(path.len() as u32).to_be_bytes(), path.as_bytes()].concat()
    }

    /// Opens a file for reading, and returns its handle with the length of that, as it is sent back.
    fn open(&mut self, path: &str) -> Result<Vec<u8>, Failure> {
        let name = self.path(path);
        // "Read", and no attributes
        let id = self.ask(kind::OPEN, &[&name, &[0, 0, 0, 1, 0, 0, 0, 0]])?;
        match self.answer()? {
            (i, Ok((kind::HANDLE, handle))) if i == id => Ok(handle),
            (i, Err((_, text))) if i == id => Err(Failure { lost: false, text: format!("{path}: {text}") }),
            _ => Err(lost(t!("unexpected response"))),
        }
    }

    fn close(&mut self, handle: &[u8]) -> Result<(), Failure> {
        self.ask(kind::CLOSE, &[handle])?;
        self.answer().map(|_| ())
    }
}

/// How many folders are open at the same time. Servers have a limit, of 100 and more.
const FOLDERS: usize = 48;

impl Server for Sftp {
    fn may_stop(&self) -> bool {
        false
    }

    fn list(&mut self, folder: &str) -> Result<Vec<Item>, Failure> {
        self.list_many(&[folder.to_string()])?.pop().unwrap_or(Ok(Vec::new()))
    }

    fn list_many(&mut self, folders: &[String]) -> Result<Vec<Result<Vec<Item>, Failure>>, Failure> {
        enum Asked {
            Open(usize),
            Read(usize, Vec<u8>),
            /// Is it a link to a folder or a file? Which of the names
            Link(usize, usize),
            Close,
        }
        let mut results: Vec<Result<Vec<(String, (u64, u64, u32))>, Failure>> = folders.iter().map(|_| Ok(Vec::new())).collect();
        let mut asked: std::collections::HashMap<u32, Asked> = Default::default();
        let mut links: VecDeque<(usize, usize)> = VecDeque::new();
        let mut next = 0;
        loop {
            while asked.len() < FOLDERS {
                if let Some((n, i)) = links.pop_front() {
                    let Ok(found) = &results[n] else { continue };
                    let path = self.path(&join(&folders[n], &found[i].0));
                    asked.insert(self.ask(kind::STAT, &[&path])?, Asked::Link(n, i));
                } else if let Some(folder) = folders.get(next) {
                    let path = self.path(folder);
                    asked.insert(self.ask(kind::OPENDIR, &[&path])?, Asked::Open(next));
                    next += 1;
                } else {
                    break;
                }
            }
            if asked.is_empty() {
                break;
            }
            let (id, answer) = self.answer()?;
            match (asked.remove(&id), answer) {
                (Some(Asked::Open(n)), Ok((kind::HANDLE, handle))) => {
                    asked.insert(self.ask(kind::READDIR, &[&handle])?, Asked::Read(n, handle));
                }
                (Some(Asked::Open(n)), Err((_, text))) => results[n] = Err(Failure { lost: false, text: format!("{}: {text}", folders[n]) }),
                (Some(Asked::Read(n, handle)), Ok((kind::NAME, body))) => {
                    let mut p = Packet(&body);
                    for _ in 0..p.u32()? {
                        let name = p.string()?;
                        p.string()?;
                        let attributes = p.attributes()?;
                        let (Some(name), Ok(found)) = (std::str::from_utf8(name).ok().filter(|n| is_name(n)), &mut results[n]) else { continue };
                        if attributes.2 == LINK || attributes.2 == 0 {
                            links.push_back((n, found.len()));
                        }
                        found.push((name.to_string(), attributes));
                    }
                    asked.insert(self.ask(kind::READDIR, &[&handle])?, Asked::Read(n, handle));
                }
                // The end is an "error": 1. After another one, what there was would not be all.
                (Some(Asked::Read(n, handle)), Err((code, text))) => {
                    if code != 1 {
                        results[n] = Err(Failure { lost: false, text: format!("{}: {text}", folders[n]) });
                    }
                    asked.insert(self.ask(kind::CLOSE, &[&handle])?, Asked::Close);
                }
                (Some(Asked::Link(n, i)), Ok((kind::ATTRS, body))) => {
                    if let Ok(found) = &mut results[n] {
                        found[i].1 = Packet(&body).attributes()?;
                    }
                }
                // It leads nowhere, and so stays out.
                (Some(Asked::Link(..)), Err(_)) | (Some(Asked::Close), Err(_)) => {}
                _ => return Err(lost(t!("unexpected response"))),
            }
        }
        let is_file = |(name, (size, time, mode)): (String, (u64, u64, u32))| (mode == FOLDER || mode == FILE).then_some(Item { name, folder: mode == FOLDER, size, time });
        Ok(results.into_iter().map(|r| r.map(|found| found.into_iter().filter_map(is_file).collect())).collect())
    }

    fn read(&mut self, path: &str, from: u64, len: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Failure> {
        struct Slot {
            id: u32,
            at: u64,
            want: u32,
            got: Option<Vec<u8>>,
        }
        // It stays open: the next part is mostly of the same one.
        let handle = match self.reading.take() {
            Some((of, handle)) if of == path => handle,
            other => {
                if let Some((_, old)) = other {
                    self.close(&old)?;
                }
                self.open(path)?
            }
        };
        let ask = |s: &mut Sftp, at: u64, want: u32| -> Result<Slot, Failure> {
            Ok(Slot { id: s.ask(kind::READ, &[&handle, &at.to_be_bytes(), &want.to_be_bytes()])?, at, want, got: None })
        };
        let (mut next, end) = (from, from.saturating_add(len));
        let mut slots: VecDeque<Slot> = VecDeque::new();
        let (mut waiting, mut done, mut ahead, mut came) = (0, false, AHEAD, 0);
        let mut problem = None;
        loop {
            while !done && slots.len() < ahead && next < end {
                let want = PART.min((end - next).min(PART as u64) as u32);
                slots.push_back(ask(self, next, want)?);
                next += want as u64;
                waiting += 1;
            }
            if waiting == 0 {
                break;
            }
            let (id, answer) = self.answer()?;
            waiting -= 1;
            let Some(slot) = slots.iter_mut().find(|s| s.id == id) else { continue };
            slot.got = Some(match answer {
                Ok((kind::DATA, body)) => Packet(&body).string()?.to_vec(),
                // The end of the file
                Err((1, _)) => Vec::new(),
                Err((_, text)) => {
                    (problem, done) = (Some(Failure { lost: false, text: format!("{path}: {text}") }), true);
                    Vec::new()
                }
                Ok(_) => return Err(lost(t!("unexpected response"))),
            });
            while !done {
                let Some(data) = slots.front_mut().and_then(|s| s.got.take()) else { break };
                let Some(slot) = slots.pop_front() else { break };
                done = data.is_empty() || !sink(&data);
                came += 1;
                if came >= 2 * ahead {
                    ahead = (ahead * 2).min(MOST_AHEAD);
                }
                // Less than what was asked for may come before the end, too.
                if !done && data.len() < slot.want as usize {
                    slots.push_front(ask(self, slot.at + data.len() as u64, slot.want - data.len() as u32)?);
                    waiting += 1;
                }
            }
        }
        if let Some(problem) = problem {
            self.close(&handle)?;
            return Err(problem);
        }
        self.reading = Some((path.into(), handle));
        Ok(())
    }
}

// --------------------------------------------------------------------------
// FTP and FTPS
// --------------------------------------------------------------------------

#[path = "remote_ftp.rs"]
mod quick;
use quick::{Bad, Quick};

/// FTP the quick way, or libcurl's if the server does not take that
struct Swift {
    quick: Option<Quick>,
    /// Did the server take a path the way `quick` tells it, for a list and for a file? Then what it refuses is not there.
    known: [bool; 2],
    slow: Option<Ftp>,
    address: Address,
    password: String,
}

impl Swift {
    fn connect(address: &Address, password: &str) -> Result<Swift, Trouble> {
        let mut new = Swift { quick: None, known: [false; 2], slow: None, address: address.clone(), password: password.into() };
        match new.log_in() {
            Ok(quick) => new.quick = Some(quick),
            Err(Bad::Refused(530, _)) => return Err(Trouble::Password),
            // It is told by libcurl what is wrong, if that can not do it either.
            Err(_) => new.slow = Some(Ftp::connect(address, password, None)?),
        }
        Ok(new)
    }

    fn log_in(&self) -> Result<Quick, Bad> {
        let user = if self.address.user.is_empty() { "anonymous" } else { &self.address.user };
        let password = if self.address.user.is_empty() && self.password.is_empty() { "anonymous" } else { &self.password };
        Quick::connect(&self.address.host, self.address.port.unwrap_or(21), user, password)
    }

    /// Does it the quick way. None: that is not for this server.
    fn quickly<T>(&mut self, file: bool, path: &str, mut what: impl FnMut(&mut Quick, &str) -> Result<T, Bad>) -> Option<Result<T, Failure>> {
        let quick = self.quick.as_mut()?;
        let place = self.address.from_home(path).map_or_else(|| path.to_string(), |rest| quick.from_home(&rest));
        let mut result = what(quick, &place);
        if matches!(result, Err(Bad::Refused(425 | 426, _))) {
            // The way for data that was opened before is no longer there.
            result = what(quick, &place);
        }
        match result {
            Ok(done) => {
                self.known[file as usize] = true;
                Some(Ok(done))
            }
            Err(Bad::Refused(_, text)) if self.known[file as usize] => Some(Err(Failure { lost: false, text: format!("{path}: {text}") })),
            Err(Bad::Refused(..)) => {
                self.quick = None;
                None
            }
            Err(Bad::Lost(text)) => Some(Err(Failure { lost: true, text: format!("{path}: {text}") })),
        }
    }

    fn slowly(&mut self) -> Result<&mut Ftp, Failure> {
        if self.slow.is_none() {
            self.slow = Some(Ftp::connect(&self.address, &self.password, None).map_err(|t| Failure { lost: true, text: t.explain(&self.address) })?);
        }
        self.slow.as_mut().ok_or_else(|| lost(t!("no response")))
    }
}

impl Server for Swift {
    fn ready(&mut self) {
        // What is wrong shows with the next command.
        let _ = self.quick.as_mut().map(Quick::ready);
    }

    /// libcurl has to log in again then.
    fn may_stop(&self) -> bool {
        self.quick.is_some()
    }

    fn hurry(&mut self) {
        self.quick.as_mut().map(|q| q.set_patience(Duration::from_secs(8)));
        self.slow.as_mut().map(Server::hurry);
    }

    fn list(&mut self, folder: &str) -> Result<Vec<Item>, Failure> {
        let listed = self.quickly(false, folder, |q, folder| q.list(folder).map(|text| (text, q.exact)));
        match listed {
            Some(listed) => listed.map(|(text, exact)| items(&text, exact)),
            None => self.slowly()?.list(folder),
        }
    }

    fn read(&mut self, path: &str, from: u64, len: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Failure> {
        if len == 0 {
            return Ok(());
        }
        let mut left = len;
        let read = self.quickly(true, path, |q, path| q.read(path, from, &mut |b| {
            let b = &b[..b.len().min(left.min(usize::MAX as u64) as usize)];
            left -= b.len() as u64;
            sink(b) && left > 0
        }));
        match read {
            Some(read) => read,
            None => self.slowly()?.read(path, from, len, sink),
        }
    }
}

/// What a listing says
fn items(text: &[u8], exact: bool) -> Vec<Item> {
    let lines = text.split(|b| *b == b'\n').filter_map(|l| std::str::from_utf8(l).ok()).map(|l| l.trim_end_matches('\r'));
    lines.filter_map(if exact { exact_line } else { list_line }).filter(|i| is_name(&i.name)).collect()
}

struct Ftp {
    easy: Easy,
    /// "ftp://host:21/"
    base: String,
    address: Address,
    /// Does it know the newer way of listing? None: not tried yet
    exact: Option<bool>,
    /// Did it take the last whole path in one CWD? Otherwise each folder on the way is a CWD of its
    /// own, and a round trip: many, in a deep folder, far away.
    whole: bool,
    /// Requests since a whole path was last tried
    since_whole: u32,
}

/// libcurl's CURLFTPMETHOD_MULTICWD and CURLFTPMETHOD_SINGLECWD, which the crate does not have
const EACH_FOLDER: std::ffi::c_long = 1;
const WHOLE_PATH: std::ffi::c_long = 3;
/// A server can begin to take whole paths: when it did not, they are tried again after so many requests.
const TRY_WHOLE_AGAIN: u32 = 100;

/// Options that the crate has no function for. With no text: as it was at first
fn set_number(easy: &Easy, option: curl_sys::CURLoption, value: std::ffi::c_long) {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), option, value) };
}

fn unset(easy: &Easy, option: curl_sys::CURLoption) {
    unsafe { curl_sys::curl_easy_setopt(easy.raw(), option, std::ptr::null::<std::ffi::c_char>()) };
}

impl Ftp {
    fn connect(address: &Address, password: &str, certificate: Option<String>) -> Result<Ftp, Trouble> {
        // FTPS is either of two things: encrypted from the start, on a port of its own, or (more often
        // now) from the first command on, on the usual one.
        let ways: &[(&str, Option<u16>)] = match (address.scheme, address.port) {
            (Scheme::Ftps, None) => &[("ftp", Some(21)), ("ftps", Some(990))],
            (Scheme::Ftps, Some(990)) => &[("ftps", None)],
            (Scheme::Ftps, _) => &[("ftp", None), ("ftps", None)],
            _ => &[("ftp", None)],
        };
        let mut first = None;
        for (scheme, port) in ways {
            match Ftp::connect_as(address, password, certificate.as_deref(), scheme, port.or(address.port)) {
                Err(Trouble::Other(e)) => drop(first.get_or_insert(Trouble::Other(e))),
                result => return result,
            }
        }
        Err(first.unwrap_or(Trouble::Other(t!("no response").into())))
    }

    fn connect_as(address: &Address, password: &str, certificate: Option<&str>, scheme: &str, port: Option<u16>) -> Result<Ftp, Trouble> {
        let secure = address.scheme == Scheme::Ftps;
        let bare = Address { scheme: Scheme::Ftp, user: String::new(), port, ..address.clone() }.server();
        let base = format!("{scheme}{}/", bare.trim_start_matches("ftp"));
        let new = || -> Result<Easy, curl::Error> {
            let mut easy = Easy::new();
            easy.connect_timeout(Duration::from_secs(15))?;
            easy.low_speed_limit(1)?;
            easy.low_speed_time(Duration::from_secs(30))?;
            easy.tcp_keepalive(true)?;
            easy.username(if address.user.is_empty() { "anonymous" } else { &address.user })?;
            easy.password(if address.user.is_empty() && password.is_empty() { "anonymous" } else { password })?;
            if secure {
                // For everything, or not at all
                set_number(&easy, curl_sys::CURLOPT_USE_SSL, curl_sys::CURLUSESSL_ALL as std::ffi::c_long);
            }
            Ok(easy)
        };
        let failed = |e: curl::Error| Trouble::Other(describe(&e));
        let mut easy = new().map_err(failed)?;
        if let Some(key) = certificate.filter(|_| secure) {
            // The user has vouched for just this one.
            easy.ssl_verify_peer(false).and_then(|()| easy.ssl_verify_host(false)).and_then(|()| easy.pinned_public_key(key)).map_err(failed)?;
        }
        let mut ftp = Ftp { easy, base, address: address.clone(), exact: None, whole: true, since_whole: 0 };
        let Err(e) = ftp.fetch_list("/~", true) else { 
            ftp.exact = Some(true);
            return Ok(ftp);
        };
        // CURLE_SSL_PINNEDPUBKEYNOTMATCH
        let changed = e.code() == 90;
        if e.is_login_denied() {
            return Err(Trouble::Password);
        }
        if changed || e.is_peer_failed_verification() || e.is_ssl_cacert() {
            let mut easy = new().map_err(failed)?;
            return Err(key_of(&mut easy, &ftp.base).map_or_else(|| Trouble::Other(describe(&e)), |key| Trouble::Certificate(key, changed)));
        }
        if is_lost(&e) {
            return Err(Trouble::Other(describe(&e)));
        }
        // It was only the way of listing.
        ftp.fetch_list("/~", false).map_err(|e| if e.is_login_denied() { Trouble::Password } else { Trouble::Other(describe(&e)) })?;
        ftp.exact = Some(false);
        Ok(ftp)
    }

    fn url(&mut self, path: &str, folder: bool) -> String {
        let home = self.address.from_home(path);
        // From the server's top it has to start with another "/": "%2Fa/b" is "/a/b", which is
        // "CWD /a/b", or "CWD /", "CWD a" for each folder on the way.
        let rest = home.as_deref().unwrap_or(path.trim_start_matches('/'));
        let mut url = self.base.clone();
        if home.is_none() {
            url += "%2F";
        }
        let names: Vec<String> = rest.split('/').filter(|n| !n.is_empty()).map(|n| self.easy.url_encode(n.as_bytes())).collect();
        url += &names.join("/");
        if folder && !url.ends_with('/') {
            url += "/";
        }
        url
    }

    /// Does what asks for a path, the way of going there that worked last: the whole path in one
    /// CWD, or each folder on the way. If the server would not go there, the other way is tried,
    /// and kept if it works, as the server can change. Whole paths are tried again now and then.
    fn by_path<T>(&mut self, mut what: impl FnMut(&mut Ftp) -> Result<T, curl::Error>) -> Result<T, curl::Error> {
        let whole = self.whole || self.since_whole >= TRY_WHOLE_AGAIN;
        let mut go = |ftp: &mut Ftp, whole: bool| {
            set_number(&ftp.easy, curl_sys::CURLOPT_FTP_FILEMETHOD, if whole { WHOLE_PATH } else { EACH_FOLDER });
            ftp.since_whole = if whole { 0 } else { ftp.since_whole + 1 };
            let result = what(ftp);
            // CURLE_REMOTE_ACCESS_DENIED: a CWD failed. Otherwise this way works.
            if !matches!(&result, Err(e) if e.code() == 9) {
                ftp.whole = whole;
            }
            result
        };
        match go(self, whole) {
            Err(e) if e.code() == 9 => go(self, !whole),
            result => result,
        }
    }

    fn fetch_list(&mut self, folder: &str, exact: bool) -> Result<Vec<u8>, curl::Error> {
        self.by_path(|ftp| ftp.fetch_list_once(folder, exact))
    }

    fn fetch_list_once(&mut self, folder: &str, exact: bool) -> Result<Vec<u8>, curl::Error> {
        let url = self.url(folder, true);
        self.easy.url(&url)?;
        unset(&self.easy, curl_sys::CURLOPT_RANGE);
        if exact {
            self.easy.custom_request("MLSD")?;
        } else {
            unset(&self.easy, curl_sys::CURLOPT_CUSTOMREQUEST);
        }
        let mut all = Vec::new();
        let mut transfer = self.easy.transfer();
        transfer.write_function(|data| {
            all.extend_from_slice(data);
            // No folder is this large.
            Ok(if all.len() > 64 << 20 { 0 } else { data.len() })
        })?;
        let result = transfer.perform();
        drop(transfer);
        result.map(|()| all)
    }
}

/// The certificate's key, as libcurl wants it to be told. It tells it, when another is expected;
/// that is before the password would be sent.
fn key_of(easy: &mut Easy, url: &str) -> Option<String> {
    const NONE: &str = "sha256//AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    easy.ssl_verify_peer(false).ok()?;
    easy.ssl_verify_host(false).ok()?;
    easy.pinned_public_key(NONE).ok()?;
    easy.verbose(true).ok()?;
    easy.url(url).ok()?;
    let mut said = String::new();
    let mut transfer = easy.transfer();
    transfer.debug_function(|kind, text| {
        if matches!(kind, InfoType::Text) {
            said += &String::from_utf8_lossy(text);
        }
    }).ok()?;
    let _ = transfer.perform();
    drop(transfer);
    let key = said.split_once("public key hash: ")?.1.split_whitespace().next()?;
    key.starts_with("sha256//").then(|| key.to_string())
}

fn is_lost(e: &curl::Error) -> bool {
    e.is_couldnt_connect() || e.is_couldnt_resolve_host() || e.is_operation_timedout() || e.is_got_nothing() || e.is_send_error() || e.is_recv_error()
        || e.is_ssl_connect_error() || e.is_use_ssl_failed() || e.is_login_denied() || e.is_peer_failed_verification() || matches!(e.code(), 8 | 10 | 12 | 13 | 14 | 90)
}

fn describe(e: &curl::Error) -> String {
    e.extra_description().unwrap_or(e.description()).trim().to_string()
}

impl Server for Ftp {
    fn may_stop(&self) -> bool {
        false
    }

    fn hurry(&mut self) {
        let _ = self.easy.low_speed_time(Duration::from_secs(6));
    }

    fn list(&mut self, folder: &str) -> Result<Vec<Item>, Failure> {
        let exact = self.exact.unwrap_or(true);
        let text = self.fetch_list(folder, exact).map_err(|e| Failure { lost: is_lost(&e), text: format!("{folder}: {}", describe(&e)) })?;
        Ok(items(&text, exact))
    }

    fn read(&mut self, path: &str, from: u64, len: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Failure> {
        if len == 0 {
            return Ok(());
        }
        let url = self.url(path, false);
        let mut stopped = false;
        let result = self.by_path(|ftp| {
            let mut left = len;
            ftp.easy.url(&url)?;
            unset(&ftp.easy, curl_sys::CURLOPT_CUSTOMREQUEST);
            if from == 0 && len == u64::MAX {
                unset(&ftp.easy, curl_sys::CURLOPT_RANGE);
            } else {
                ftp.easy.range(&format!("{from}-{}", from.saturating_add(len - 1).min(i64::MAX as u64 - 1)))?;
            }
            let mut transfer = ftp.easy.transfer();
            transfer.write_function(|data| {
                let part = &data[..data.len().min(left.min(usize::MAX as u64) as usize)];
                left -= part.len() as u64;
                if stopped || !sink(part) {
                    stopped = true;
                    return Ok(0);
                }
                Ok(data.len())
            })?;
            transfer.perform()
        });
        match result {
            Err(e) if !stopped => Err(Failure { lost: is_lost(&e), text: format!("{path}: {}", describe(&e)) }),
            _ => Ok(()),
        }
    }
}

/// For times that are not in seconds: only whether it is the same matters.
fn number(time: &str) -> u64 {
    crc32fast::hash(time.as_bytes()) as u64
}

/// "type=file;size=123;modify=20260102030405; name", as in RFC 3659
fn exact_line(line: &str) -> Option<Item> {
    let (facts, name) = line.split_once(' ')?;
    let fact = |wanted: &str| facts.split(';').find_map(|f| f.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case(wanted)).map(|f| f.1));
    let folder = match fact("type")?.to_ascii_lowercase().as_str() {
        "file" => false,
        "dir" => true,
        _ => return None,
    };
    let size = fact("size").and_then(|s| s.parse().ok()).unwrap_or(0);
    Some(Item { name: name.into(), folder, size, time: fact("modify").map_or(0, number) })
}

/// The older way has no rules: like "ls -l", or like DOS.
fn list_line(line: &str) -> Option<Item> {
    let mut words = Vec::new();
    let mut at = 0;
    for word in line.split(' ') {
        if !word.is_empty() {
            words.push((at, word));
        }
        at += word.len() + 1;
    }
    let after = |i: usize| words.get(i).map(|w| line[w.0..].to_string());
    if line.starts_with(|c: char| c.is_ascii_digit()) {
        let (_, what) = words.get(2)?;
        let folder = *what == "<DIR>";
        let size = if folder { 0 } else { what.replace(',', "").parse().ok()? };
        return Some(Item { name: after(3)?, folder, size, time: number(&format!("{} {}", words[0].1, words[1].1)) });
    }
    let folder = match line.chars().next()? {
        'd' => true,
        '-' => false,
        _ => return None,
    };
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month = (2..words.len().min(7)).find(|i| MONTHS.contains(&words[*i].1) && words[i - 1].1.parse::<u64>().is_ok())?;
    // The name comes one space after the time, and may start with some itself.
    let time = words.get(month + 2)?;
    let name = line.get(time.0 + time.1.len() + 1..)?.to_string();
    // The time of day turns into the year after a while.
    let day = words[month + 1].1;
    Some(Item { name, folder, size: words[month - 1].1.parse().ok()?, time: number(&format!("{} {day}", words[month].1)) })
}

// --------------------------------------------------------------------------

/// Is this folder on another computer all the same, by way of the system? It is slower then.
pub fn is_network_mount(folder: &Path) -> bool {
    std::fs::read_to_string("/proc/self/mounts").is_ok_and(|m| on_network(&m, folder))
}

/// How much the disk that this is on has left
pub fn free_space(folder: &Path) -> Option<u64> {
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    let folder = std::ffi::CString::new(folder.as_os_str().as_encoded_bytes()).ok()?;
    let known = unsafe { libc::statvfs(folder.as_ptr(), s.as_mut_ptr()) } == 0;
    let s = unsafe { s.assume_init() };
    known.then_some(s.f_bavail as u64 * s.f_frsize as u64)
}

fn on_network(mounts: &str, folder: &Path) -> bool {
    let kinds = ["nfs", "nfs4", "cifs", "smb3", "smbfs", "9p", "afs", "ceph", "davfs", "fuse.sshfs", "fuse.rclone", "fuse.curlftpfs", "fuse.gvfsd-fuse", "fuse.davfs2", "fuse.glusterfs"];
    let mount = mounts.lines().filter_map(|l| {
        let mut words = l.split(' ');
        let (at, kind) = (words.nth(1)?, words.next()?);
        let at = at.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\");
        folder.starts_with(&at).then_some((at.len(), kind))
    });
    // The last one of those at the same place lies on top.
    mount.max_by_key(|m| m.0).is_some_and(|m| kinds.contains(&m.1))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Files in memory
    #[derive(Clone, Default)]
    pub struct Fake {
        pub files: BTreeMap<String, Vec<u8>>,
        /// What was read, for all copies of it
        pub read: Arc<Mutex<Vec<(String, u64)>>>,
    }

    impl Server for Fake {
        fn list(&mut self, folder: &str) -> Result<Vec<Item>, Failure> {
            let start = join(folder, "");
            let mut all: BTreeMap<String, Item> = BTreeMap::new();
            for (path, data) in &self.files {
                let Some(rest) = path.strip_prefix(&start) else { continue };
                let (name, folder) = rest.split_once('/').map_or((rest, false), |r| (r.0, true));
                all.insert(name.into(), Item { name: name.into(), folder, size: if folder { 0 } else { data.len() as u64 }, time: 1000 });
            }
            if all.is_empty() { Err(Failure { lost: false, text: "no such folder".into() }) } else { Ok(all.into_values().collect()) }
        }

        fn read(&mut self, path: &str, from: u64, len: u64, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Failure> {
            let data = self.files.get(path).ok_or(Failure { lost: false, text: "no such file".into() })?;
            let data = &data[(from as usize).min(data.len())..];
            let data = &data[..data.len().min(len.min(1 << 40) as usize)];
            self.read.lock().unwrap().push((path.into(), data.len() as u64));
            sink(data);
            Ok(())
        }
    }

    #[test]
    fn names_of_servers() {
        let folders: Vec<std::path::PathBuf> = ["ftp://a.example/snes", "ftp://b.example/roms/snes", "ftp://b.example/roms/nes", "file:///mnt/one/games", "file:///mnt/two/games", "file:///mnt/disk", "/home/me/roms", "ftp://c.example/x", "sftp://c.example/x"].iter().map(|f| f.into()).collect();
        let name = |file: &str| name_of(&folders, Path::new(file));
        assert_eq!(name("ftp://a.example/snes/x/G.sfc"), "a.example");
        assert_eq!(name("ftp://b.example/roms/nes/G.nes"), "b.example/roms/nes");
        assert_eq!((name("file:///mnt/two/games/G.nes"), name("file:///mnt/disk/G.nes")), ("two/games".into(), "disk".into()));
        // Not in one of them, and no telling them apart by that
        assert_eq!((name("ftp://d.example/y/G.nes"), name("sftp://c.example/x/G.nes")), ("d.example".into(), "sftp://c.example/x".into()));
    }

    #[test]
    fn this_computer() {
        let root = std::env::temp_dir().join(format!("rfe-here-{}", std::process::id()));
        std::fs::create_dir_all(root.join("snes")).unwrap();
        std::fs::write(root.join("a.nes"), b"0123456789").unwrap();
        std::os::unix::fs::symlink(root.join("snes"), root.join("link")).unwrap();
        std::os::unix::fs::symlink("/nowhere", root.join("broken")).unwrap();
        let mut all = Here.list(root.to_str().unwrap()).unwrap();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(all.iter().map(|i| (i.name.as_str(), i.folder)).collect::<Vec<_>>(), [("a.nes", false), ("link", true), ("snes", true)]);
        assert!(all[0].size == 10 && all[0].time > 1_600_000_000);
        let mut read = Vec::new();
        Here.read(root.join("a.nes").to_str().unwrap(), 3, 4, &mut |b| { read.extend_from_slice(b); true }).unwrap();
        assert_eq!(read, b"3456");
        assert!(!Here.list("/nowhere/at/all").unwrap_err().lost);
        // The names in ssh's settings
        std::fs::create_dir_all(root.join(".ssh/more")).unwrap();
        std::fs::write(root.join(".ssh/config"), "Host *\n User x\nInclude more/*.conf\nhost NAS \"tv\" !not web-?\n  HostName=192.168.1.5\n# Host no\nHost hub\n HostName github.com\n User git\nMatch host y\n HostName z\n").unwrap();
        std::fs::write(root.join(".ssh/more/a.conf"), "Host = deck\nHostName deck.lan\n").unwrap();
        let mut hosts = Vec::new();
        read_ssh_config(&root.join(".ssh/config"), &root.join(".ssh"), 0, &mut hosts);
        let shown: Vec<_> = hosts.iter().map(|h| (h.name.as_str(), h.real.as_str(), h.git)).collect();
        assert_eq!(shown, [("deck", "deck.lan", false), ("NAS", "192.168.1.5", false), ("tv", "192.168.1.5", false), ("hub", "github.com", true)]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn addresses() {
        let show = |text: &str| Address::parse(text).map(|(a, p)| (a.to_string(), p));
        let ok = |a: &str| Ok((a.to_string(), None));
        assert_eq!(show(" SFTP://Me@NAS:22//roms/./snes/ "), ok("sftp://Me@NAS/roms/snes"));
        assert_eq!((show("ftp://NAS/a"), show("file:///mnt//roms/"), show("FILE:///")), (ok("ftp://nas/a"), ok("file:///mnt/roms"), ok("file:///")));
        assert_eq!(show("ftpes://nas:2121"), ok("ftps://nas:2121/~"));
        assert_eq!((show("sftp://nas/"), show("sftp://nas/~/roms")), (ok("sftp://nas/"), ok("sftp://nas/~/roms")));
        assert_eq!(show("ftp://[fe80::1%eth0]:2100/a b#c?%20"), ok("ftp://[fe80::1%eth0]:2100/a b#c?%20"));
        assert_eq!(show("ftp://me:p@ss:w@nas/x"), Ok(("ftp://me@nas/x".into(), Some("p@ss:w".into()))));
        for bad in ["nas/roms", "http://nas/", "sftp://", "sftp://-oProxyCommand=x/", "sftp://-l@nas/", "sftp://nas:x/", "sftp://nas/a/../b", "file://nas/a", "file:///a/../b", "ftp://nas/a\r\nDELE b"] {
            assert!(show(bad).is_err(), "{bad}");
        }
        assert!(is_remote(Path::new("sftp://nas/a.nes")) && !is_remote(Path::new("/a/sftp://b")) && !is_remote(Path::new("https://nas")));
        // Paths work as they do for files.
        let game = Address::parse("sftp://nas/roms/a.nes").unwrap().0.to_path();
        assert!(game.starts_with("sftp://nas/roms") && !game.starts_with("sftp://nas/rom") && game.file_stem().unwrap() == "a");
        assert_eq!((parent("/a/b"), parent("/a"), parent("/"), join("/", "a").as_str()), ("/a", "/", "/", "/a"));
    }

    #[test]
    fn listings() {
        let item = |name: &str, folder, size| Some((name.to_string(), folder, size));
        let of = |i: Option<Item>| i.map(|i| (i.name, i.folder, i.size));
        assert_eq!(of(exact_line("Type=file;Size=42;Modify=20260102030405;UNIX.mode=0644; a  b.nes")), item("a  b.nes", false, 42));
        assert_eq!(of(exact_line("type=cdir;modify=20260102030405; .")), None);
        let unix = "-rw-r--r--   1 me  users  1234 Dec 24 10:11  Lion King, The.sfc";
        assert_eq!(of(list_line(unix)), item(" Lion King, The.sfc", false, 1234));
        assert_eq!(list_line(unix).unwrap().time, list_line(&unix.replace("10:11", " 2026")).unwrap().time);
        assert_eq!(of(list_line("drwxr-xr-x 2 me 4096 Jan  1  2020 May 5")), item("May 5", true, 4096));
        assert_eq!(of(list_line("12-24-26  10:11AM       <DIR>          Mega Drive")), item("Mega Drive", true, 0));
        assert_eq!(of(list_line("12-24-26  10:11AM                99 a.md")), item("a.md", false, 99));
        assert_eq!((of(list_line("total 5")), of(list_line("lrwxrwxrwx 1 me me 3 Jan 1 2020 a -> b"))), (None, None));
        assert!(!is_name("../x") && !is_name("..") && !is_name("a\nb") && is_name("a..b"));
    }

    #[test]
    fn what_ssh_says() {
        let key = "The authenticity of host 'nas (1.2.3.4)' can't be established.\nED25519 key fingerprint is SHA256:ab+/c1.\nAre you sure (yes/no/[fingerprint])? ";
        assert_eq!(fingerprint(key).as_deref(), Some("SHA256:ab+/c1"));
        assert_eq!(ssh_trouble("rfe-host-key: SHA256:ab+/c1\nHost key verification failed.\n"), Trouble::HostKey("SHA256:ab+/c1".into()));
        assert_eq!(ssh_trouble("rfe-needs-password\nme@nas: Permission denied (publickey,password).\n"), Trouble::Password);
        assert!(matches!(ssh_trouble("me@nas: Permission denied (publickey).\n"), Trouble::Other(e) if e.contains("key")));
        assert_eq!(ssh_trouble("ssh: Could not resolve hostname nas: Name or service not known\n"), Trouble::Other("Could not resolve hostname nas: Name or service not known".into()));
    }

    #[test]
    fn mounts() {
        let mounts = "/dev/sda / ext4 rw 0 0\nnas:/x /mnt/my\\040nas nfs4 rw 0 0\n/dev/sdb /mnt/my\\040nas/usb ext4 rw 0 0\n";
        let is = |p: &str| on_network(mounts, Path::new(p));
        assert!(is("/mnt/my nas/roms") && !is("/mnt/my nas/usb/roms") && !is("/home/me"));
    }

    /// An FTP server for the tests, with /a/b/c/f.bin. `whole`: does it take a path through more
    /// than one folder in one CWD, which can change. Says what CWDs it was given.
    fn ftp_server(whole: Arc<std::sync::atomic::AtomicBool>) -> (u16, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cwds = Arc::new(Mutex::new(Vec::new()));
        let told = cwds.clone();
        std::thread::spawn(move || {
            for control in listener.incoming().flatten() {
                let mut to = control.try_clone().unwrap();
                let mut say = |line: &str| to.write_all(format!("{line}\r\n").as_bytes()).unwrap();
                say("220 test");
                let (mut cwd, mut data) = (String::from("/"), None::<TcpListener>);
                for line in BufReader::new(control).lines() {
                    let Ok(line) = line else { break };
                    let (command, argument) = line.split_once(' ').unwrap_or((&line, ""));
                    let path = |to: &str| match to {
                        _ if to.starts_with('/') => to.to_string(),
                        _ => join(&cwd, to),
                    };
                    let mut send = |text: &[u8], say: &mut dyn FnMut(&str)| {
                        say("150 here");
                        data.take().unwrap().accept().unwrap().0.write_all(text).unwrap();
                        say("226 done");
                    };
                    match command {
                        "USER" => say("331 password"),
                        "PASS" => say("230 in"),
                        "PWD" => say("257 \"/\""),
                        "TYPE" => say("200 ok"),
                        "CWD" => {
                            told.lock().unwrap().push(argument.to_string());
                            let to = path(argument).trim_end_matches('/').to_string();
                            let known = ["", "/a", "/a/b", "/a/b/c"].contains(&to.as_str());
                            let whole = whole.load(std::sync::atomic::Ordering::Relaxed);
                            if known && (whole || !argument.trim_matches('/').contains('/')) {
                                cwd = if to.is_empty() { "/".into() } else { to };
                                say("250 there");
                            } else {
                                say("550 no");
                            }
                        }
                        "EPSV" => {
                            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                            say(&format!("229 passive (|||{}|)", listener.local_addr().unwrap().port()));
                            data = Some(listener);
                        }
                        "MLSD" => {
                            let list = match cwd.as_str() {
                                "/a/b/c" => "type=file;size=11;modify=20260102030405; f.bin\r\n",
                                "/a/b" => "type=dir;modify=20260102030405; c\r\n",
                                "/a" => "type=dir;modify=20260102030405; b\r\n",
                                _ => "type=dir;modify=20260102030405; a\r\n",
                            };
                            send(list.as_bytes(), &mut say);
                        }
                        "SIZE" if path(argument) == "/a/b/c/f.bin" => say("213 11"),
                        "RETR" if path(argument) == "/a/b/c/f.bin" => send(b"hello world", &mut say),
                        "SIZE" | "RETR" => say("550 no"),
                        "QUIT" => break,
                        _ => say("502 no"),
                    }
                }
            }
        });
        (port, cwds)
    }

    #[test]
    fn ftp_paths_in_one_cwd_or_each_folder() {
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        let names = |items: Vec<Item>| items.into_iter().map(|i| i.name).collect::<Vec<_>>();
        let whole = Arc::new(AtomicBool::new(true));
        let (port, cwds) = ftp_server(whole.clone());
        let address = Address::parse(&format!("ftp://127.0.0.1:{port}/a")).unwrap().0;
        let mut ftp = Ftp::connect(&address, "", None).unwrap();
        let read = |ftp: &mut Ftp| {
            let mut got = Vec::new();
            ftp.read("/a/b/c/f.bin", 0, u64::MAX, &mut |d| { got.extend_from_slice(d); true }).map(|()| got)
        };
        let last = |n: usize| cwds.lock().unwrap().iter().rev().take(n).rev().cloned().collect::<Vec<_>>();

        // A whole path in one CWD, while the server takes it
        assert_eq!(names(ftp.list("/a/b/c").unwrap()), ["f.bin"]);
        assert!(ftp.whole && last(1) == ["/a/b/c"], "{:?}", last(9));
        assert_eq!(read(&mut ftp).unwrap(), b"hello world");

        // It stops taking it: each folder on the way, from then on
        whole.store(false, Relaxed);
        assert_eq!(names(ftp.list("/a/b").unwrap()), ["c"]);
        assert!(!ftp.whole && last(3) == ["/", "a", "b"], "{:?}", last(9));
        assert_eq!(read(&mut ftp).unwrap(), b"hello world");
        assert!(ftp.list("/a/nothing").is_err());
        assert_eq!(names(ftp.list("/a").unwrap()), ["b"]);
        assert!(!ftp.whole);

        // It takes it again: noticed when whole paths are tried again. (curl sends no CWD for the
        // folder it is in: these are two.)
        whole.store(true, Relaxed);
        for n in 0..TRY_WHOLE_AGAIN {
            let folder = ["/a/b", "/a/b/c"][n as usize % 2];
            assert!(!ftp.list(folder).unwrap().is_empty());
        }
        assert!(ftp.whole && last(1) == ["/a/b/c"], "{:?}", last(9));
        assert_eq!(read(&mut ftp).unwrap(), b"hello world");

        // From the start without it
        let whole = Arc::new(AtomicBool::new(false));
        let (port, _) = ftp_server(whole);
        let address = Address::parse(&format!("ftp://127.0.0.1:{port}/")).unwrap().0;
        let mut ftp = Ftp::connect(&address, "", None).unwrap();
        assert_eq!(read(&mut ftp).unwrap(), b"hello world");
        assert_eq!(names(ftp.list("/a/b/c").unwrap()), ["f.bin"]);
        assert!(!ftp.whole);
    }
}
