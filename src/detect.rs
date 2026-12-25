//! Which system is this file for? The rules are gamechecker's; its game databases (downloaded,
//! or else built in: src/databases.rs) are only consulted when the rules leave the question open.
use gamechecker::{readers, systems};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub struct Detected {
    pub id: String,
    pub name: String,
}

pub fn detect(path: &Path) -> Result<Detected, String> {
    std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if path.is_dir() {
        return Err(t!("{path} is a folder", path = path.display()));
    }
    let id = system_of(path).ok_or_else(|| {
        t!("Unknown system: \"{file}\"", file = path.file_name().unwrap_or_default().to_string_lossy())
    })?;
    Ok(Detected { name: systems::name_of(&id), id })
}

/// A system that is known already
pub fn named(id: &str) -> Detected {
    Detected { id: id.into(), name: systems::name_of(id) }
}

fn system_of(path: &Path) -> Option<String> {
    let name = path.to_string_lossy();
    match readers::ext_of(&name).as_str() {
        "m3u" => return system_of(&first_in_playlist(path)?),
        "zip" | "7z" => return in_archive(path),
        _ => {}
    }
    let (by_name, strength) = systems::by_file(&name, &mut |n| readers::Source::read_at(&readers::FileSrc(path.into()), 0, n));
    if strength == systems::STRONG {
        return by_name;
    }
    let by_disc = readers::DISC_EXTS.contains(&readers::ext_of(&name).as_str())
        .then(|| readers::open_disc(path)).flatten().and_then(|d| systems::by_disc(&d).0);
    by_disc.or(by_name).or_else(|| by_database(path))
}

fn in_archive(path: &Path) -> Option<String> {
    let entries: Vec<_> = readers::archive_entries(path)?.into_iter().filter(|e| e.size > 0).collect();
    readers::prefetch(&entries[..entries.len().min(200)], 0x10200);
    let mut best = (None, 0);
    for e in entries.iter().take(200) {
        let found = systems::by_file(&e.name, &mut |n| e.read(n));
        if found.1 > best.1 {
            best = found;
        }
    }
    if best.1 == systems::STRONG {
        return best.0;
    }
    if let Some(disc) = readers::open_archive_disc(&entries) {
        return systems::by_disc(&disc).0.or(best.0);
    }
    // An archive that is nothing else is an arcade romset, unless the database knows better.
    best.0.or_else(|| by_database(path)).or_else(|| (!entries.is_empty()).then(|| "arcade".into()))
}

fn by_database(path: &Path) -> Option<String> {
    crate::databases::open(&crate::cores::Dirs::from_env().ok()?)?.identify(path).ok()?.system.id
}

fn first_in_playlist(path: &Path) -> Option<PathBuf> {
    let text = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&text);
    let line = text.trim_start_matches('\u{feff}').lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let file = readers::resolve_ci(path.parent().unwrap_or(Path::new("")), line);
    // a playlist of playlists could go round in circles
    (readers::ext_of(line) != "m3u").then_some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detected(name: &str, data: &[u8]) -> Result<String, String> {
        let dir = std::env::temp_dir().join(format!("rfe-detect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap();
        let result = detect(&path).map(|d| d.id);
        std::fs::remove_file(&path).unwrap();
        result
    }

    #[test]
    fn contents_beat_the_extension() {
        let mut rom = vec![0u8; 0x8000];
        rom[0x100..0x104].copy_from_slice(b"SEGA");
        assert_eq!(detected("a.bin", &rom).as_deref(), Ok("megadrive"));
        assert_eq!(detected("b.nes", b"NES\x1a\x01\x01\0\0\0\0\0\0\0\0\0\0").as_deref(), Ok("nes"));
        assert_eq!(detected("c.ws", &rom).as_deref(), Ok("ws")); // the extension is all there is
    }

    #[test]
    fn a_missing_file_is_an_error() {
        assert!(detect(Path::new("/nonexistent/x.nes")).is_err());
    }
}
