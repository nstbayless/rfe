//! Turning the file the user named into one the core can open.
use crate::core::Core;
use gamechecker::readers;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The file to load; files unpacked for it are deleted when this is dropped.
pub struct Content {
    pub path: PathBuf,
    unpacked: Option<PathBuf>,
}

impl Drop for Content {
    fn drop(&mut self) {
        if let Some(dir) = &self.unpacked {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Sheets that list a disc's tracks come before the tracks themselves.
fn rank(ext: &str) -> usize {
    ["m3u", "cue", "gdi", "ccd"].iter().position(|&e| e == ext).unwrap_or(9)
}

impl Content {
    /// A file as it is
    pub fn of(file: &Path) -> Content {
        Content { path: file.into(), unpacked: None }
    }

    /// Where more can be put that is only for this game
    pub fn place(&mut self, cache: &Path) -> Result<&Path, String> {
        let dir = cache.join(format!("unpacked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(self.unpacked.insert(dir))
    }
}

/// `whole`: the game itself is needed, even if the core reads archives.
pub fn prepare(rom: &Path, core: &Core, cache: &Path, whole: bool) -> Result<Content, String> {
    // Cores for other systems may use paths relative to their own idea of the current folder.
    let rom = std::path::absolute(rom).map_err(|e| e.to_string())?;
    let ext = readers::ext_of(&rom.to_string_lossy());
    let is_archive = ext == "zip" || ext == "7z";
    if !is_archive || !whole && (core.block_extract || core.extensions.contains(&ext)) {
        return Ok(Content::of(&rom));
    }
    let entries = readers::archive_entries(&rom).ok_or(t!("cannot read the archive"))?;
    let mut playable: Vec<_> = entries.iter().map(|e| (readers::ext_of(&e.name), e))
        .filter(|(ext, e)| e.size > 0 && core.extensions.contains(ext) && !matches!(ext.as_str(), "zip" | "7z")).collect();
    playable.sort_by_key(|(ext, _)| rank(ext));
    let (ext, chosen) = playable.first().ok_or_else(|| t!("the archive has no file that {core} supports", core = core.name))?;

    let mut content = Content { path: PathBuf::new(), unpacked: None };
    let dir = content.place(cache)?.to_path_buf();
    // Only the last part of a member's name is used, so nothing is written outside the folder.
    let base = |name: &str| name.rsplit(['/', '\\']).next().filter(|n| !matches!(*n, "" | "." | "..")).unwrap_or("game").to_string();
    for e in &entries {
        // A sheet needs the files it lists; anything else stands alone.
        if std::rc::Rc::ptr_eq(e, chosen) || rank(ext) < 9 {
            let path = dir.join(base(&e.name));
            let unpack = || {
                let mut file = std::fs::File::create(&path)?;
                let mut result = Ok(());
                e.stream(&mut |b| if result.is_ok() { result = file.write_all(b) })?;
                result
            };
            unpack().map_err(|e| t!("unpacking {file}: {e}", file = path.display(), e))?;
        }
    }
    content.path = dir.join(base(&chosen.name));
    Ok(content)
}
