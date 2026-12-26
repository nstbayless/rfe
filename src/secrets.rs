//! Keys to the user's accounts elsewhere, in secrets.json, which only the user may read.
use crate::cores::write_atomic_as;
use serde_json::{Map, Value};
use std::path::PathBuf;

/// For RetroAchievements' web API.
pub const RETROACHIEVEMENTS: &str = "retroachievements_api_key";
/// For Romhack Plaza's.
pub const ROMHACK_PLAZA: &str = "romhackplaza_api_key";

/// For ScreenScraper's: the id and the password, with a colon between them
pub const SCREENSCRAPER: &str = "screenscraper_api_key";

pub struct Secrets {
    pub path: PathBuf,
}

impl Secrets {
    fn load(&self) -> Result<Map<String, Value>, String> {
        let text = match std::fs::read(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
            text => text.map_err(|e| format!("{}: {e}", self.path.display()))?,
        };
        // The parser's own message could quote a secret.
        serde_json::from_slice(&text).map_err(|e| t!("{file}: invalid data (line {line})", file = self.path.display(), line = e.line()))
    }

    /// Empty if there is none.
    pub fn get(&self, name: &str) -> String {
        self.load().ok().and_then(|all| all.get(name)?.as_str().map(String::from)).unwrap_or_default()
    }

    /// An empty value removes it. The others are left as they are.
    pub fn set(&self, name: &str, value: &str) -> Result<(), String> {
        let mut all = self.load()?;
        match value.trim() {
            "" => drop(all.remove(name)),
            value => drop(all.insert(name.into(), value.into())),
        }
        let text = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        write_atomic_as(&self.path, &text, 0o600).map_err(|e| format!("{}: {e}", self.path.display()))?;
        crate::settings::changed();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn keeping_secrets() {
        let secrets = Secrets { path: std::env::temp_dir().join(format!("rfe-secrets-{}.json", std::process::id())) };
        assert_eq!(secrets.get("a"), "");
        secrets.set("a", " one\n").unwrap();
        secrets.set("b", "two").unwrap();
        assert_eq!((secrets.get("a"), secrets.get("b")), ("one".into(), "two".into()));
        assert_eq!(std::fs::metadata(&secrets.path).unwrap().permissions().mode() & 0o777, 0o600);
        secrets.set("a", "").unwrap();
        assert_eq!((secrets.get("a"), secrets.get("b")), ("".into(), "two".into()));
        // Never overwrite what cannot be understood.
        std::fs::write(&secrets.path, "{ \"b\": hush").unwrap();
        assert!(!secrets.set("a", "one").unwrap_err().contains("hush"));
        assert_eq!(std::fs::read_to_string(&secrets.path).unwrap(), "{ \"b\": hush");
        std::fs::remove_file(&secrets.path).unwrap();
    }
}
