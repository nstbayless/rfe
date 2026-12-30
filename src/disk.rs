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
    Manuals,
    Databases,
    Boxes,
    Cores,
    Bios,
    Other,
}

/// With their colours in the bar
pub const KINDS: [(Kind, &str); 10] = [
    (Kind::Cached, "#3987e5"), (Kind::Kept, "#199e70"), (Kind::Library, "#c98500"), (Kind::Saves, "#d55181"), (Kind::Manuals, "#2fa8b0"), (Kind::Databases, "#9085e9"),
    (Kind::Boxes, "#d95926"), (Kind::Cores, "#5fb236"), (Kind::Bios, "#e66767"), (Kind::Other, "#8c8c96"),
];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Cached => t!("Cached games"),
            Kind::Kept => t!("Kept games"),
            Kind::Library => t!("Library"),
            Kind::Saves => t!("Save data"),
            Kind::Manuals => t!("Manuals"),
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
            Kind::Manuals => t!("PDF files"),
            Kind::Databases => t!("Game identification data"),
            Kind::Boxes => t!("Box art and badges"),
            Kind::Cores => t!("libretro cores"),
            Kind::Bios => t!("BIOS folder"),
            Kind::Other => t!("Settings, shaders, hacks, partial downloads"),
        }
    }

    /// Is there a list of what is in it?
    pub fn has_list(self) -> bool {
        matches!(self, Kind::Cached | Kind::Kept | Kind::Saves | Kind::Manuals)
    }
}

/// A game that was fetched from a server
#[derive(Clone, Debug)]
pub struct Game {
    pub copy: Copy,
    pub name: String,
    pub console: String,
}

/// The save data and states of a game, what a core keeps for all of its games, or a manual
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Own {
    pub name: String,
    pub about: String,
    pub size: u64,
    pub files: Vec<PathBuf>,
    /// It is a folder of a core's own, which is only shown.
    pub folder: bool,
}

/// `size` as `size_text` says it, larger ones first, and then by name
fn order(a: (u64, &str), b: (u64, &str)) -> std::cmp::Ordering {
    let key = |name: &str| (name.to_lowercase(), name.to_string());
    shown(b.0).total_cmp(&shown(a.0)).then_with(|| key(a.1).cmp(&key(b.1)))
}

fn files_in(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).collect()
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn saves(dirs: &Dirs, games: &[Entry]) -> Vec<Own> {
    let mut stems: HashMap<String, &Entry> = HashMap::new();
    for game in games {
        stems.entry(game.path.file_stem().unwrap_or_default().to_string_lossy().into_owned()).or_insert(game);
    }
    // The longest one that it begins with, up to where the set of patches, the slot or the ending comes
    let game_of = |name: &str| name.char_indices().rev().filter(|(_, c)| matches!(c, '.' | ' ')).find_map(|(at, _)| stems.get_key_value(&name[..at]));
    let mut all: HashMap<String, Own> = HashMap::new();
    let states = files_in(&dirs.states);
    for (path, is_state) in files_in(&dirs.saves).into_iter().map(|p| (p, false)).chain(states.iter().flat_map(|f| files_in(f)).map(|p| (p, true))) {
        let name = name_of(&path);
        let folder = path.is_dir();
        let size = size_of(&path);
        let (key, title, about) = match game_of(&name).filter(|_| !folder) {
            Some((stem, game)) => (stem.clone(), game.tags.title.clone(), game.tags.console.clone()),
            None if is_state => {
                let stem = name.find(".state").map_or(name.as_str(), |at| &name[..at]).to_string();
                (stem.clone(), stem, String::new())
            }
            None => (name.clone(), name, if folder { t!("Folder of a core").into() } else { String::new() }),
        };
        let own = all.entry(key).or_insert_with(|| Own { name: title, about, folder, ..Default::default() });
        own.size += size;
        own.files.push(path);
    }
    let mut all: Vec<Own> = all.into_values().collect();
    all.iter_mut().for_each(|o| o.files.sort());
    all
}

fn manuals(dirs: &Dirs) -> Vec<Own> {
    let mut all = Vec::new();
    let mut folders = vec![dirs.manuals.clone()];
    while let Some(folder) = folders.pop() {
        for path in files_in(&folder) {
            // Links are not followed.
            match path.symlink_metadata() {
                Ok(m) if m.is_dir() => folders.push(path),
                Ok(m) if m.is_file() => {
                    let about = folder.strip_prefix(&dirs.manuals).unwrap_or(&folder).to_string_lossy().into_owned();
                    all.push(Own { name: name_of(&path), about, size: size_of(&path), files: vec![path], folder: false });
                }
                _ => {}
            }
        }
    }
    all
}

/// Deletes its files for good.
pub fn delete(own: &Own) -> Result<(), String> {
    let (dirs, _) = state().ok_or("no games were looked for")?;
    let roots = [&dirs.saves, &dirs.states, &dirs.manuals];
    for file in &own.files {
        let is_file = file.symlink_metadata().is_ok_and(|m| m.is_file());
        if own.folder || !is_file || !roots.iter().any(|r| file.starts_with(r)) {
            return Err(t!("Cannot delete the file.").into());
        }
        std::fs::remove_file(file).map_err(|e| format!("{}: {e}", file.display()))?;
        // Its folder stays unless it is empty.
        if let Some(folder) = file.parent().filter(|f| !roots.iter().any(|r| r == f)) {
            let _ = std::fs::remove_dir(folder);
        }
    }
    Ok(())
}

#[derive(Clone, Default)]
pub struct Usage {
    /// In the order of `KINDS`
    pub sizes: [u64; KINDS.len()],
    pub cached: Vec<Game>,
    pub kept: Vec<Game>,
    pub saves: Vec<Own>,
    pub manuals: Vec<Own>,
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

    pub fn own(&self, kind: Kind) -> &[Own] {
        match kind {
            Kind::Saves => &self.saves,
            Kind::Manuals => &self.manuals,
            _ => &[],
        }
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
            list.sort_by(|a, b| order((a.copy.size, &a.name), (b.copy.size, &b.name)));
            self.sizes[kept as usize] = list.iter().map(|g| g.copy.size).sum();
            *if kept { &mut self.kept } else { &mut self.cached } = list;
        }
        (self.saves, self.manuals) = (saves(&dirs, &games), manuals(&dirs));
        for (kind, list) in [(Kind::Saves, &mut self.saves), (Kind::Manuals, &mut self.manuals)] {
            list.sort_by(|a, b| order((a.size, &a.name), (b.size, &b.name)));
            self.sizes[kind as usize] = list.iter().map(|o| o.size).sum();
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
        usage.sizes[0], usage.sizes[1], counted.iter().map(|p| size_of(p)).sum(), usage.sizes[3], usage.sizes[4],
        size_of(&dirs.cache.join("databases")) + size_of(&dirs.cache.join("library.json")), size_of(&dirs.cache.join("boxes")), size_of(&dirs.cores), size_of(&dirs.system),
    ];
    usage.sizes[..9].copy_from_slice(&sizes);
    usage.sizes[9] = all.saturating_sub(cached + sizes[3..].iter().sum::<u64>());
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

/// Would that copy be gone if it were not kept any more?
pub fn needs_keeping(copy: &Copy) -> bool {
    state().is_some_and(|(dirs, _)| Warm::new(&dirs, crate::settings::Settings::new(dirs.settings.clone()).cache_limits()).copy_needs_keeping(&copy.file))
}

fn in_unit(bytes: u64) -> (f64, usize) {
    match bytes as f64 / 1024.0 {
        k if k < 1000.0 => (k, 0),
        k if k < 1000.0 * 1024.0 => (k / 1024.0, 1),
        k => (k / 1024.0 / 1024.0, 2),
    }
}

/// As much as `size_text` says, in KiB
fn shown(bytes: u64) -> f64 {
    let (size, unit) = in_unit(bytes);
    let digits: f64 = if size < 10.0 { format!("{size:.1}") } else { format!("{size:.0}") }.parse().unwrap_or(size);
    digits * 1024f64.powi(unit as i32)
}

/// With as many digits as are of use
pub fn size_text(bytes: u64) -> String {
    let (size, unit) = in_unit(bytes);
    let unit = ["KiB", "MiB", "GiB"][unit];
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
        let own = |o: &Own| {
            let files = o.files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join("\n");
            serde_json::json!({ "name": o.name, "about": o.about, "size": size_text(o.size), "file": if o.folder { String::new() } else { hex(&o.files[0]) }, "files": files })
        };
        let games = kind.has_list().then(|| match kind {
            Kind::Saves | Kind::Manuals => usage.own(*kind).iter().map(own).collect(),
            _ => list(usage.games(*kind == Kind::Kept)),
        });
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
    // Only what is really one of these
    if let Some(own) = now.saves.iter().chain(&now.manuals).find(|o| !unkeep && !o.folder && hex(&o.files[0]) == wanted) {
        return delete(own).err().map_or(std::ptr::null_mut(), |e| CString::new(e.replace('\0', "")).unwrap_or_default().into_raw());
    }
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
    fn sorted_as_shown() {
        let mut all = [(1_060_000, "b"), (1_050_000, "a"), (40 << 30, "z"), (1_050_001, "B"), (900, "x")];
        all.sort_by(|a, b| order(*a, *b));
        assert_eq!(all.map(|a| a.1), ["z", "a", "B", "b", "x"]);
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
        put(dirs.manuals.join("A/a.pdf"), 9);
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
        assert_eq!(now.sizes, [70, 80, 9000 + sheet.len() as u64, 230, 9, 6, 5, 1000, 0, 4]);
        assert_eq!((now.cached[0].name.as_str(), now.kept.len()), ("a.nes", 1));
        // Saves and states of a game are one, and a core's folder is only shown.
        put(dirs.saves.join("c (0011AABB) [B].srm"), 7);
        put(dirs.states.join("nes/c.state1"), 8);
        now.renew();
        let own: Vec<_> = now.saves.iter().map(|o| (o.name.as_str(), o.size, o.files.len(), o.folder)).collect();
        assert_eq!(own, [("nes", 200, 1, true), ("", 15, 2, false), ("a", 30, 1, false)]);
        assert!(delete(&now.saves[0]).is_err() && dirs.saves.join("nes/a.srm").exists());
        delete(&now.saves[1]).unwrap();
        delete(&now.manuals[0]).unwrap();
        now.renew();
        assert!(now.saves.len() == 2 && now.manuals.is_empty() && !dirs.manuals.join("A").exists() && dirs.manuals.exists());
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
