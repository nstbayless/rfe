//! SFTP's channel on Android, which has no ssh program: libssh2 makes the connection and opens the
//! "sftp" subsystem, as `ssh -s host sftp` does on the desktop. What goes through it is remote.rs's
//! own SFTP, which only reads; libssh2's SFTP, which could do more, is not used.
//!
//! What ssh has in ~/.ssh is in the app's: config (HostName, User, Port, IdentityFile), known_hosts,
//! and the keys ssh looks for, id_ed25519, id_ecdsa and id_rsa. HOME is the app's folder (android.rs).
//! The app makes no key of its own: only keys the user put there are used.
use super::{Address, Trouble};
use crate::secrets::Secrets;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Holds the connection open, with its parts for each way
pub struct Channel {
    pub keep: Box<dyn std::any::Any + Send>,
    pub to: Box<dyn Write + Send>,
    pub from: Box<dyn Read + Send>,
}

fn folder() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".ssh")
}

/// What ~/.ssh/config says of a host: HostName, User, Port, IdentityFile. The first value counts, as for ssh.
#[derive(Debug, Default, PartialEq)]
struct Config {
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identities: Vec<PathBuf>,
}

/// Does the name fit an ssh pattern, with * and ?
fn fits(pattern: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some(b'?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b) && go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

fn config(text: &str, host: &str, home: &Path) -> Config {
    let mut config = Config::default();
    let mut applies = true;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (key, value) = line.split_once(|c: char| c.is_whitespace() || c == '=').unwrap_or((line, ""));
        let value = value.trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim().trim_matches('"');
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                let words: Vec<&str> = value.split_whitespace().collect();
                let denied = words.iter().filter_map(|w| w.strip_prefix('!')).any(|w| fits(w, host));
                applies = !denied && words.iter().filter(|w| !w.starts_with('!')).any(|w| fits(w, host));
            }
            // Its conditions are not followed: what it says does not count.
            "match" => applies = false,
            _ if !applies => {}
            "hostname" => drop(config.host_name.get_or_insert_with(|| value.replace("%h", host))),
            "user" => drop(config.user.get_or_insert_with(|| value.into())),
            "port" => config.port = config.port.or(value.parse().ok()),
            "identityfile" => config.identities.push(value.strip_prefix("~/").map_or_else(|| value.into(), |v| home.join(v))),
            _ => {}
        }
    }
    config
}

/// The keys tried, as ssh does: those IdentityFile names, else its usual ones in ~/.ssh
fn keys(config: &Config) -> Vec<PathBuf> {
    match config.identities.is_empty() {
        true => ["id_ed25519", "id_ecdsa", "id_rsa"].map(|name| folder().join(name)).into(),
        false => config.identities.clone(),
    }
}

/// "SHA256:…", as ssh shows it
fn fingerprint(key: &[u8]) -> String {
    ssh_key::PublicKey::from_bytes(key).map(|k| k.fingerprint(ssh_key::HashAlg::Sha256).to_string()).unwrap_or_else(|_| t!("unknown key").into())
}

pub fn open(address: &Address, trust: Option<&str>) -> Result<Channel, Trouble> {
    let other = |e: &dyn std::fmt::Display| Trouble::Other(e.to_string());
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config = config(&std::fs::read_to_string(folder().join("config")).unwrap_or_default(), &address.host, &home);
    let host = config.host_name.clone().unwrap_or_else(|| address.host.clone());
    let port = address.port.or(config.port).unwrap_or(22);
    let user = Some(address.user.clone()).filter(|u| !u.is_empty()).or(config.user.clone())
        .ok_or_else(|| Trouble::Other(t!("no user name: give it in the address, e.g. sftp://me@{host}", host = address.host).into()))?;

    let places = (host.as_str(), port).to_socket_addrs().map_err(|e| Trouble::Other(format!("{host}: {e}")))?;
    let mut tcp = Err(Trouble::Other(format!("{host}: {}", t!("no response"))));
    for place in places {
        match TcpStream::connect_timeout(&place, Duration::from_secs(15)) {
            Ok(stream) => {
                tcp = Ok(stream);
                break;
            }
            Err(e) => tcp = Err(Trouble::Other(format!("{host}: {e}"))),
        }
    }
    let mut session = ssh2::Session::new().map_err(|e| other(&e))?;
    session.set_tcp_stream(tcp?);
    // As ssh's ServerAliveInterval of 15 seconds, three times, on the desktop
    session.set_timeout(45_000);
    session.handshake().map_err(|e| Trouble::Other(format!("{host}: {e}")))?;

    // The server's key must be the one known, or the one the user agreed to.
    let (key, kind) = session.host_key().ok_or_else(|| Trouble::Other(t!("no host key").into()))?;
    let print = fingerprint(key);
    let mut known = session.known_hosts().map_err(|e| other(&e))?;
    let known_file = folder().join("known_hosts");
    let _ = known.read_file(&known_file, ssh2::KnownHostFileKind::OpenSSH);
    match known.check_port(&host, port, key) {
        ssh2::CheckResult::Match => {}
        ssh2::CheckResult::Mismatch => return Err(Trouble::Other(t!("host key changed: server reinstalled, or connection intercepted").into())),
        _ if trust == Some(print.as_str()) => {
            let name = if port == 22 { host.clone() } else { format!("[{host}]:{port}") };
            known.add(&name, key, "", kind.into()).map_err(|e| other(&e))?;
            std::fs::create_dir_all(folder()).map_err(|e| other(&e))?;
            known.write_file(&known_file, ssh2::KnownHostFileKind::OpenSSH).map_err(|e| other(&e))?;
        }
        _ => return Err(Trouble::HostKey(print)),
    }

    // Keys first, then a password, if one was given for this server
    for private in keys(&config).iter().filter(|p| p.exists()) {
        if session.userauth_pubkey_file(&user, None, private, None).is_ok() {
            break;
        }
    }
    if !session.authenticated() {
        let password = crate::cores::Dirs::from_env().map(|d| Secrets { path: d.secrets }.get(&address.secret())).unwrap_or_default();
        let methods = session.auth_methods(&user).unwrap_or_default().to_string();
        if !password.is_empty() {
            let _ = session.userauth_password(&user, &password);
        }
        if !session.authenticated() {
            if methods.contains("password") {
                return Err(Trouble::Password);
            }
            return Err(Trouble::Other(t!("missing SSH key").into()));
        }
    }

    let mut channel = session.channel_session().map_err(|e| other(&e))?;
    channel.subsystem("sftp").map_err(|_| Trouble::Other(t!("SFTP not available").into()))?;
    let (to, from) = (channel.stream(0), channel.stream(0));
    Ok(Channel { keep: Box::new((session, channel)), to: Box::new(to), from: Box::new(from) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_config() {
        let home = Path::new("/h");
        let text = "Host *.lan\n User lan\nHost nas vault !other\n  HostName = 192.168.1.5\n Port 2222\n IdentityFile ~/.ssh/k\nHost *\n User me\n Port 22\nMatch host x\n User no\n";
        assert_eq!(config(text, "vault", home), Config { host_name: Some("192.168.1.5".into()), user: Some("me".into()), port: Some(2222), identities: vec!["/h/.ssh/k".into()] });
        assert_eq!(config(text, "tv.lan", home), Config { user: Some("lan".into()), port: Some(22), ..Default::default() });
        assert!(fits("mind*", "MINDFANG") && fits("?as", "nas") && !fits("?as", "nass"));
    }

    #[test]
    fn host_key_fingerprint() {
        let key = ssh_key::PublicKey::from_openssh("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIZz9ICcj9e+zNmWmupByordCOlY3JJbPhCyYLixdDQQ").unwrap();
        assert_eq!(fingerprint(&key.to_bytes().unwrap()), "SHA256:wMEmNWNs8CVMjEPd6aIoiWL0kCT6V534CnjvJv7hGyc");
    }
}
