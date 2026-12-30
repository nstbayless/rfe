//! Which version of a core each device has. All should have the same, or their games drift apart. libretro builds its cores
//! anew all the time and often leaves their version number as it is, so what counts is when one was built: its signature on
//! the server says so. That is only of the newest, so rfe asks for it while the core is that one, and keeps it beside.
use crate::cores::{write_atomic, Dirs};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub id: String,
    /// What it calls its version
    pub version: String,
    /// When it was built, in seconds since 1970; 0: it is not known, so it is not the newest.
    pub built: u64,
    pub sha256: String,
    /// "linux-x86_64"
    pub platform: String,
}

impl Facts {
    pub fn json(&self) -> Value {
        json!({ "id": self.id, "version": self.version, "built": self.built, "sha256": self.sha256, "platform": self.platform })
    }

    pub fn read(v: &Value) -> Option<Facts> {
        let text = |key: &str| v[key].as_str().map(|t| t.chars().filter(|c| !c.is_control()).take(100).collect::<String>());
        Some(Facts { id: text("id")?, version: text("version")?, built: v["built"].as_u64()?, sha256: text("sha256")?, platform: text("platform")? })
    }

    /// Do both do the same, as far as that can be known?
    pub fn is_same(&self, other: &Facts) -> bool {
        self.id == other.id && if self.platform == other.platform { self.sha256 == other.sha256 } else { self.version == other.version }
    }

    /// For the user: "1.2.0 (2026-12-28)"
    pub fn text(&self) -> String {
        let built = if self.built > 0 { format!(" ({})", crate::saves::date(std::time::UNIX_EPOCH + std::time::Duration::from_secs(self.built)).split(' ').next().unwrap_or_default()) } else { String::new() };
        format!("{}{built}", self.version)
    }
}

/// The build time in a signature, if it is of the core with this checksum. RetroArch's core_signature.h: magic (8), key id
/// (8), build time (8), SHA-256 (32), and more, big-endian. Whether it is genuine does not matter here.
fn built(signature: &[u8], sha256: &[u8]) -> Option<u64> {
    let fits = signature.starts_with(b"RACSIG01") && signature.get(24..56)? == sha256;
    fits.then(|| u64::from_be_bytes(signature[16..24].try_into().expect("they are 8")))
}

type Key = (PathBuf, Option<SystemTime>);
static KNOWN: Mutex<Option<HashMap<Key, Facts>>> = Mutex::new(None);

/// What there is to know about the core on this device. It can take a few seconds. None: it is not here, or does not start.
pub fn facts(dirs: &Dirs, id: &str) -> Option<Facts> {
    let path = dirs.core_path(crate::cores::by_id(id)?);
    let key = (path.clone(), path.metadata().ok()?.modified().ok());
    if let Some(known) = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().get(&key) {
        return Some(known.clone());
    }
    let sum = Sha256::digest(std::fs::read(&path).ok()?);
    #[cfg(test)]
    if path.metadata().is_ok_and(|m| m.len() < 100) {
        return Some(Facts { id: id.into(), sha256: super::parcel::hex(&sum), ..Default::default() });
    }
    let beside = path.with_extension("sig");
    let built = std::fs::read(&beside).ok().and_then(|s| built(&s, &sum)).or_else(|| {
        let signature = crate::cores::signature(id).ok()?;
        let time = built(&signature, &sum)?;
        let _ = write_atomic(&beside, &signature).map_err(|e| eprintln!("rfe: {}: {e}", beside.display()));
        Some(time)
    });
    let version = crate::core::options_of(id).map_err(|e| eprintln!("rfe: {e}")).ok()?.version;
    let facts = Facts { id: id.into(), version, built: built.unwrap_or(0), sha256: super::parcel::hex(&sum), platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH) };
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(key, facts.clone());
    Some(facts)
}

/// Do the devices have different kinds of processors, such as x86-64 and ARM? The same core may then not do quite the same.
pub fn are_mixed(all: &[Facts]) -> bool {
    let kind = |f: &Facts| f.platform.rsplit('-').next().unwrap_or_default().to_string();
    all.windows(2).any(|f| kind(&f[0]) != kind(&f[1]))
}

/// What there is to say if not all have the same
#[derive(Clone, Debug, PartialEq)]
pub struct Advice {
    /// Who has the newest, and which that is. None: nobody knows when theirs was built.
    pub latest: Option<(String, Facts)>,
    /// Those that do not have it
    pub others: Vec<String>,
}

/// None: they all have the same. By their names
pub fn advice(all: &[(String, Facts)]) -> Option<Advice> {
    let newest = all.iter().max_by_key(|a| a.1.built)?;
    let others: Vec<String> = all.iter().filter(|a| !a.1.is_same(&newest.1)).map(|a| a.0.clone()).collect();
    if others.is_empty() {
        return None;
    }
    let known = newest.1.built > 0;
    Some(Advice { latest: known.then(|| newest.clone()), others: if known { others } else { all.iter().map(|a| a.0.clone()).collect() } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_has_the_latest() {
        let of = |name: &str, built: u64, sum: &str, platform: &str, version: &str| (name.to_string(), Facts { id: "c".into(), version: version.into(), built, sha256: sum.into(), platform: platform.into() });
        let (a, b, c) = (of("A", 5, "x", "linux-x86_64", "1"), of("B", 9, "y", "linux-x86_64", "1"), of("C", 7, "z", "android-aarch64", "1"));
        assert_eq!(advice(&[a.clone(), a.clone()]), None);
        // Built for something else, it cannot be the same file.
        assert_eq!(advice(&[a.clone(), c.clone()]), None);
        assert_eq!(advice(&[a.clone(), b.clone(), c.clone()]), Some(Advice { latest: Some(b.clone()), others: vec!["A".into()] }));
        assert!(are_mixed(&[a.1.clone(), b.1.clone(), c.1.clone()]) && !are_mixed(&[a.1.clone(), b.1.clone()]) && !are_mixed(&[]));
        let (d, e) = (of("D", 0, "p", "linux-x86_64", "1"), of("E", 0, "q", "linux-x86_64", "1"));
        assert_eq!(advice(&[d.clone(), e]), Some(Advice { latest: None, others: vec!["D".into(), "E".into()] }));
        assert_eq!(advice(&[d, a]).unwrap().others, ["D"]);
        assert_eq!(Facts::read(&b.1.json()), Some(b.1));
    }

    #[test]
    fn build_times() {
        let mut s = b"RACSIG01".to_vec();
        s.extend([1; 8]);
        s.extend(1_798_440_972u64.to_be_bytes());
        s.extend([7; 32]);
        s.extend([1, b'c']);
        assert_eq!((built(&s, &[7; 32]), built(&s, &[8; 32]), built(&s[..30], &[7; 32])), (Some(1_798_440_972), None, None));
    }
}
