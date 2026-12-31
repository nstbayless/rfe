//! Newer versions of rfe itself, for the Android app: release.sh puts them on GitHub, with a file that
//! says what the newest is. That file is signed with a key that is not on GitHub, and has the SHA-256
//! of the app: so who gets into the account there cannot give anybody another rfe.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]
use crate::cores::{agent, receive, Dirs, Progress};
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The newest release's, always; the files themselves are taken from the one that it names.
const RELEASES: &str = "https://github.com/nstbayless/rfe-releases/releases";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// More than what release.sh lets through
const MOST: u64 = 1 << 16;

/// The public half of rfe-update.pem, see release.sh: 0x04 || X || Y
const KEY: [u8; 65] = [
    0x04, 0xe5, 0xf2, 0x68, 0xd4, 0x4c, 0x42, 0xbb, 0xa8, 0xbc, 0x21, 0xd4, 0xa1, 0x50, 0x81, 0x32, 0xd4, 0xb1, 0x17, 0x95, 0xd1, 0xfc,
    0x24, 0x15, 0x46, 0xd7, 0x99, 0xeb, 0x8b, 0x64, 0x04, 0x9c, 0x1d, 0x17, 0x6e, 0xa7, 0xf6, 0x8d, 0x62, 0x5e, 0x95, 0x78, 0xed, 0x2d,
    0x4d, 0x94, 0xa5, 0xa8, 0x9f, 0xec, 0xba, 0x69, 0x0c, 0xfc, 0x54, 0x56, 0x4e, 0xdb, 0x13, 0xd5, 0x73, 0xd0, 0x2a, 0x4a, 0x2d,
];

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// What is new, as plain text
    pub notes: String,
    /// The app's file there
    name: String,
    size: u64,
    sha256: String,
}

/// 1.2.3, and nothing else
fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = version.split('.').map(|p| p.parse().ok().filter(|_| p.bytes().all(|b| b.is_ascii_digit()))).collect::<Option<_>>()?;
    parts.try_into().ok()
}

fn is_newer(version: &str, than: &str) -> bool {
    matches!((numbers(version), numbers(than)), (Some(a), Some(b)) if a > b)
}

/// What the file says: {"signed": "what is below, as text", "signature": "hex, of ECDSA P-256 over the text's SHA-256"}
/// The text: {"version", "notes", "files": {"android": {"name", "size", "sha256"}}}
fn read(key: &[u8; 65], file: &[u8]) -> Option<Release> {
    let outer: Value = serde_json::from_slice(file).ok()?;
    let (signed, signature) = (outer["signed"].as_str()?, outer["signature"].as_str()?);
    let bytes: Vec<u8> = (0..signature.len()).step_by(2).map(|i| u8::from_str_radix(signature.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
    VerifyingKey::from_sec1_bytes(key).ok()?.verify_prehash(&Sha256::digest(signed), &Signature::from_der(&bytes).ok()?).ok()?;
    let says: Value = serde_json::from_str(signed).ok()?;
    let app = &says["files"]["android"];
    let text = |v: &Value| v.as_str().map(String::from);
    let release = Release { version: text(&says["version"])?, notes: text(&says["notes"])?, name: text(&app["name"])?, size: app["size"].as_u64()?, sha256: text(&app["sha256"])? };
    // These become part of an address.
    let is_plain = release.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    (numbers(&release.version).is_some() && is_plain).then_some(release)
}

/// Where the releases are. For trying: `adb shell setprop debug.rfe.releases http://...`, whose files must be signed too.
fn releases() -> String {
    #[cfg(target_os = "android")]
    if let Some(other) = crate::android::property("debug.rfe.releases") {
        return other;
    }
    RELEASES.into()
}

/// The newest one, if it is newer than this rfe
pub fn look() -> Result<Option<Release>, String> {
    look_at(&KEY, &releases(), VERSION)
}

fn look_at(key: &[u8; 65], releases: &str, version: &str) -> Result<Option<Release>, String> {
    let failed = |e: String| t!("Cannot check for updates: {e}", e);
    let response = match agent().get(format!("{releases}/latest/download/update.json")).call() {
        // Nothing was released yet.
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        result => result.map_err(|e| failed(e.to_string()))?,
    };
    let file = receive(response, &Progress::default(), MOST).map_err(failed)?;
    let newest = read(key, &file).ok_or_else(|| failed(t!("signature does not match").into()))?;
    Ok(is_newer(&newest.version, version).then_some(newest))
}

fn folder(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("update")
}

/// Downloads its app. Returns where it is.
pub fn download(dirs: &Dirs, release: &Release, progress: &Progress) -> Result<PathBuf, String> {
    download_from(&releases(), dirs, release, progress)
}

fn download_from(releases: &str, dirs: &Dirs, release: &Release, progress: &Progress) -> Result<PathBuf, String> {
    let Release { version, name, .. } = release;
    let is_it = |data: &[u8]| data.len() as u64 == release.size && Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect::<String>() == release.sha256;
    let (folder, file) = (folder(dirs), folder(dirs).join(name));
    // From before, when it was not installed after all
    if std::fs::read(&file).is_ok_and(|data| is_it(&data)) {
        return Ok(file);
    }
    clean(dirs);
    let response = agent().get(format!("{releases}/download/v{version}/{name}")).call().map_err(|e| format!("{name}: {e}"))?;
    let data = receive(response, progress, release.size + 1)?;
    if !is_it(&data) {
        return Err(t!("{name} was damaged on the way. Try again later.", name));
    }
    std::fs::create_dir_all(&folder).and_then(|()| crate::cores::write_atomic(&file, &data)).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

fn clean(dirs: &Dirs) {
    let _ = std::fs::remove_dir_all(folder(dirs));
}

/// The app of this version was installed; one that is newer may still be.
#[cfg(target_os = "android")]
pub fn clean_old(dirs: &Dirs) {
    let is_newer = |name: &str| name.strip_prefix("rfe-").and_then(|n| n.strip_suffix(".apk")).is_some_and(|v| is_newer(v, VERSION));
    if !std::fs::read_dir(folder(dirs)).into_iter().flatten().flatten().any(|f| f.file_name().to_str().is_some_and(is_newer)) {
        clean(dirs);
    }
}

fn looked_file(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("update-looked")
}

/// Was the last look a day ago? A clock that was set back does not matter.
pub fn is_due(dirs: &Dirs) -> bool {
    let last = std::fs::read_to_string(looked_file(dirs)).ok().and_then(|t| t.trim().parse().ok()).map(|s| UNIX_EPOCH + Duration::from_secs(s));
    last.is_none_or(|last| SystemTime::now().duration_since(last).map_or(true, |since| since >= DAY))
}

pub fn has_looked(dirs: &Dirs) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Err(e) = crate::cores::write_atomic(&looked_file(dirs), now.to_string().as_bytes()) {
        eprintln!("rfe: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::signature::hazmat::PrehashSigner;
    use p256::ecdsa::SigningKey;
    use std::io::{BufRead, BufReader, Write};

    fn key() -> (SigningKey, [u8; 65]) {
        let key = SigningKey::from_slice(&[7; 32]).unwrap();
        let public = key.verifying_key().to_encoded_point(false).as_bytes().try_into().unwrap();
        (key, public)
    }

    fn file(key: &SigningKey, version: &str, name: &str, app: &[u8]) -> Vec<u8> {
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let signed = serde_json::json!({ "version": version, "notes": "New:\n- ü", "files": { "android": { "name": name, "size": app.len(), "sha256": hex(&Sha256::digest(app)) } } }).to_string();
        let signature: Signature = key.sign_prehash(&Sha256::digest(&signed)).unwrap();
        serde_json::json!({ "signed": signed, "signature": hex(signature.to_der().as_bytes()) }).to_string().into_bytes()
    }

    #[test]
    fn versions() {
        assert!(is_newer("0.10.0", "0.9.9") && is_newer("1.0.0", "0.9.9") && is_newer("0.1.1", "0.1.0"));
        for old in ["0.1.0", "0.0.9", "1.0", "1.0.0-beta", "", "+1.0.0", "1.0.0.0"] {
            assert!(!is_newer(old, "0.1.0"), "{old}");
        }
        assert!(numbers(VERSION).is_some());
    }

    #[test]
    fn only_what_is_signed() {
        let (key, public) = key();
        let good = file(&key, "0.2.0", "rfe-0.2.0.apk", b"app");
        assert_eq!(read(&public, &good).map(|r| (r.version, r.notes)), Some(("0.2.0".into(), "New:\n- ü".into())));
        assert_eq!(read(&KEY, &good), None);
        let changed = String::from_utf8(good).unwrap().replace("0.2.0", "0.3.0");
        assert_eq!(read(&public, changed.as_bytes()), None);
        assert_eq!(read(&public, br#"{"signed": "{}", "signature": "0"}"#), None);
        assert_eq!(read(&public, "{\"signed\": \"{}\", \"signature\": \"éé\"}".as_bytes()), None);
        assert_eq!(read(&public, &file(&key, "0.2.0", "../rfe.apk", b"app")), None);
        assert_eq!(read(&public, &file(&key, "0.2.0/..", "rfe.apk", b"app")), None);
    }

    /// Answers with these by their paths, for as long as the test runs.
    fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let lines: Vec<String> = BufReader::new(&stream).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
            let path = lines[0].split(' ').nth(1).unwrap();
            let (status, data) = files.iter().find(|f| f.0 == path).map_or(("404 Not Found", &[][..]), |f| ("200 OK", &f.1));
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len()).and_then(|()| stream.write_all(data));
        });
        address
    }

    #[test]
    fn looks_and_downloads() {
        let (key, public) = key();
        let dir = std::env::temp_dir().join(format!("rfe-releases-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut dirs = Dirs::from_env().unwrap();
        dirs.cache = dir.clone();

        let there = serve(vec![("/latest/download/update.json", file(&key, "0.2.0", "a.apk", b"app")), ("/download/v0.2.0/a.apk", b"app".to_vec())]);
        assert_eq!(look_at(&public, &there, "0.2.0"), Ok(None));
        let release = look_at(&public, &there, "0.1.0").unwrap().unwrap();
        let app = download_from(&there, &dirs, &release, &Progress::default()).unwrap();
        assert_eq!(std::fs::read(&app).unwrap(), b"app");
        // It is not downloaded again.
        assert_eq!(download_from("http://127.0.0.1:1", &dirs, &release, &Progress::default()), Ok(app));
        clean(&dirs);

        let damaged = serve(vec![("/download/v0.2.0/a.apk", b"apq".to_vec())]);
        assert!(download_from(&damaged, &dirs, &release, &Progress::default()).is_err());
        let longer = serve(vec![("/download/v0.2.0/a.apk", b"app and more".to_vec())]);
        assert!(download_from(&longer, &dirs, &release, &Progress::default()).is_err());
        assert!(!folder(&dirs).join("a.apk").exists());
        // Nothing was released yet.
        assert_eq!(look_at(&public, &damaged, "0.1.0"), Ok(None));
        assert!(look_at(&KEY, &there, "0.1.0").is_err());

        assert!(is_due(&dirs));
        has_looked(&dirs);
        assert!(!is_due(&dirs));
        std::fs::write(looked_file(&dirs), "1000").unwrap();
        assert!(is_due(&dirs));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What release.sh made: RFE_RELEASE=target/release-1.2.3
    #[test]
    #[ignore = "needs a release"]
    fn real_release() {
        let folder = PathBuf::from(std::env::var("RFE_RELEASE").unwrap());
        let release = read(&KEY, &std::fs::read(folder.join("update.json")).unwrap()).expect("signed with the key that rfe knows");
        let app = std::fs::read(folder.join(&release.name)).unwrap();
        assert_eq!((app.len() as u64, Sha256::digest(&app).iter().map(|b| format!("{b:02x}")).collect()), (release.size, release.sha256));
    }
}
