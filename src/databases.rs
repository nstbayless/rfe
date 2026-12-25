//! gamechecker's databases, which zanzodo keeps in its cache folder ($XDG_CACHE_HOME/zanzodo/
//! databases): libretro's game index, RetroAchievements' hashes, and its hubs (series, genres,
//! developers ...). Downloaded copies are used where there are any. Otherwise, or if a download
//! failed, a small stand-in built into zanzodo (assets/databases, made with gamechecker
//! --write-bundle) is unpacked into databases/bundled and used instead: it knows the consoles'
//! games by CRC32, but not arcade sets.
use crate::cores::Dirs;
use crate::secrets::{Secrets, RETROACHIEVEMENTS};
use gamechecker::Checker;
use std::path::{Path, PathBuf};

static BUNDLE: &[u8] = include_bytes!("../assets/databases/gamechecker-bundle.xz");

const FILES: [&str; 3] = ["libretro.sqlite", "retroachievements.sqlite", "retroachievements-hubs.sqlite"];

fn downloaded(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("databases")
}

fn bundled(dirs: &Dirs) -> PathBuf {
    downloaded(dirs).join("bundled")
}

/// Unpacks the built-in databases unless the copy there came from this same bundle.
fn unpack_bundle(dir: &Path) -> Result<(), String> {
    let stamp = dir.join("bundle.crc32");
    let crc = format!("{:08x}", crc32fast::hash(BUNDLE));
    if std::fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == crc) && FILES.iter().all(|f| dir.join(f).exists()) {
        return Ok(());
    }
    let [db, ra, hubs] = FILES.map(|f| dir.join(f));
    gamechecker::bundle::unpack(BUNDLE, &db, &ra, &hubs).map_err(|e| t!("cannot extract the built-in databases: {e}", e))?;
    std::fs::write(&stamp, crc).map_err(|e| format!("{}: {e}", stamp.display()))
}

/// The databases, each the downloaded copy if there is one and the built-in one otherwise.
pub fn open(dirs: &Dirs) -> Option<Checker> {
    let (got, fallback) = (downloaded(dirs), bundled(dirs));
    if !FILES.iter().all(|f| got.join(f).exists()) {
        if let Err(e) = unpack_bundle(&fallback) {
            eprintln!("zanzodo: {e}");
        }
    }
    let [db, ra, hubs] = FILES.map(|f| if got.join(f).exists() { got.join(f) } else { fallback.join(f) });
    Checker::open_with_hubs(&db, &ra, &hubs).ok()
}

/// Downloads the newest databases: libretro's (some minutes), RetroAchievements' hashes, and, if
/// the user has given a RetroAchievements key, its hubs (about an hour). What was there stays
/// until each download is complete, and the built-in copies stay behind it all.
pub fn update(dirs: &Dirs, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let key = Secrets { path: dirs.secrets.clone() }.get(RETROACHIEVEMENTS);
    gamechecker::set_retroachievements_key(Some(&key));
    let dir = downloaded(dirs);
    let [db, ra, _] = FILES.map(|f| dir.join(f));
    let result = gamechecker::downloads::update(None, &db, &ra, log).map_err(|e| e.to_string());
    gamechecker::set_retroachievements_key(None);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_databases() {
        let dir = std::env::temp_dir().join(format!("zanzodo-databases-{}", std::process::id()));
        unpack_bundle(&dir).unwrap();
        let stamp = std::fs::metadata(dir.join("bundle.crc32")).unwrap().modified().unwrap();
        // the same bundle again: left as it is
        unpack_bundle(&dir).unwrap();
        assert_eq!(std::fs::metadata(dir.join("bundle.crc32")).unwrap().modified().unwrap(), stamp);
        let [db, ra, hubs] = FILES.map(|f| dir.join(f));
        let checker = Checker::open_with_hubs(&db, &ra, &hubs).unwrap();
        // known by its file name alone, with its series from the hubs
        let rom = dir.join("Super Mario Bros. 3 (USA).nes");
        let mut data = b"NES\x1a\x10\x10\x40\0\0\0\0\0\0\0\0\0".to_vec();
        data.resize(16 + 0x60000, 0xA5);
        std::fs::write(&rom, data).unwrap();
        let game = checker.identify(&rom).unwrap();
        assert_eq!((game.name.as_deref(), game.system.id.as_deref()), (Some("Super Mario Bros. 3 (USA)"), Some("nes")));
        assert!(game.series.iter().any(|s| s == "Mario"), "{:?}", game.series);
        drop(checker);
        std::fs::remove_file(&rom).unwrap();
        for f in FILES.iter().chain(&["bundle.crc32"]) {
            std::fs::remove_file(dir.join(f)).unwrap();
        }
        std::fs::remove_dir(&dir).unwrap();
    }
}
