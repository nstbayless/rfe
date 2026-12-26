//! What rfe and its games take on the disk, and deleting copies of games from servers. The
//! user's own games and saves are only counted here.
use crate::cores::Dirs;
use crate::library::Entry;
use crate::remote;
use crate::warm::{Copy, Warm};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Cached,
    Kept,
    Library,
    Saves,
    Databases,
    Boxes,
    Cores,
    Bios,
    Other,
}

/// With their colours in the bar
pub const KINDS: [(Kind, &str); 9] = [
    (Kind::Cached, "#3987e5"), (Kind::Kept, "#199e70"), (Kind::Library, "#c98500"), (Kind::Saves, "#d55181"), (Kind::Databases, "#9085e9"),
    (Kind::Boxes, "#d95926"), (Kind::Cores, "#5fb236"), (Kind::Bios, "#e66767"), (Kind::Other, "#8c8c96"),
];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Cached => t!("Cached games"),
            Kind::Kept => t!("Kept games"),
            Kind::Library => t!("Library"),
            Kind::Saves => t!("Save data"),
            Kind::Databases => t!("Databases"),
            Kind::Boxes => t!("Cover art"),
            Kind::Cores => t!("Cores"),
            Kind::Bios => t!("BIOS files"),
            Kind::Other => t!("Other"),
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            Kind::Cached => t!("Temporary copies of remote games"),
            Kind::Kept => t!("Permanent copies of remote games"),
            Kind::Library => t!("Local games folders"),
            Kind::Saves => t!("Saves and save states"),
            Kind::Databases => t!("Game identification data"),
            Kind::Boxes => t!("Box art and badges"),
            Kind::Cores => t!("libretro cores"),
            Kind::Bios => t!("BIOS folder"),
            Kind::Other => t!("Settings, shaders, manuals, partial downloads"),
        }
    }

    /// Is there a list of games behind it?
    pub fn has_list(self) -> bool {
        matches!(self, Kind::Cached | Kind::Kept)
    }
}

/// A game that was fetched from a server
#[derive(Clone, Debug)]
pub struct Game {
    pub copy: Copy,
    pub name: String,
    pub console: String,
}

#[derive(Clone, Default)]
pub struct Usage {
    /// In the order of `KINDS`
    pub sizes: [u64; KINDS.len()],
    pub cached: Vec<Game>,
    pub kept: Vec<Game>,
    /// On each disk that has rfe's folders
    pub free: Vec<(PathBuf, u64)>,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.sizes.iter().sum()
    }

    pub fn games(&self, kept: bool) -> &[Game] {
        if kept { &self.kept } else { &self.cached }
    }

    /// Looks again at what can change here.
    pub fn renew(&mut self) {
        let Some((dirs, games)) = state() else { return };
        let warm = Warm::new(&dirs, 0);
        let names: HashMap<PathBuf, &Entry> = games.iter().flat_map(|e| warm.places(&e.path).map(move |p| (p, e))).collect();
        for kept in [false, true] {
            let list = warm.copies(kept).into_iter().map(|copy| {
                let entry = names.get(&copy.file);
                Game {
                    name: entry.map_or_else(|| copy.file.file_name().unwrap_or_default().to_string_lossy().into_owned(), |e| e.tags.title.clone()),
                    console: entry.map_or(String::new(), |e| e.tags.console.clone()), copy,
                }
            });
            let mut list: Vec<Game> = list.collect();
            list.sort_by(|a, b| b.copy.size.cmp(&a.copy.size).then_with(|| a.name.cmp(&b.name)));
            self.sizes[kept as usize] = list.iter().map(|g| g.copy.size).sum();
            *if kept { &mut self.kept } else { &mut self.cached } = list;
        }
        let mut disks = Vec::new();
        self.free = Vec::new();
        for folder in [&dirs.cache, &dirs.kept, &dirs.settings.parent().unwrap_or(&dirs.system).to_path_buf()] {
            // It may not have been made yet.
            let Some((there, disk)) = folder.ancestors().find_map(|f| Some((f, std::os::unix::fs::MetadataExt::dev(&f.metadata().ok()?)))) else { continue };
            if let Some(free) = remote::free_space(there).filter(|_| !disks.contains(&disk)) {
                disks.push(disk);
                self.free.push((folder.clone(), free));
            }
        }
    }
}

type State = (Dirs, Vec<Entry>);
static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Copies have gone or moved.
static CHANGED: AtomicBool = AtomicBool::new(false);

/// What this is about: the games as they are shown
pub fn set(dirs: &Dirs, games: &[Entry]) {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some((dirs.clone(), games.to_vec()));
}

pub fn state() -> Option<State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn has_changed() -> bool {
    CHANGED.swap(false, Relaxed)
}

/// Of a file, or all in a folder; links are not followed.
fn size_of(path: &Path) -> u64 {
    let Ok(m) = path.symlink_metadata() else { return 0 };
    if !m.is_dir() {
        // Of one with holes only what is there
        return if m.is_file() { m.len().min(std::os::unix::fs::MetadataExt::blocks(&m) * 512) } else { 0 };
    }
    std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| size_of(&e.path())).sum()
}

/// This may take a while.
pub fn usage() -> Usage {
    let mut usage = Usage::default();
    let Some((dirs, games)) = state() else { return usage };
    usage.renew();
    let mut counted = HashSet::new();
    let mut folders = HashMap::new();
    for game in games.iter().filter(|g| !remote::is_remote(&g.path)) {
        let folder = game.path.parent().unwrap_or(&game.path);
        // Those are not on a disk of this device.
        if !*folders.entry(folder).or_insert_with(|| remote::is_network_mount(folder)) {
            counted.extend(crate::warm::parts_of(&game.path));
        }
    }
    let config = dirs.settings.parent().unwrap_or(&dirs.system);
    // The user may have made one folder a link to another.
    let all = size_of(config) + size_of(&dirs.cache) + size_of(&dirs.manuals) + size_of(&dirs.hacks);
    let cached = size_of(&dirs.cache.join("remote"));
    let sizes = [
        usage.sizes[0], usage.sizes[1], counted.iter().map(|p| size_of(p)).sum(), size_of(&dirs.saves) + size_of(&dirs.states),
        size_of(&dirs.cache.join("databases")) + size_of(&dirs.cache.join("library.json")), size_of(&dirs.cache.join("boxes")), size_of(&dirs.cores), size_of(&dirs.system),
    ];
    usage.sizes[..8].copy_from_slice(&sizes);
    usage.sizes[8] = all.saturating_sub(cached + sizes[3..].iter().sum::<u64>());
    usage
}

/// Deletes the copy of a game, or (`unkeep`) moves it from the kept ones to the cache.
pub fn remove(copy: &Copy, unkeep: bool) -> Result<(), String> {
    let (dirs, _) = state().ok_or("no games were looked for")?;
    let settings = crate::settings::Settings::new(dirs.settings.clone());
    let warm = Warm::new(&dirs, settings.cache_limits());
    CHANGED.store(true, Relaxed);
    if unkeep { warm.unkeep(&copy.file) } else { warm.remove(&copy.file) }
}

/// With as many digits as are of use
pub fn size_text(bytes: u64) -> String {
    let (size, unit) = match bytes as f64 / 1024.0 {
        k if k < 1000.0 => (k, "KiB"),
        k if k < 1000.0 * 1024.0 => (k / 1024.0, "MiB"),
        k => (k / 1024.0 / 1024.0, "GiB"),
    };
    if size < 10.0 && size > 0.0 { format!("{size:.1} {unit}") } else { format!("{size:.0} {unit}") }
}

pub fn summary(usage: &Usage) -> String {
    let used = size_text(usage.total());
    match usage.free.as_slice() {
        [] => t!("{used} used", used),
        [(_, free)] => t!("{used} used, {free} free", used, free = size_text(*free)),
        all => {
            let each = all.iter().map(|(folder, free)| t!("{free} free ({folder})", free = size_text(*free), folder = folder.display()));
            [t!("{used} used", used)].into_iter().chain(each).collect::<Vec<_>>().join("\n")
        }
    }
}

pub fn about(game: &Game) -> String {
    let played = if game.copy.played { "" } else { t!("never played") };
    [game.console.as_str(), played].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ")
}

// For the desktop window, whose settings are open while this asks

/// As JSON. The caller has to give it back to `rfe_free`.
#[no_mangle]
extern "C" fn rfe_disk_usage(copies_only: bool) -> *mut c_char {
    static LAST: Mutex<Option<Usage>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let usage = match last.take().filter(|_| copies_only) {
        Some(mut before) => {
            before.renew();
            before
        }
        None => usage(),
    };
    let list = |games: &[Game]| -> Vec<serde_json::Value> {
        games.iter().map(|g| serde_json::json!({ "name": g.name, "about": about(g), "size": size_text(g.copy.size), "file": hex(&g.copy.file) })).collect()
    };
    let parts: Vec<_> = KINDS.iter().zip(usage.sizes).map(|((kind, colour), size)| {
        let games = kind.has_list().then(|| list(usage.games(*kind == Kind::Kept)));
        serde_json::json!({ "name": kind.name(), "note": kind.note(), "colour": colour, "bytes": size as f64, "size": size_text(size), "games": games })
    }).collect();
    let text = serde_json::json!({ "summary": summary(&usage), "parts": parts }).to_string();
    *last = Some(usage);
    CString::new(text).unwrap_or_default().into_raw()
}

/// Paths need not be text.
fn hex(path: &Path) -> String {
    path.as_os_str().as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// `file`: as in `rfe_disk_usage`. Returns what went wrong, also for `rfe_free`, or null.
#[no_mangle]
unsafe extern "C" fn rfe_disk_remove(file: *const c_char, unkeep: bool) -> *mut c_char {
    let wanted = unsafe { CStr::from_ptr(file) }.to_string_lossy();
    let mut now = Usage::default();
    now.renew();
    // Only what is really one of the copies
    let result = match now.cached.iter().chain(&now.kept).find(|g| hex(&g.copy.file) == wanted) {
        Some(game) => remove(&game.copy, unkeep),
        None => Ok(()),
    };
    result.err().map_or(std::ptr::null_mut(), |e| CString::new(e.replace('\0', "")).unwrap_or_default().into_raw())
}

#[no_mangle]
unsafe extern "C" fn rfe_free(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!([0, 512, 4 << 20, 153 << 20, 2560 << 20, 40 << 30].map(size_text), ["0 KiB", "0.5 KiB", "4.0 MiB", "153 MiB", "2.5 GiB", "40 GiB"]);
    }

    #[test]
    fn all_is_counted_once() {
        let root = std::env::temp_dir().join(format!("rfe-disk-{}", std::process::id()));
        let (config, cache) = (root.join("config"), root.join("cache"));
        let dirs = Dirs {
            cores: config.join("cores"), system: config.join("system"), saves: config.join("saves"), secrets: config.join("secrets.json"), layouts: config.join("layouts.json"),
            mappings: config.join("mappings.json"), settings: config.join("settings.json"), states: config.join("states"), shaders: config.join("shaders"), cache: cache.clone(), kept: root.join("kept"), hacks: root.join("patches"), manuals: root.join("manuals"),
        };
        let put = |path: PathBuf, size: usize| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![b' '; size]).unwrap();
            path
        };
        put(dirs.cores.join("a.so"), 1000);
        put(dirs.saves.join("nes/a.srm"), 200);
        put(dirs.states.join("nes/a.state"), 30);
        put(dirs.settings.clone(), 4);
        put(cache.join("boxes/1.png"), 5);
        put(cache.join("databases/x"), 6);
        put(cache.join("remote/s/a.nes"), 70);
        put(dirs.kept.join("s/b.nes"), 80);
        let bin = put(root.join("games/c.bin"), 9000);
        let cue = root.join("games/c.cue");
        let sheet = "FILE \"c.bin\" BINARY\n TRACK 01 MODE1/2352\n INDEX 01 00:00:00\n";
        std::fs::write(&cue, sheet).unwrap();
        // Another game of the same files, which does not count them again
        let games: Vec<Entry> = [&cue, &bin].map(|p| Entry { path: p.clone(), ..Default::default() }).into();
        set(&dirs, &games);
        let mut now = usage();
        assert_eq!(now.sizes, [70, 80, 9000 + sheet.len() as u64, 230, 6, 5, 1000, 0, 4]);
        assert_eq!((now.cached[0].name.as_str(), now.kept.len()), ("a.nes", 1));
        // The kept one goes to the cache, and then both go for good.
        remove(&now.kept[0].copy, true).unwrap();
        now.renew();
        assert_eq!((now.sizes[0], now.sizes[1], now.cached.len()), (150, 0, 2));
        for game in now.cached.clone() {
            remove(&game.copy, false).unwrap();
        }
        now.renew();
        assert_eq!((now.sizes[0], now.cached.len(), cue.exists() && bin.exists()), (0, 0, true));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
