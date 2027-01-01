//! Newer versions of rfe itself: release.sh puts them on GitHub. version.json, in the branch `stable` there, says what the
//! newest is and where its files are. It is signed with a key that is not on GitHub, and has the SHA-256 of the program for
//! each platform: so who gets into the account there cannot give anybody another rfe.
//!
//! On a PC one that is found is downloaded, and takes the place of the program when that is started next
//! (`apply`). On Android the system installs it: src/qt/releases.rs.
use crate::cores::{agent, receive, Dirs, Progress};
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What says which is the newest. That file can name other places for the next time.
const NEWEST: &str = "https://raw.githubusercontent.com/nstbayless/rfe/stable/version.json";
/// The one of its `streams` that is followed
const STREAM: &str = "stable";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// What this rfe is called in the file
const PLATFORM: &str = if cfg!(all(target_os = "android", target_arch = "aarch64")) {
    "apk-arm64"
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "linux-x86"
} else {
    ""
};
/// Starts that follow each other this closely do not all look: GitHub itself gives out the same file for as long.
const SOON: Duration = Duration::from_secs(5 * 60);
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
    /// Where its program for this platform is, and the file's name
    url: String,
    name: String,
    size: u64,
    sha256: String,
    /// All that the file said
    file: Vec<u8>,
}

impl Release {
    fn is(&self, data: &[u8]) -> bool {
        data.len() as u64 == self.size && Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect::<String>() == self.sha256
    }
}

/// 1.2.3, and nothing else
fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = version.split('.').map(|p| p.parse().ok().filter(|_| p.bytes().all(|b| b.is_ascii_digit()))).collect::<Option<_>>()?;
    parts.try_into().ok()
}

fn is_newer(version: &str, than: &str) -> bool {
    matches!((numbers(version), numbers(than)), (Some(a), Some(b)) if a > b)
}

/// What the file says: {"version", "timestamp", "notes", "streams": {"stable": [addresses of this file], "alpha": ...},
/// "release": {"linux-x86": address, "apk-arm64": ...}, "files": {"linux-x86": {"size", "sha256"}, ...},
/// "signature": "hex, of ECDSA P-256 over the SHA-256 of all the rest, as JSON without spaces and with sorted keys"}
fn verified(key: &[u8; 65], file: &[u8]) -> Option<Value> {
    let mut says: Value = serde_json::from_slice(file).ok()?;
    let signature = says.as_object_mut()?.remove("signature")?;
    let signature = signature.as_str()?;
    let bytes: Vec<u8> = (0..signature.len()).step_by(2).map(|i| u8::from_str_radix(signature.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
    VerifyingKey::from_sec1_bytes(key).ok()?.verify_prehash(&Sha256::digest(sorted(&says)), &Signature::from_der(&bytes).ok()?).ok()?;
    Some(says)
}

/// The same whatever order the file has them in
fn sorted(value: &Value) -> String {
    match value {
        Value::Object(all) => {
            let all: std::collections::BTreeMap<_, _> = all.iter().collect();
            let parts: Vec<String> = all.into_iter().map(|(k, v)| format!("{}:{}", Value::from(k.as_str()), sorted(v))).collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(all) => format!("[{}]", all.iter().map(sorted).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// `platform`: the one that is meant. If there is nothing for it, the name is empty.
fn read(key: &[u8; 65], file: &[u8], platform: &str) -> Option<Release> {
    let says = verified(key, file)?;
    let text = |v: &Value| v.as_str().map(String::from);
    let (version, notes) = (text(&says["version"])?, text(&says["notes"])?);
    let mut release = Release { version, notes, url: String::new(), name: String::new(), size: 0, sha256: String::new(), file: file.to_vec() };
    if let Some(url) = says["release"][platform].as_str().filter(|u| !u.is_empty()) {
        let of = &says["files"][platform];
        (release.url, release.size, release.sha256) = (url.into(), of["size"].as_u64()?, text(&of["sha256"])?);
        release.name = url.rsplit('/').next()?.into();
        // It becomes a file here.
        if !release.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) || release.name.trim_matches('.').is_empty() || release.name == SAYS {
            return None;
        }
    }
    numbers(&release.version).is_some().then_some(release)
}

/// For trying: the address of another version.json, in $RFE_RELEASES or by `adb shell setprop debug.rfe.releases http://...`.
/// It must be signed too.
fn other() -> Option<String> {
    #[cfg(target_os = "android")]
    return crate::android::property("debug.rfe.releases");
    #[cfg(not(target_os = "android"))]
    std::env::var("RFE_RELEASES").ok()
}

/// The last version.json that was seen: it says where to look next.
fn seen_file(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("version.json")
}

/// Where to look, in this order. `NEWEST` is always among them: the other places might be gone.
fn places(key: &[u8; 65], dirs: &Dirs) -> Vec<String> {
    let seen = std::fs::read(seen_file(dirs)).ok().and_then(|f| verified(key, &f));
    let mut all: Vec<String> = seen.iter().filter_map(|s| s["streams"][STREAM].as_array()).flatten().filter_map(|u| u.as_str().map(String::from)).collect();
    if !all.iter().any(|u| u == NEWEST) {
        all.push(NEWEST.into());
    }
    all
}

/// The newest one, if it is newer than this rfe
pub fn look(dirs: &Dirs) -> Result<Option<Release>, String> {
    look_at(&KEY, &other().map_or_else(|| places(&KEY, dirs), |o| vec![o]), dirs, VERSION)
}

fn look_at(key: &[u8; 65], places: &[String], dirs: &Dirs, version: &str) -> Result<Option<Release>, String> {
    let mut failed = None;
    for place in places {
        let file = match agent().get(place).call() {
            // Nothing was released yet, or it is elsewhere now.
            Err(ureq::Error::StatusCode(404)) => continue,
            result => result.map_err(|e| e.to_string()).and_then(|response| receive(response, &Progress::default(), MOST)),
        };
        match file.and_then(|f| read(key, &f, PLATFORM).ok_or_else(|| t!("signature does not match").into())) {
            Ok(newest) => {
                if let Err(e) = std::fs::create_dir_all(&dirs.cache).and_then(|()| crate::cores::write_atomic(&seen_file(dirs), &newest.file)) {
                    eprintln!("rfe: {e}");
                }
                return Ok((is_newer(&newest.version, version) && !newest.name.is_empty()).then_some(newest));
            }
            Err(e) => failed = Some(e),
        }
    }
    failed.map_or(Ok(None), |e| Err(t!("Cannot check for updates: {e}", e)))
}

fn folder(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("update")
}

/// Downloads its app. Returns where it is.
pub fn download(dirs: &Dirs, release: &Release, progress: &Progress) -> Result<PathBuf, String> {
    let Release { url, name, .. } = release;
    let (folder, file) = (folder(dirs), folder(dirs).join(name));
    // From before, when it was not installed after all
    if std::fs::read(&file).is_ok_and(|data| release.is(&data)) {
        return Ok(file);
    }
    clean(dirs);
    let response = agent().get(url).call().map_err(|e| format!("{name}: {e}"))?;
    let data = receive(response, progress, release.size + 1)?;
    if !release.is(&data) {
        return Err(t!("{name} was damaged on the way. Try again later.", name));
    }
    std::fs::create_dir_all(&folder).and_then(|()| crate::cores::write_atomic(&file, &data)).and_then(|()| crate::cores::write_atomic(&folder.join(SAYS), &release.file)).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

fn clean(dirs: &Dirs) {
    let _ = std::fs::remove_dir_all(folder(dirs));
}

/// The file that says what was downloaded, beside it
const SAYS: &str = "version.json";

/// What was downloaded and is newer than this rfe. All of it is checked again. Anything else goes.
pub fn pending(dirs: &Dirs) -> Option<(Release, PathBuf)> {
    pending_for(&KEY, dirs, VERSION)
}

/// The version that is installed on the next start. Quick, for the settings: its data are not looked at.
pub fn waiting(dirs: &Dirs) -> Option<String> {
    waiting_for(&KEY, dirs, VERSION)
}

fn waiting_for(key: &[u8; 65], dirs: &Dirs, version: &str) -> Option<String> {
    let release = read(key, &std::fs::read(folder(dirs).join(SAYS)).ok()?, PLATFORM)?;
    (is_newer(&release.version, version) && !release.name.is_empty() && folder(dirs).join(&release.name).is_file()).then_some(release.version)
}

/// The user does not want it. The next look finds it again.
pub fn discard(dirs: &Dirs) {
    clean(dirs);
}

fn pending_for(key: &[u8; 65], dirs: &Dirs, version: &str) -> Option<(Release, PathBuf)> {
    if !folder(dirs).is_dir() {
        return None;
    }
    let found = std::fs::read(folder(dirs).join(SAYS)).ok().and_then(|f| read(key, &f, PLATFORM)).filter(|r| is_newer(&r.version, version) && !r.name.is_empty());
    let found = found.map(|r| (folder(dirs).join(&r.name), r)).filter(|(file, r)| std::fs::read(file).is_ok_and(|data| r.is(&data)));
    if found.is_none() {
        clean(dirs);
    }
    found.map(|(file, r)| (r, file))
}

fn looked_file(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("update-looked")
}

/// Is it a while since the last look? A clock that was set back does not matter.
pub fn is_due(dirs: &Dirs) -> bool {
    let last = std::fs::read_to_string(looked_file(dirs)).ok().and_then(|t| t.trim().parse().ok()).map(|s| UNIX_EPOCH + Duration::from_secs(s));
    last.is_none_or(|last| SystemTime::now().duration_since(last).map_or(true, |since| since >= SOON))
}

pub fn has_looked(dirs: &Dirs) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // Its folder is not there on the first start.
    if let Err(e) = std::fs::create_dir_all(&dirs.cache).and_then(|()| crate::cores::write_atomic(&looked_file(dirs), now.to_string().as_bytes())) {
        eprintln!("rfe: {e}");
    }
}

/// On a PC, where rfe replaces itself
#[cfg(not(target_os = "android"))]
mod pc {
    use super::*;
    use crate::settings::Settings;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::Command;
    use std::sync::Mutex;

    /// Set for all that comes of one start of rfe, so that only the first process sees to updates
    pub const STARTED: &str = "RFE_STARTED";
    /// The version that was downloaded, for the user to hear of
    static NEWS: Mutex<Option<String>> = Mutex::new(None);

    pub fn news() -> Option<String> {
        NEWS.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Err: why this program cannot be replaced
    pub fn may_replace() -> Result<PathBuf, String> {
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        may_replace_at(&program).map(|()| program)
    }

    pub(super) fn may_replace_at(program: &Path) -> Result<(), String> {
        if PLATFORM.is_empty() {
            return Err(t!("There are no updates for this kind of computer.").into());
        }
        // Cargo's folder: whoever builds rfe has a newer one than there is to download.
        if program.ancestors().any(|a| a.file_name().is_some_and(|n| n == "target") && a.join("CACHEDIR.TAG").exists()) {
            return Err(t!("Not available: this rfe was built from source.").into());
        }
        let folder = program.parent().unwrap_or(Path::new("/"));
        let name = std::ffi::CString::new(folder.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        if unsafe { libc::access(name.as_ptr(), libc::W_OK) } != 0 {
            return Err(t!("Not available: rfe may not write to {folder}.", folder = folder.display()));
        }
        Ok(())
    }

    /// One that could not be started here is not tried again.
    fn bad_file(dirs: &Dirs) -> PathBuf {
        dirs.cache.join("update-failed")
    }

    fn is_bad(dirs: &Dirs, release: &Release) -> bool {
        std::fs::read_to_string(bad_file(dirs)).is_ok_and(|v| v.trim() == release.version)
    }

    /// Looks for a newer version, and downloads it for the next start. Returns it, or None if this is the newest.
    pub fn fetch(dirs: &Dirs, progress: &Progress) -> Result<Option<String>, String> {
        may_replace()?;
        let found = look(dirs)?;
        has_looked(dirs);
        let Some(release) = found else { return Ok(None) };
        if is_bad(dirs, &release) {
            return Err(t!("Version {version} does not run on this computer.", version = release.version));
        }
        download(dirs, &release, progress)?;
        Ok(Some(release.version))
    }

    /// `fetch` for the user, who is told this.
    pub fn fetch_and_say(dirs: &Dirs, progress: &Progress) -> Result<String, String> {
        Ok(match fetch(dirs, progress)? {
            Some(version) => t!("Version {version} was downloaded. It is installed the next time rfe starts.", version),
            None => t!("Version {version} is the newest.", version = VERSION),
        })
    }

    /// Looks in the background, if the user wants that. Once per start of rfe.
    pub fn begin(dirs: &Dirs) {
        if std::env::var_os(STARTED).is_some() || !Settings::new(dirs.settings.clone()).checks_updates() || may_replace().is_err() || !is_due(dirs) {
            return;
        }
        let dirs = dirs.clone();
        std::thread::spawn(move || match fetch(&dirs, &Progress::default()) {
            Ok(found) => *NEWS.lock().unwrap_or_else(|e| e.into_inner()) = found,
            Err(e) => eprintln!("rfe: {e}"),
        });
    }

    /// Does another process have this program? It could not start games any more. /proc/self is this one.
    pub(super) fn is_in_use(program: &Path) -> bool {
        let own = std::process::id().to_string();
        std::fs::read_dir("/proc").into_iter().flatten().flatten().filter(|p| p.file_name() != own.as_str() && p.file_name().as_bytes().iter().all(u8::is_ascii_digit)).any(|p| std::fs::read_link(p.path().join("exe")).is_ok_and(|e| e == program))
    }

    /// Puts the version that was downloaded in this one's place, if there is one, and becomes it. `args`: as this was started
    pub fn apply(args: &[OsString]) {
        if std::env::var_os(STARTED).is_some() {
            return;
        }
        let Ok(dirs) = Dirs::from_env() else { return };
        let Some((release, file)) = pending(&dirs) else { return };
        let Some(program) = may_replace().ok().filter(|p| !is_in_use(p)) else { return };
        let version = &release.version;
        if let Err(e) = replace(&program, &file, version) {
            eprintln!("rfe: cannot update to {version}: {e}");
            let _ = crate::cores::write_atomic(&bad_file(&dirs), version.as_bytes());
            clean(&dirs);
            return;
        }
        clean(&dirs);
        eprintln!("rfe: updated from {VERSION} to {version}");
        let e = Command::new(&program).args(args.iter().skip(1)).exec();
        eprintln!("rfe: cannot restart: {e}");
    }

    /// The new one has to run here first: it might need libraries that are not there.
    pub(super) fn replace(program: &Path, file: &Path, version: &str) -> Result<(), String> {
        let new = program.with_file_name(format!(".{}-new", program.file_name().unwrap_or_default().to_string_lossy()));
        let done = (|| {
            std::fs::copy(file, &new).map_err(|e| e.to_string())?;
            let mode = std::fs::metadata(program).map_or(0o755, |m| m.permissions().mode()) | 0o500;
            std::fs::set_permissions(&new, std::fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
            std::fs::File::open(&new).and_then(|f| f.sync_all()).map_err(|e| e.to_string())?;
            let says = Command::new(&new).arg("--version").output().map_err(|e| e.to_string())?;
            if !says.status.success() || String::from_utf8_lossy(&says.stdout).trim() != format!("rfe {version}") {
                return Err(format!("it does not run: {}", String::from_utf8_lossy(&says.stderr).lines().next().unwrap_or_default()));
            }
            std::fs::rename(&new, program).map_err(|e| e.to_string())
        })();
        if done.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        done
    }
}
#[cfg(not(target_os = "android"))]
pub use pc::*;

/// The system does it there.
#[cfg(target_os = "android")]
pub fn may_replace() -> Result<PathBuf, String> {
    Err(String::new())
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

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn file(key: &SigningKey, version: &str, url: &str, app: &[u8]) -> Vec<u8> {
        let mut says = serde_json::json!({
            "version": version, "timestamp": "2027-01-01 00:00:00", "notes": "New:\n- ü", "streams": { STREAM: ["http://127.0.0.1:1/moved"] },
            "release": { PLATFORM: url }, "files": { PLATFORM: { "size": app.len(), "sha256": hex(&Sha256::digest(app)) } },
        });
        let signature: Signature = key.sign_prehash(&Sha256::digest(sorted(&says))).unwrap();
        says["signature"] = hex(signature.to_der().as_bytes()).into();
        serde_json::to_vec_pretty(&says).unwrap()
    }

    #[test]
    fn versions() {
        assert!(is_newer("0.10.0", "0.9.9") && is_newer("1.0.0", "0.9.9") && is_newer("0.1.1", "0.1.0"));
        for old in ["0.1.0", "0.0.9", "1.0", "1.0.0-beta", "", "+1.0.0", "1.0.0.0"] {
            assert!(!is_newer(old, "0.1.0"), "{old}");
        }
        assert!(numbers(VERSION).is_some());
    }

    /// As release.sh signs it
    #[test]
    fn order_does_not_matter() {
        let value = serde_json::from_str(r#"{ "b": [1, {"z": "ü\n\"", "a": {}}], "a": "x/y" }"#).unwrap();
        assert_eq!(sorted(&value), r#"{"a":"x/y","b":[1,{"a":{},"z":"ü\n\""}]}"#);
    }

    #[test]
    fn only_what_is_signed() {
        let (key, public) = key();
        let good = file(&key, "0.2.0", "https://x/rfe-0.2.0.apk", b"app");
        assert_eq!(read(&public, &good, PLATFORM).map(|r| (r.version, r.notes)), Some(("0.2.0".into(), "New:\n- ü".into())));
        assert_eq!(read(&KEY, &good, PLATFORM), None);
        let changed = String::from_utf8(good).unwrap().replace("0.2.0", "0.3.0");
        assert_eq!(read(&public, changed.as_bytes(), PLATFORM), None);
        assert_eq!(read(&public, br#"{"version": "0.2.0", "signature": "0"}"#, PLATFORM), None);
        assert_eq!(read(&public, "{\"signature\": \"éé\"}".as_bytes(), PLATFORM), None);
        assert_eq!(read(&public, &file(&key, "0.2.0", "https://x/..", b"app"), PLATFORM), None);
        assert_eq!(read(&public, &file(&key, "0.2.0", "https://x/rfe.apk?a", b"app"), PLATFORM), None);
        assert_eq!(read(&public, &file(&key, "0.2.0/..", "https://x/rfe.apk", b"app"), PLATFORM), None);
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

        assert_eq!(places(&public, &dirs), [NEWEST]);
        let files = serve(vec![("/a.apk", b"app".to_vec())]);
        let there = serve(vec![("/version.json", file(&key, "0.2.0", &format!("{files}/a.apk"), b"app"))]);
        let at = |place: &str| vec!["http://127.0.0.1:1/gone".to_string(), format!("{place}/version.json")];
        assert_eq!(look_at(&public, &at(&there), &dirs, "0.2.0"), Ok(None));
        // Where it says that it is from now on
        assert_eq!(places(&public, &dirs), ["http://127.0.0.1:1/moved", NEWEST]);
        assert_eq!(places(&KEY, &dirs), [NEWEST]);
        let release = look_at(&public, &at(&there), &dirs, "0.1.0").unwrap().unwrap();
        let app = download(&dirs, &release, &Progress::default()).unwrap();
        assert_eq!(std::fs::read(&app).unwrap(), b"app");
        assert_eq!(waiting_for(&public, &dirs, "0.1.0").as_deref(), Some("0.2.0"));
        assert!(waiting_for(&public, &dirs, "0.2.0").is_none());
        discard(&dirs);
        assert!(waiting_for(&public, &dirs, "0.1.0").is_none() && pending_for(&public, &dirs, "0.1.0").is_none() && !app.exists());
        download(&dirs, &release, &Progress::default()).unwrap();
        // It waits for the next start, unless that is as new, or something about it is wrong.
        assert_eq!(pending_for(&public, &dirs, "0.1.0").map(|p| p.1), Some(app.clone()));
        std::fs::write(&app, b"apq").unwrap();
        assert!(pending_for(&public, &dirs, "0.1.0").is_none() && !app.exists());
        download(&dirs, &release, &Progress::default()).unwrap();
        assert!(pending_for(&public, &dirs, "0.2.0").is_none() && !app.exists());
        download(&dirs, &release, &Progress::default()).unwrap();
        // It is not downloaded again.
        assert_eq!(download(&dirs, &Release { url: "http://127.0.0.1:1/a.apk".into(), ..release.clone() }, &Progress::default()), Ok(app));
        clean(&dirs);

        let bad = serve(vec![("/damaged/a.apk", b"apq".to_vec()), ("/longer/a.apk", b"app and more".to_vec())]);
        for which in ["damaged", "longer"] {
            assert!(download(&dirs, &Release { url: format!("{bad}/{which}/a.apk"), ..release.clone() }, &Progress::default()).is_err(), "{which}");
        }
        assert!(!folder(&dirs).join("a.apk").exists());
        // Nothing was released yet.
        assert_eq!(look_at(&public, &at(&bad)[1..], &dirs, "0.1.0"), Ok(None));
        assert!(look_at(&public, &at(&bad)[..1], &dirs, "0.1.0").is_err());
        assert!(look_at(&KEY, &at(&there), &dirs, "0.1.0").is_err());

        assert!(is_due(&dirs));
        has_looked(&dirs);
        assert!(!is_due(&dirs));
        std::fs::write(looked_file(&dirs), "1000").unwrap();
        assert!(is_due(&dirs));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_program_is_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rfe-replace-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("target")).unwrap();
        let (program, new) = (dir.join("rfe"), dir.join("new"));
        std::fs::write(&program, "old").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        // One that does not run, and one that is another version
        for bad in ["#!/bin/sh\nexit 1\n", "#!/bin/sh\necho rfe 0.3.0\n"] {
            std::fs::write(&new, bad).unwrap();
            assert!(replace(&program, &new, "0.2.0").is_err());
            assert!(std::fs::read(&program).unwrap() == b"old" && std::fs::read_dir(&dir).unwrap().count() == 3);
        }
        std::fs::write(&new, "#!/bin/sh\necho rfe 0.2.0\n").unwrap();
        assert_eq!(replace(&program, &new, "0.2.0"), Ok(()));
        assert!(std::fs::read(&program).unwrap() == std::fs::read(&new).unwrap() && std::fs::metadata(&program).unwrap().permissions().mode() & 0o777 == 0o755);

        assert_eq!(may_replace_at(&program), Ok(()));
        // It is not this program itself that is in the way, but any other is.
        let (own, sleep) = (std::env::current_exe().unwrap(), dir.join("sleep"));
        std::fs::copy(std::fs::canonicalize("/bin/sleep").unwrap(), &sleep).unwrap();
        assert!(!is_in_use(&own) && !is_in_use(&sleep));
        let mut other = std::process::Command::new(&sleep).arg("60").spawn().unwrap();
        assert!(is_in_use(&sleep));
        other.kill().unwrap();
        other.wait().unwrap();
        std::fs::write(dir.join("target/CACHEDIR.TAG"), "").unwrap();
        assert!(may_replace_at(&dir.join("target/debug/rfe")).is_err() && may_replace_at(std::path::Path::new("/proc/rfe")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What release.sh made: RFE_RELEASE=target/release-1.2.3
    #[test]
    #[ignore = "needs a release"]
    fn real_release() {
        let folder = PathBuf::from(std::env::var("RFE_RELEASE").unwrap());
        for platform in ["apk-arm64", "linux-x86"] {
            let release = read(&KEY, &std::fs::read(folder.join("version.json")).unwrap(), platform).expect("signed with the key that rfe knows");
            assert!(release.is(&std::fs::read(folder.join(&release.name)).unwrap()), "{platform}");
        }
    }
}
