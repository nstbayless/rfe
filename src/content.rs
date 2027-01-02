//! Turning the file the user named into one the core can open.
use crate::core::Core;
use gamechecker::readers;
use std::io::Write;
use std::path::{Path, PathBuf};

/// A file that is not on any disk, though everyone here can open it by its path. It is there as long as one of these is.
#[derive(Clone, Debug)]
pub struct Memory(std::sync::Arc<std::fs::File>);

impl Memory {
    pub fn new() -> Result<Memory, String> {
        use std::os::fd::FromRawFd;
        // Through the kernel: older Androids do not have the function.
        let fd = unsafe { libc::syscall(libc::SYS_memfd_create, c"rfe-rom".as_ptr(), libc::MFD_CLOEXEC) } as i32;
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Memory(unsafe { std::fs::File::from_raw_fd(fd) }.into()))
    }

    pub fn of(data: &[u8]) -> Result<Memory, String> {
        let memory = Memory::new()?;
        memory.file().and_then(|mut f| f.write_all(data)).map_err(|e| e.to_string())?;
        Ok(memory)
    }

    /// One that this process got from the one that started it
    pub fn given(fd: i32) -> Result<Memory, String> {
        use std::os::fd::FromRawFd;
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Memory(unsafe { std::fs::File::from_raw_fd(fd) }.into()))
    }

    /// To go on writing at its end
    pub fn file(&self) -> std::io::Result<std::fs::File> {
        self.0.try_clone()
    }

    pub fn fd(&self) -> i32 {
        std::os::fd::AsRawFd::as_raw_fd(&*self.0)
    }

    pub fn path(&self) -> PathBuf {
        format!("/proc/{}/fd/{}", std::process::id(), self.fd()).into()
    }
}

/// The file to load; files unpacked for it are deleted when this is dropped.
pub struct Content {
    pub path: PathBuf,
    unpacked: Option<PathBuf>,
    memory: Option<Memory>,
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
        Content { path: file.into(), unpacked: None, memory: None }
    }

    pub fn memory(memory: Memory) -> Content {
        Content { path: memory.path(), unpacked: None, memory: Some(memory) }
    }

    pub fn is_memory(&self) -> bool {
        self.memory.is_some()
    }

    /// Where more can be put that is only for this game
    pub fn place(&mut self, cache: &Path) -> Result<&Path, String> {
        let dir = cache.join(format!("unpacked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(self.unpacked.insert(dir))
    }
}

/// `whole`: the game itself is needed, even if the core reads archives. `go_on`: told how far the unpacking is, 0 to 1.
/// If that says no, the result is None.
pub fn prepare(rom: &Path, core: &Core, cache: &Path, whole: bool, go_on: &mut dyn FnMut(f64) -> bool) -> Result<Option<Content>, String> {
    if let Some(mut both) = crate::lockon::find(rom) {
        // Some cores crash without an extension: this is only a link to what is in memory.
        let link = both.place(cache)?.join(rom.file_name().unwrap_or_default());
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&both.path, &link).map_err(|e| format!("{}: {e}", link.display()))?;
        both.path = link;
        return Ok(Some(both));
    }
    // Cores for other systems may use paths relative to their own idea of the current folder.
    let rom = std::path::absolute(rom).map_err(|e| e.to_string())?;
    let ext = readers::ext_of(&rom.to_string_lossy());
    let is_archive = ext == "zip" || ext == "7z";
    if !is_archive || !whole && (core.block_extract || core.extensions.contains(&ext)) {
        return Ok(Some(Content::of(&rom)));
    }
    let entries = readers::archive_entries(&rom).ok_or(t!("cannot read the archive"))?;
    let mut playable: Vec<_> = entries.iter().map(|e| (readers::ext_of(&e.name), e))
        .filter(|(ext, e)| e.size > 0 && core.extensions.contains(ext) && !matches!(ext.as_str(), "zip" | "7z")).collect();
    playable.sort_by_key(|(ext, _)| rank(ext));
    let (ext, chosen) = playable.first().ok_or_else(|| t!("the archive has no file that {core} supports", core = core.name))?;

    let mut content = Content { path: PathBuf::new(), unpacked: None, memory: None };
    let dir = content.place(cache)?.to_path_buf();
    // Only the last part of a member's name is used, so nothing is written outside the folder.
    let base = |name: &str| name.rsplit(['/', '\\']).next().filter(|n| !matches!(*n, "" | "." | "..")).unwrap_or("game").to_string();
    // A sheet needs the files it lists; anything else stands alone.
    let wanted: Vec<_> = entries.iter().filter(|e| std::rc::Rc::ptr_eq(e, chosen) || rank(ext) < 9).cloned().collect();
    let failed = |i: usize, e: std::io::Error| t!("unpacking {file}: {e}", file = dir.join(base(&wanted[i].name)).display(), e);
    let mut files = Vec::new();
    for (i, e) in wanted.iter().enumerate() {
        files.push(std::fs::File::create(dir.join(base(&e.name))).map_err(|e| failed(i, e))?);
    }
    let (total, mut done) = (wanted.iter().map(|e| e.size).sum::<u64>().max(1), 0);
    let (mut told, mut stopped, mut at) = (std::time::Instant::now(), false, 0);
    let result = readers::stream_all(&wanted, &mut |i, bytes| {
        at = i;
        files[i].write_all(bytes)?;
        done += bytes.len() as u64;
        if told.elapsed() > std::time::Duration::from_millis(40) {
            told = std::time::Instant::now();
            stopped = !go_on(done as f64 / total as f64);
        }
        if stopped { Err(std::io::ErrorKind::Interrupted.into()) } else { Ok(()) }
    });
    if stopped {
        return Ok(None);
    }
    result.map_err(|e| failed(at, e))?;
    content.path = dir.join(base(&chosen.name));
    Ok(Some(content))
}
