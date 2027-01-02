//! The user's games: finds them in the folders of settings.json and recognises them with gamechecker,
//! in the background. What was found out is kept in library.json in the cache folder: a file is only
//! read again when it has changed, or when there are other databases and it was not certain.
//! Folders on servers come last. Of large files there only the start and the end are read, and
//! they are looked at again once there is a copy (src/warm.rs).
use crate::cores::{self, write_atomic, Dirs};
use crate::remote::{self, Address, Failure, Server};
use crate::secrets::Secrets;
use crate::settings::{game_key, Settings};
use crate::warm::{Known as InLibrary, Room, Skeleton, Visit, Warm};
use crate::tree::{launch, Date, Tags};
use gamechecker::{names, readers, systems, Checker};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    /// Our name for its system
    pub system: String,
    pub tags: Tags,
    /// "USA", "Japan, Rev 1"
    pub release: String,
    /// When it came out there
    pub year: Option<u16>,
    /// Which disc of a game it is
    pub disc: Option<u32>,
    /// Where its box may be found, the best first
    pub art: Vec<String>,
    /// The names of its series and licences, and where their badges are
    pub badges: Vec<(String, String)>,
    /// Of its data without any added header, if that was worked out
    pub sha1: Option<String>,
    /// The title of the game that it is a hack of; empty: it is none
    pub original: String,
    /// Its contents are encrypted, so no core can play it. Only known of 3DS games
    pub locked: bool,
    /// Of a cartridge with a slot on top: the file of its second chip, see `lockon`
    pub chip: Option<PathBuf>,
    /// Two cartridges as one: the one on top, and that one
    pub locked_on: Option<Box<(Entry, Entry)>>,
}

impl Entry {
    fn name_of_original(&self) -> &str {
        if self.original.is_empty() { &self.tags.title } else { &self.original }
    }
}

/// Files that are the same game, by the one that stands for them
pub type Copies = HashMap<PathBuf, Vec<Entry>>;

/// The databases do not agree on how titles are written: "Metroid II - Return of Samus", "Metroid II: Return of Samus"
fn same_title(title: &str) -> String {
    // That only knows Latin letters.
    if title.chars().all(|c| c < '\u{250}') { Some(names::key(title)) } else { None }.filter(|k| !k.is_empty()).unwrap_or_else(|| title.to_lowercase())
}

/// Each game once, and the files of those that there are several of. Hacks go with their original. `picked`: those
/// that stand for theirs, rather than the first. Of several files with the same data there is only one, rather one
/// that is not on a server.
pub fn merged(entries: Vec<Entry>, picked: &HashSet<PathBuf>) -> (Vec<Entry>, Copies) {
    let mut groups: Vec<Vec<Entry>> = Vec::new();
    let mut known: HashMap<(String, String, String, u32), usize> = HashMap::new();
    let mut hacks = Vec::new();
    // A single file or a playlist starts with the first disc.
    let start = |e: &Entry| e.disc.unwrap_or(1);
    for e in entries {
        if !e.original.is_empty() {
            hacks.push(e);
            continue;
        }
        if e.tags.title.is_empty() {
            groups.push(vec![e]);
            continue;
        }
        let at = *known.entry((e.system.clone(), same_title(&e.tags.title), e.release.clone(), start(&e))).or_insert(groups.len());
        if at == groups.len() { groups.push(vec![e]) } else { groups[at].push(e) }
    }
    for e in hacks {
        // Rather with the release that it is made from: "Japan, USA" for "Japan, USA, Hack"
        let same = |g: &&mut Vec<Entry>| g[0].system == e.system && start(&g[0]) == start(&e) && same_title(g[0].name_of_original()) == same_title(&e.original);
        let all = groups.iter_mut().filter(same);
        match all.max_by_key(|g| (e.release.starts_with(&g[0].release) as usize * (g[0].release.len() + 1), std::cmp::Reverse(g[0].path.clone()))) {
            Some(group) => group.push(e),
            None => groups.push(vec![e]),
        }
    }
    let mut copies = Copies::new();
    let games = groups.into_iter().map(|mut group| {
        // Playlists first: with them the discs can be changed.
        // Of those on servers rather one that is no archive, of which more than the game may have to be fetched.
        let far_archive = |e: &Entry| remote::is_remote(&e.path) && is_archive(&e.path);
        let order = |e: &Entry| (!e.original.is_empty(), readers::ext_of(&e.path.to_string_lossy()) != "m3u", far_archive(e));
        group.sort_by(|a, b| order(a).cmp(&order(b)).then_with(|| a.path.cmp(&b.path)));
        let mut data: HashMap<String, usize> = HashMap::new();
        let mut kept: Vec<Entry> = Vec::new();
        let mut at = None;
        for e in group {
            let place = e.sha1.as_ref().map_or(kept.len(), |sha1| *data.entry(sha1.to_lowercase()).or_insert(kept.len()));
            if picked.contains(&e.path) {
                at = at.or(Some(place));
            }
            match kept.get_mut(place) {
                Some(same) => if remote::is_remote(&same.path) && !remote::is_remote(&e.path) { *same = e },
                None => kept.push(e),
            }
        }
        let group = kept;
        let one = &group[at.unwrap_or(0)];
        let one = standing_for(one, &group);
        if group.len() > 1 {
            copies.insert(one.path.clone(), group);
        }
        one
    }).collect();
    (games, copies)
}

/// One of a game's files, under the name that the game has
pub fn standing_for(one: &Entry, group: &[Entry]) -> Entry {
    let named = group.iter().find(|e| e.original.is_empty()).unwrap_or(one);
    Entry { tags: named.tags.clone(), ..one.clone() }
}

/// What tells such files apart: their names, with as much of where they are as is needed, and their hashes
pub fn file_names(copies: &[Entry]) -> Vec<String> {
    let end = |e: &Entry, parts: usize| {
        let all: Vec<String> = e.path.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        all[all.len().saturating_sub(parts)..].join("/")
    };
    copies.iter().map(|e| {
        let most = e.path.iter().count();
        let name = (1..most).map(|parts| (parts, end(e, parts))).find(|(parts, name)| copies.iter().filter(|c| end(c, *parts) == *name).count() == 1);
        let name = name.map_or_else(|| e.path.to_string_lossy().into_owned(), |n| n.1);
        match &e.sha1 {
            Some(sha1) => format!("{name} ({})", sha1.get(..8).unwrap_or(sha1)),
            None => name,
        }
    }).collect()
}

#[derive(Default)]
struct Found {
    entries: Vec<Entry>,
    /// Counts the changes to them.
    version: u64,
    done: usize,
    total: usize,
    /// Which stage it is at, of how many, whether its folders are being listed, and how far that is or got
    stage: (usize, usize),
    listing: bool,
    listed: f64,
    /// Folders that were listed, of those known of, and what the listing is at, for the user
    visited: usize,
    discovered: usize,
    /// The games folder that they are in
    top: String,
    at: String,
    /// `done` and `total` before this stage
    before: (usize, usize),
    finished: bool,
    live: bool,
    problems: Vec<String>,
    /// What was done, for who watches
    log: VecDeque<String>,
}

/// How far a search is
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    /// Files that were looked at, of so many
    pub done: usize,
    pub all: usize,
    /// Folders are being listed.
    pub listing: bool,
    /// What the listing is at
    pub at: String,
    /// Of everything, from 0 to 1. That is no more than a guess.
    pub part: f64,
}

impl Progress {
    pub fn text(&self) -> String {
        if self.listing && !self.at.is_empty() {
            self.at.clone()
        } else if self.listing || self.all == 0 {
            t!("Scanning folders…").into()
        } else {
            t!("Scanning file {n} of {all}", n = (self.done + 1).min(self.all), all = self.all)
        }
    }
}

/// The end of a path, short enough for a line with other things in it
fn end_of(path: &str) -> String {
    const LONGEST: usize = 48;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let end = parts[parts.len().saturating_sub(2)..].join("/");
    let long = end.chars().count();
    if long <= LONGEST { end } else { format!("…{}", end.chars().skip(long - LONGEST + 1).collect::<String>()) }
}

/// How much of the bar is for listing a stage's folders, at the most
const LISTING: f64 = 0.1;

impl Found {
    fn progress(&self) -> Progress {
        let listing = self.listing;
        let (done, all) = (self.done - self.before.0, self.total - self.before.1);
        let files = if listing { 0.0 } else if all == 0 { 1.0 } else { done as f64 / all as f64 };
        // The files go on from where the listing got.
        let listed = LISTING * self.listed;
        let part = (self.stage.0 as f64 + listed + (1.0 - listed) * files) / self.stage.1.max(1) as f64;
        Progress { done: self.done, all: self.total, listing, at: self.at.clone(), part: part.min(1.0) }
    }

    fn note(&mut self, line: String) {
        // Nobody may be watching.
        if self.log.len() >= 200 {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    fn visit(&mut self, visit: Visit) {
        match visit {
            Visit::Top(folder, inside) => {
                self.top = folder.into();
                self.visited += 1;
                self.discovered += 1 + inside;
            }
            Visit::Folder(folder, inside) => {
                self.visited += 1;
                self.discovered += inside;
                self.at = t!("Scanning directory {n} of {all} discovered", n = self.visited, all = self.discovered);
                // By the slash at its end this is known as a folder.
                self.note(format!("{}/", folder.strip_prefix(&self.top).unwrap_or(folder).trim_matches('/')));
            }
            Visit::Closed(folder, e) => {
                self.visited += 1;
                self.note(format!("! {folder}: {e}"));
            }
            Visit::Sheet(file) => self.at = t!("Reading {file}", file = end_of(file)),
        }
    }

    fn problem(&mut self, text: String) {
        self.note(format!("! {text}"));
        self.problems.push(text);
    }
}

/// The games as the user has edited them
pub fn edited(mut entries: Vec<Entry>, settings: &Settings) -> Vec<Entry> {
    entries.iter_mut().for_each(|e| e.tags.console = crate::tree::local_console(&e.tags.console));
    let games = settings.games();
    if games.is_empty() {
        return entries;
    }
    for e in &mut entries {
        let Some(edits) = games.get(&game_key(&e.system, &e.path)) else { continue };
        for what in EDITS {
            if let Some(text) = edits[what.0].as_str() {
                e.edit(what.0, text);
            }
        }
    }
    entries
}

/// What can be edited: as it is called in the settings, on the screen, and what to say about it
pub const EDITS: [(&str, &str, &str); 5] = [
    ("title", mark!("Title"), ""),
    ("series", mark!("Series"), mark!("Comma-separated")),
    ("licenses", mark!("Licences"), mark!("Comma-separated")),
    ("publisher", mark!("Publisher"), ""),
    ("release", mark!("Release"), mark!("e.g. USA, or Japan, Rev 1")),
];

impl Entry {
    /// "Japan - 1998". If it is not known when it came out there, the year is that of the first release.
    pub fn released(&self) -> String {
        let year = self.year.or(self.tags.date.map(|d| d.0)).map(|y| y.to_string());
        // One for the Pokémon Mini was on a GameCube disc.
        let release = self.release.split(", ").map(|r| if r == "GameCube" { t!("via {console}", console = r) } else { r.into() }).collect::<Vec<_>>().join(", ");
        [Some(release).filter(|r| !r.is_empty()), year].into_iter().flatten().collect::<Vec<_>>().join(" - ")
    }

    pub fn shown(&self, what: &str) -> String {
        match what {
            "title" => self.tags.title.clone(),
            "series" => self.tags.series.join(", "),
            "licenses" => self.tags.licenses.join(", "),
            "publisher" => self.tags.publisher.clone().unwrap_or_default(),
            _ => self.release.clone(),
        }
    }

    fn edit(&mut self, what: &str, text: &str) {
        let list = || text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>();
        match what {
            "title" => self.tags.title = text.into(),
            "series" => {
                self.tags.series = list();
                let series = self.tags.series.clone();
                self.tags.subseries.retain(|s| series.contains(&s.0));
            }
            "licenses" => self.tags.licenses = list(),
            "publisher" => self.tags.publisher = Some(text.trim().to_string()).filter(|p| !p.is_empty()),
            "release" => self.release = text.into(),
            _ => {}
        }
    }
}

/// When are the folders looked through?
#[derive(Clone, Copy, PartialEq)]
pub enum Scan {
    /// The user waits for it: what is found is shown right away.
    Asked,
    /// In the background, and what has changed is told at the end
    Quiet,
    /// It was done already since rfe was started. (Unless nothing is known yet)
    Never,
}

/// A search has got to its end in this process.
pub static FINISHED: AtomicBool = AtomicBool::new(false);
/// This variable tells the next process so.
pub const SCANNED: &str = "RFE_SCANNED";


/// A search was begun and neither ended nor was cancelled, in this process or the one before.
static UNFINISHED: AtomicBool = AtomicBool::new(false);
/// This variable tells the next process so.
pub const SCANNING: &str = "RFE_SCANNING";
/// The one that goes on while a game is prepared
static MEANWHILE: Mutex<Option<Library>> = Mutex::new(None);

pub fn is_unfinished() -> bool {
    UNFINISHED.load(Relaxed)
}

/// What the process before this one says
pub fn begin() {
    now(std::env::var_os(SCANNED).is_some(), std::env::var_os(SCANNING).is_some());
}

/// What a game did meanwhile with the search that it went on with
pub fn now(finished: bool, unfinished: bool) {
    FINISHED.store(finished, Relaxed);
    UNFINISHED.store(unfinished, Relaxed);
}

/// Each game has a process of its own, which goes on with what the main screen's had begun, until `rest`.
pub fn go_on(dirs: &Dirs) {
    if is_unfinished() {
        tidy_up(dirs);
        let folders = Settings::new(dirs.settings.clone()).folders();
        *MEANWHILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Library::search(dirs.clone(), folders, Scan::Quiet));
    }
}

/// The game runs, and has the machine for itself.
pub fn rest() {
    drop(MEANWHILE.lock().unwrap_or_else(|e| e.into_inner()).take());
}

/// Of the last search
static LAST: Mutex<Option<Glance>> = Mutex::new(None);

/// The games that were found so far, and whether there may be more soon
pub fn so_far() -> (Vec<Entry>, bool) {
    match &*LAST.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(glance) => {
            let found = glance.found.lock().unwrap_or_else(|e| e.into_inner());
            (found.entries.clone(), !found.finished)
        }
        None => (Vec::new(), false),
    }
}

/// Dropping it stops the search.
pub struct Library {
    found: Arc<Mutex<Found>>,
    stop: Arc<AtomicBool>,
}

pub struct Glance {
    found: Arc<Mutex<Found>>,
    stop: Arc<AtomicBool>,
}

impl Glance {
    pub fn is_running(&self) -> bool {
        !self.found.lock().unwrap_or_else(|e| e.into_inner()).finished
    }

    pub fn is_complete(&self) -> bool {
        !self.stop.load(Relaxed) && !self.is_running()
    }
}

/// The format of library.json, and of what is taken from the databases
const VERSION: u64 = 3;
/// The list on the screen is brought up to date this often during a search.
const UPDATE: Duration = Duration::from_secs(2);
const KEEP: Duration = Duration::from_secs(10);

impl Library {
    pub fn search(dirs: Dirs, folders: Vec<PathBuf>, scan: Scan) -> Library {
        let (found, stop) = (Arc::new(Mutex::new(Found::default())), Arc::new(AtomicBool::new(false)));
        UNFINISHED.store(scan != Scan::Never, Relaxed);
        let shared = (found.clone(), stop.clone());
        std::thread::spawn(move || {
            run(&dirs, &folders, scan, &shared.0, &shared.1);
            shared.0.lock().unwrap_or_else(|e| e.into_inner()).finished = true;
        });
        let library = Library { found, stop };
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(library.glance());
        library
    }

    /// The games, if they are not the same as at `version`, which is then brought up to date.
    pub fn news(&self, version: &mut u64) -> Option<Vec<Entry>> {
        let found = self.found.lock().unwrap_or_else(|e| e.into_inner());
        (found.version != *version).then(|| {
            *version = found.version;
            found.entries.clone()
        })
    }

    /// Is what it finds to be shown right away?
    pub fn is_live(&self) -> bool {
        self.found.lock().unwrap_or_else(|e| e.into_inner()).live
    }

    /// What was done since the last call; only the end of it if that was long ago
    pub fn log(&self) -> Vec<String> {
        self.found.lock().unwrap_or_else(|e| e.into_inner()).log.drain(..).collect()
    }

    /// Has it got to its end?
    pub fn is_complete(&self) -> bool {
        self.glance().is_complete()
    }

    /// To see how it is from elsewhere. The search ends with the `Library`, not with this.
    pub fn glance(&self) -> Glance {
        Glance { found: self.found.clone(), stop: self.stop.clone() }
    }

    /// Ends the search. What it has found stays.
    pub fn cancel(&self) {
        UNFINISHED.store(false, Relaxed);
        self.stop.store(true, Relaxed);
    }

    /// What went wrong since the last call
    pub fn problems(&self) -> Vec<String> {
        let problems = std::mem::take(&mut self.found.lock().unwrap_or_else(|e| e.into_inner()).problems);
        problems.iter().for_each(|p| eprintln!("rfe: {p}"));
        problems
    }

    /// None: it is over
    pub fn progress(&self) -> Option<Progress> {
        let found = self.found.lock().unwrap_or_else(|e| e.into_inner());
        (!found.finished).then(|| found.progress())
    }

    /// The user waits for it now, as if they had asked for it.
    pub fn watch(&self) {
        self.found.lock().unwrap_or_else(|e| e.into_inner()).live = true;
    }
}

/// Looks through all games folders, as "Rescan" does, for the command line. `say`: what is being done. Err: what went
/// wrong, though the rest was looked through
pub fn scan(dirs: &Dirs, say: &mut dyn FnMut(&str)) -> Result<String, Vec<String>> {
    let folders = Settings::new(dirs.settings.clone()).folders();
    if folders.is_empty() {
        return Err(vec![t!("No games folders.").into()]);
    }
    let library = Library::search(dirs.clone(), folders, Scan::Asked);
    loop {
        // Asked first: what it says last is not to be missed.
        let over = library.is_complete();
        // Problems are among it, but are told at the end.
        library.log().iter().filter(|l| !l.starts_with("! ")).for_each(|l| say(l));
        if over {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let problems = std::mem::take(&mut library.found.lock().unwrap_or_else(|e| e.into_inner()).problems);
    let count = library.news(&mut 0).map_or(0, |g| g.len());
    if problems.is_empty() { Ok(tn!("{n} game", "{n} games", count)) } else { Err(problems) }
}

impl Drop for Library {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

/// Changes whenever other databases are used.
fn stamp(dirs: &Dirs) -> String {
    let dir = dirs.cache.join("databases");
    let mut all = String::new();
    for file in ["libretro.sqlite", "retroachievements.sqlite", "retroachievements-hubs.sqlite"] {
        let of = |p: PathBuf| p.metadata().ok().map(|m| (m.len(), changed(&m)));
        all += &match of(dir.join(file)) {
            Some((size, time)) => format!(" {size}-{time}"),
            // Built in: of this program
            None => format!(" {}", of(dir.join("bundled").join(file)).map_or(0, |m| m.0)),
        };
    }
    all
}

/// For one file: also changes when more is known of its kind than before.
fn stamp_of(path: &Path, stamp: &str) -> String {
    let more = if readers::ext_of(&path.to_string_lossy()) == "cia" { " cia" } else { "" };
    format!("{stamp}{more}")
}

fn changed(m: &std::fs::Metadata) -> u64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

fn is_archive(path: &Path) -> bool {
    ["zip", "7z"].contains(&readers::ext_of(&path.to_string_lossy()).as_str())
}

/// Could this be a game? Only the start of it is looked at, if its name does not rule it out.
fn candidate(path: &Path) -> bool {
    let name = path.to_string_lossy();
    let ext = readers::ext_of(&name);
    ["zip", "7z"].contains(&ext.as_str()) || readers::DISC_EXTS.contains(&ext.as_str()) || systems::by_file(&name, &mut |n| readers::Source::read_at(&readers::FileSrc(path.into()), 0, n)).0.is_some()
}

/// Playlists stand for the discs they name. `visit` is told of each folder.
fn files(folder: &Path, candidate: &dyn Fn(&Path) -> bool, visit: &dyn Fn(Visit)) -> Vec<PathBuf> {
    let mut playlists = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let before = stack.len();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(_) if readers::ext_of(&e.file_name().to_string_lossy()) == "m3u" => playlists.push(e.path()),
                _ => {}
            }
        }
        let inside = stack.len() - before;
        let name = dir.to_string_lossy();
        visit(if dir == folder { Visit::Top(&name, inside) } else { Visit::Folder(&name, inside) });
    }
    let mut all: Vec<PathBuf> = readers::walk_roms(folder, &[]).into_iter().map(|p| folder.join(p)).filter(|p| p.is_file() && candidate(p)).collect();
    let named: HashSet<PathBuf> = playlists.iter().flat_map(|p| in_playlist(p)).collect();
    playlists.retain(|p| !in_playlist(p).is_empty());
    all.retain(|p| !named.contains(p));
    all.extend(playlists);
    all.sort();
    all
}

fn in_playlist(path: &Path) -> Vec<PathBuf> {
    let text = std::fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let lines = text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && readers::ext_of(l) != "m3u");
    lines.map(|l| readers::resolve_ci(path.parent().unwrap_or(Path::new("")), l)).filter(|p| p.is_file()).collect()
}

/// What the library knows about a game, for `warm::bring`
pub fn known_of(dirs: &Dirs, path: &Path) -> InLibrary {
    use crate::packed::Wish;
    let bios = || crate::bios::archives(dirs).remove(path).map(|a| a.files.into_iter().map(|f| f.0).collect::<Vec<_>>()).filter(|f| !f.is_empty());
    load(&dirs.cache.join("library.json")).get(path).map_or(InLibrary::default(), |s| InLibrary {
        signature: Some(s.signature.clone()), arcade: s.entry.as_ref().is_some_and(|e| e.system == "arcade"),
        wish: match &s.entry {
            // Their cores read the archives themselves.
            Some(e) if e.system == "arcade" => Wish::Whole,
            Some(_) => Wish::Game,
            None => bios().map_or(Wish::Whole, Wish::Files),
        },
    })
}

/// A game as it was recognised
pub fn entry_of(dirs: &Dirs, path: &Path) -> Option<Entry> {
    load(&dirs.cache.join("library.json")).remove(path)?.entry
}

/// A folder on a server during a search
struct Remote {
    address: Address,
    server: Box<dyn Server>,
    skeleton: Skeleton,
    warm: Warm,
    /// For copies
    room: Room,
}

/// A game up to this size is read completely, and its copy kept if there is room.
const SMALL: u64 = 4_000_000;
/// Of others this much of the start, where a disc has its name and a cartridge its header, and of
/// the end, where archives have their list of files. More of it is only read if that was not enough:
/// a connection may well be a thousand times slower than a disk.
const ENDS: [(u64, u64); 2] = [(256 << 10, 64 << 10), (2 << 20, 512 << 10)];
/// The first look at a small one, if it is one file: that may have a header with the game's name. All of it is read
/// after the others have been looked at.
const HEADER: (u64, u64) = gamechecker::identify::QUICK;
/// So many files of a disc are looked into: a GD-ROM's third is the one with the game.
const FILES: usize = 5;

type There = Vec<(PathBuf, String)>;

impl Remote {
    /// With which files there are, and the folders that cannot be read
    fn walk(dirs: &Dirs, folder: &Path, stop: &AtomicBool, at: &dyn Fn(f64), visit: &dyn Fn(Visit)) -> Result<(Remote, There, Vec<PathBuf>, Firmware), String> {
        let address = Address::of(folder).ok_or_else(|| t!("Invalid server address: {folder}", folder = folder.display()))?;
        let settings = Settings::new(dirs.settings.clone());
        let failed = |e: Failure| format!("{}: {e}", address.server());
        let mut server = remote::connect(&address, &Secrets { path: dirs.secrets.clone() }, &settings, None).map_err(|e| e.explain(&address))?;
        let mut skeleton = Skeleton::new(dirs).map_err(failed)?;
        let closed = skeleton.list_all(server.as_mut(), &address.path, &|| stop.load(Relaxed), at, visit).map_err(failed)?;
        let there = files(&skeleton.local(&address.path), &|p| {
            let name = p.to_string_lossy();
            let ext = readers::ext_of(&name);
            ["zip", "7z"].contains(&ext.as_str()) || readers::DISC_EXTS.contains(&ext.as_str()) || systems::could_be_game(&name)
        }, &|_| ());
        let bios: Firmware = skeleton.items.iter().filter(|(p, i)| crate::bios::is_known(Path::new(p), || i.size)).map(|(p, i)| (address.at(p).to_path(), i.size)).collect();
        let there: There = there.iter().filter_map(|p| skeleton.remote(p)).filter_map(|p| Some((address.at(&p).to_path(), skeleton.items.get(&p)?.signature()))).filter(|f| !bios.iter().any(|b| b.0 == f.0)).collect();
        let closed = closed.iter().map(|p| address.at(p).to_path()).collect();
        let warm = Warm::new(dirs, settings.cache_limits());
        let room = warm.room();
        Ok((Remote { address, server, skeleton, warm, room }, there, closed, bios))
    }

    fn is_warm(&self, path: &Path) -> bool {
        Address::of(path).is_some_and(|a| self.skeleton.items.get(&a.path).is_some_and(|i| self.warm.has(&a, i)))
    }

    /// Which of these games are here, but not as they are there now
    fn updates(&mut self, there: &There) -> Vec<crate::updates::Found> {
        let mut found = Vec::new();
        for (game, _) in there.iter().filter(|f| self.warm.is_here(&f.0)) {
            let Some(address) = Address::of(game) else { continue };
            // If the connection is lost, the next search will tell.
            let parts = self.skeleton.parts(self.server.as_mut(), &address.path).unwrap_or_default();
            if parts.iter().any(|p| !self.warm.has_beside(game, &self.address.at(p), &self.skeleton.items[p])) {
                found.push((game.clone(), parts.iter().map(|p| (self.address.at(p).to_path(), self.skeleton.items[p].size, self.skeleton.items[p].time)).collect()));
            }
        }
        found
    }

    /// How much there is to a game. The parts are known after `walk`, unless they are elsewhere.
    fn size(&mut self, path: &Path) -> u64 {
        let game = Address::of(path).map(|a| a.path).unwrap_or_default();
        let parts = self.skeleton.parts(self.server.as_mut(), &game).unwrap_or_default();
        parts.iter().map(|p| self.skeleton.items[p].size).sum()
    }

    /// As `identify`. With: was it only looked at in part? Err: with whether the connection is gone
    /// `quick`: the header of a small one is enough, if it says which game it is.
    fn identify(&mut self, checker: &Checker, path: &Path, quick: bool) -> Result<(Option<(Entry, bool)>, bool), Failure> {
        let game = Address::of(path).map(|a| a.path).unwrap_or_default();
        let parts = self.skeleton.parts(self.server.as_mut(), &game)?;
        let item = |p: &String| &self.skeleton.items[p];
        let place = |p: &String| self.address.at(p);
        let look = |file: &Path, part: bool| {
            let found = catch_unwind(AssertUnwindSafe(|| identify(checker, file, part))).unwrap_or_else(|_| Err(t!("invalid data").into()));
            let found = found.map_err(|text| Failure { lost: false, text })?;
            Ok((found.map(|(e, exact)| (Entry { path: path.into(), ..e }, exact)), part))
        };
        if parts.iter().all(|p| self.warm.has(&place(p), item(p))) {
            let copies: Vec<_> = parts.iter().map(|p| self.warm.place(&place(p))).map(|f| { let played = f.metadata().and_then(|m| m.accessed()); (f, played) }).collect();
            let found = look(&copies[0].0, false);
            // To look at it is not to play it.
            for (file, played) in copies {
                if played.is_ok_and(|t| t < UNIX_EPOCH + Duration::from_secs(86400)) {
                    self.warm.touch(&file, false);
                }
            }
            return found;
        }
        let size: u64 = parts.iter().map(|p| item(p).size).sum();
        let whole = size <= SMALL;
        if let ([only], true) = (&parts[..], quick && whole && size > HEADER.0 + HEADER.1) {
            self.skeleton.fill(self.server.as_mut(), only, Some(HEADER))?;
            let local = self.skeleton.local(only);
            let by_header = catch_unwind(AssertUnwindSafe(|| checker.identify_part(&local).is_ok_and(|g| g.is_by_contents())));
            if by_header.unwrap_or(false) {
                let found = look(&local, true);
                if matches!(found, Ok((Some(_), _))) {
                    self.skeleton.clear(only);
                    return found;
                }
            }
        }
        let mut found = Ok((None, true));
        for ends in if whole { vec![None] } else { ENDS.map(Some).to_vec() } {
            for part in parts.iter().take(if whole { usize::MAX } else { FILES }) {
                self.skeleton.fill(self.server.as_mut(), part, ends)?;
                if !whole {
                    self.skeleton.fill_boot(self.server.as_mut(), part)?;
                }
            }
            found = look(&self.skeleton.local(&game), !whole);
            if matches!(found, Ok((Some(_), _))) {
                break;
            }
        }
        let keep = whole && parts.iter().all(|p| self.room.is_for(item(p).size)) && matches!(found, Ok((Some(_), _)));
        // The game itself last, as in `warm`
        for part in parts.iter().rev() {
            let local = self.skeleton.local(part);
            // Others may need it too, such as a sheet: a copy of the copy.
            let copy = local.with_extension("copy");
            if keep && std::fs::copy(&local, &copy).and_then(|_| self.warm.adopt(&copy, &self.warm.place_for_whole(&place(part)), item(part), false)).is_ok() {
                self.room.take(self.skeleton.items[part].size);
            }
            self.skeleton.clear(part);
        }
        found
    }
}

/// Which files are there now, and which of the folders cannot be read
/// BIOS files with their sizes
type Firmware = Vec<(PathBuf, u64)>;

fn walk(folders: &[PathBuf], visit: &dyn Fn(Visit)) -> (There, Vec<PathBuf>, Firmware) {
    let (there, missing): (Vec<PathBuf>, Vec<PathBuf>) = folders.iter().cloned().partition(|f| f.read_dir().is_ok());
    let bios = std::cell::RefCell::new(Firmware::new());
    let size = |p: &Path| p.metadata().map_or(0, |m| m.len());
    let wanted = |p: &Path| {
        let is_bios = crate::bios::is_known(p, || size(p));
        if is_bios {
            bios.borrow_mut().push((p.into(), size(p)));
        }
        !is_bios && candidate(p)
    };
    let mut paths: Vec<PathBuf> = there.iter().flat_map(|f| files(f, &wanted, visit)).collect();
    paths.sort();
    paths.dedup();
    let signature = |p: &Path| p.metadata().map(|m| format!("{}-{}", m.len(), changed(&m))).unwrap_or_default();
    (paths.into_iter().map(|p| { let s = signature(&p); (p, s) }).collect(), missing, bios.take())
}

/// The folders in the order in which they are searched: those that are here at once, then each that
/// the system has from the network, and then those on servers.
fn stages(folders: &[PathBuf]) -> Vec<Vec<PathBuf>> {
    let (remote, mut here): (Vec<PathBuf>, Vec<PathBuf>) = folders.iter().cloned().partition(|f| remote::is_remote(f));
    let far: Vec<PathBuf> = here.extract_if(.., |f| remote::is_network_mount(f)).collect();
    [here].into_iter().chain(far.into_iter().chain(remote).map(|f| vec![f])).filter(|s| !s.is_empty()).collect()
}

/// Once, before this process has anything there
fn tidy_up(dirs: &Dirs) {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| Warm::tidy(dirs));
}

fn run(dirs: &Dirs, folders: &[PathBuf], scan: Scan, found: &Mutex<Found>, stop: &AtomicBool) {
    let lock = || found.lock().unwrap_or_else(|e| e.into_inner());
    tidy_up(dirs);
    let store = dirs.cache.join("library.json");
    let mut known = load(&store);
    // Those here that cannot be read. (Games on a server are shown even if it is not there now: some
    // have a copy, and it may be back when one is started.)
    let missing: Vec<&PathBuf> = folders.iter().filter(|f| !remote::is_remote(f) && f.read_dir().is_err()).collect();
    let show = |known: &Known| {
        // In the order of their paths, for it to be the same each time
        let mut shown: Vec<_> = known.iter().filter(|(p, _)| folders.iter().any(|f| p.starts_with(f)) && !missing.iter().any(|m| p.starts_with(m))).collect();
        shown.sort_by_key(|f| f.0);
        // What the user has copied from a server is there twice.
        let size = |s: &Seen| s.signature.split('-').next().map(String::from);
        let kept = |path: &Path, seen: &Seen| {
            let inside = folders.iter().filter(|f| remote::is_remote(f)).find_map(|f| path.strip_prefix(f).ok());
            inside.is_some_and(|i| folders.iter().filter(|f| !remote::is_remote(f) && !missing.contains(f)).any(|f| known.get(&f.join(i)).is_some_and(|k| k.entry.is_some() && size(k) == size(seen))))
        };
        let chips: Vec<PathBuf> = shown.iter().filter(|(p, s)| crate::lockon::may_be_chip(p, &s.signature)).map(|f| f.0.clone()).collect();
        let mut entries = shown.into_iter().filter(|(p, s)| !kept(p, s)).filter_map(|f| f.1.entry.clone()).collect();
        crate::lockon::mark(&mut entries, &chips);
        let entries = tidy(entries);
        let mut f = lock();
        if f.entries != entries {
            f.entries = entries;
            f.version += 1;
        }
    };
    // What was there the last time is shown at once.
    show(&known);
    let mut databases = None;
    let mut unsaved = false;
    // From before there were dates
    if known.values().any(|s| !s.dated) {
        let (checker, _) = databases.get_or_insert_with(|| (crate::databases::open(dirs), stamp(dirs)));
        if let Some(checker) = checker {
            for seen in known.values_mut().filter(|s| !s.dated) {
                seen.dated = true;
                if let Some(e) = &mut seen.entry {
                    if e.tags.date.is_none() {
                        e.tags.date = date_of(checker, &e.tags.title, &e.system, "");
                    }
                    e.year = date_of(checker, &e.tags.title, &e.system, &e.release).map(|d| d.0);
                }
            }
            unsaved = true;
        }
        if unsaved {
            show(&known);
            if let Err(e) = keep(&store, &known) {
                lock().problem(t!("Cannot save the game list: {e}", e));
            }
        }
    }
    let nothing_yet = lock().entries.is_empty();
    if scan == Scan::Never && !nothing_yet {
        return;
    }
    let live = scan == Scan::Asked || nothing_yet;
    lock().live = live;
    let before = known.len();
    known.retain(|p, _| folders.iter().any(|f| p.starts_with(f)));
    let (mut gone, mut new, mut all, mut again) = (before - known.len(), 0, 0, 0);
    unsaved = gone > 0;
    let mut broken: Vec<PathBuf> = Vec::new();
    let stages = stages(folders);
    let count = stages.len();
    for (number, stage) in stages.into_iter().enumerate() {
        {
            let mut f = lock();
            (f.stage, f.listing, f.listed, f.before) = ((number, count), true, 0.0, (f.done, f.total));
            f.at = t!("Scanning {folder}", folder = end_of(&stage[0].to_string_lossy()));
        }
        // First what has come and gone. A folder that cannot be read may only be on a disk that is not
        // connected, so what is known of it is kept.
        let mut server = None;
        stage.iter().for_each(|f| lock().note(t!("Scanning {folder}", folder = f.display())));
        let (there, closed, bios) = if remote::is_remote(&stage[0]) {
            match Remote::walk(dirs, &stage[0], stop, &|part| lock().listed = part, &|v| lock().visit(v)) {
                // A disk there may only not be connected. This would forget all of its games.
                Ok((_, there, ..)) if there.is_empty() && known.keys().any(|p| p.starts_with(&stage[0])) => {
                    lock().problem(t!("{folder} is empty. Its games remain listed.", folder = stage[0].display()));
                    continue;
                }
                Ok((mut remote, there, closed, bios)) => {
                    let updates = remote.updates(&there);
                    if let Err(e) = crate::updates::set(dirs, &stage, &closed, updates) {
                        lock().problem(e);
                    }
                    server = Some(remote);
                    (there, closed, bios)
                }
                Err(e) => {
                    lock().problem(e);
                    continue;
                }
            }
        } else {
            let (there, closed, bios) = walk(&stage, &|v| lock().visit(v));
            closed.iter().for_each(|m| lock().problem(t!("Cannot read games folder: {folder}", folder = m.display())));
            (there, closed, bios)
        };
        if stop.load(Relaxed) {
            break;
        }
        // Keys for encrypted games are so small that they are fetched at once.
        for (path, size, file) in bios.iter().filter_map(|(p, size)| Some((p, size, crate::unlock::kind(p)?))) {
            if dirs.system.join(file).is_file() {
                continue;
            }
            let keys = match (Address::of(path), &mut server) {
                (Some(address), Some(remote)) => {
                    let mut keys = Vec::new();
                    remote.server.read(&address.path, 0, *size, &mut |b| {
                        keys.extend_from_slice(b);
                        keys.len() as u64 <= crate::unlock::KEYS_SIZE
                    }).map(|()| keys).map_err(|e| e.to_string())
                }
                _ => std::fs::read(path).map_err(|e| e.to_string()),
            };
            if let Err(e) = keys.and_then(|k| crate::unlock::save_keys(dirs, file, &k)) {
                lock().problem(format!("{}: {e}", path.display()));
            }
        }
        if let Err(e) = crate::bios::set(dirs, &stage, &closed, bios) {
            lock().problem(e);
        }
        let paths: HashSet<&PathBuf> = there.iter().map(|f| &f.0).collect();
        let before = known.len();
        // What the user keeps stays, even if the server has it no more.
        let warm = Warm::new(dirs, 0);
        known.retain(|p, _| paths.contains(p) || warm.is_kept(p) || !stage.iter().any(|f| p.starts_with(f)) || closed.iter().any(|m| p.starts_with(m)));
        gone += before - known.len();
        let kept_of_before = known.len();
        unsaved |= before > known.len();
        if live {
            show(&known);
        }
        let mut wanted: Vec<&(PathBuf, String)> = there.iter().filter(|f| known.get(&f.0).is_none_or(|k| k.signature != f.1)).collect();
        new += wanted.len();
        all += there.len();
        // This unpacks the databases built in, if need be, so it comes before the stamp.
        let (checker, stamp) = databases.get_or_insert_with(|| (crate::databases::open(dirs), stamp(dirs)));
        // With other databases, what was not certain may be found now; so it may with all of a file.
        let better = |path: &Path, k: &Seen| k.databases != stamp_of(path, stamp) || (k.part && server.as_ref().is_some_and(|s| s.is_warm(path)));
        let old = wanted.len();
        wanted.extend(there.iter().filter(|f| known.get(&f.0).is_some_and(|k| k.signature == f.1 && (!k.based || !k.tried || !k.exact && better(&f.0, k) || !k.hashed && server.as_ref().is_none_or(|s| s.is_warm(&f.0))))));
        again += wanted.len() - old;
        if let Some(server) = &mut server {
            // A hundred cartridges take as long as one disc.
            wanted.sort_by_cached_key(|f| server.size(&f.0));
        }
        // Of small ones on a server that were only looked at in part, what is left is read last.
        let mut later: Vec<(PathBuf, String)> = Vec::new();
        if let Some(server) = &mut server {
            later.extend(there.iter().filter(|f| !wanted.iter().any(|w| w.0 == f.0) && known.get(&f.0).is_some_and(|k| k.part) && server.size(&f.0) <= SMALL).cloned());
        }
        {
            let mut f = lock();
            (f.total, f.listing) = (f.total + wanted.len() + later.len(), false);
        }
        lock().note(t!("{all} files: {new} new or changed, {gone} removed", all = there.len(), new = wanted.len(), gone = before.saturating_sub(kept_of_before)));
        let Some(checker) = checker else {
            lock().problem(t!("Cannot open the game databases. New games cannot be identified.").into());
            return;
        };
        let (mut shown, mut kept) = (Instant::now(), Instant::now());
        let mut queue: VecDeque<(PathBuf, String, bool)> = wanted.into_iter().cloned().map(|(p, s)| (p, s, true)).collect();
        queue.extend(later.into_iter().map(|(p, s)| (p, s, false)));
        while let Some((path, signature, quick)) = queue.pop_front() {
            let path = &path;
            if stop.load(Relaxed) {
                break;
            }
            // A broken file may be more than a reader of some format was made for.
            let result = match &mut server {
                Some(server) => server.identify(checker, path, quick),
                None => catch_unwind(AssertUnwindSafe(|| identify(checker, path, false))).unwrap_or_else(|_| Err(t!("invalid data").into()))
                    .map(|found| (found, false)).map_err(|text| Failure { lost: false, text }),
            };
            let (entry, exact, part) = match result {
                Ok((Some((entry, exact)), part)) => (Some(entry), exact, part),
                Ok((None, part)) => (None, false, part),
                Err(e) if e.lost => {
                    // The rest is new the next time as well.
                    lock().problem(format!("{}: {e}", stage[0].display()));
                    break;
                }
                Err(e) => {
                    lock().note(format!("! {}: {e}", path.file_name().unwrap_or_default().to_string_lossy()));
                    eprintln!("rfe: {}: {e}", path.display());
                    broken.push(path.clone());
                    if server.is_some() {
                        // That may have been the server's fault, so it is tried again the next time.
                        continue;
                    }
                    (None, false, false)
                }
            };
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            lock().note(match &entry {
                Some(e) => format!("{name}: {} ({})", e.tags.title, e.tags.console),
                None => t!("{name}: not identified", name),
            });
            if part && quick && server.as_mut().is_some_and(|s| s.size(path) <= SMALL) {
                queue.push_back((path.clone(), signature.clone(), false));
                lock().total += 1;
            }
            known.insert(path.clone(), Seen { signature: signature.clone(), databases: stamp_of(path, stamp), exact, part, dated: true, hashed: true, based: true, tried: true, entry });
            unsaved = true;
            lock().done += 1;
            if live && shown.elapsed() > UPDATE {
                show(&known);
                shown = Instant::now();
            }
            if kept.elapsed() > KEEP {
                if let Err(e) = keep(&store, &known) {
                    eprintln!("rfe: {e}");
                }
                kept = Instant::now();
            }
        }
        if !stop.load(Relaxed) {
            unsaved |= look_for_bios(dirs, &stage, &closed, &there, &mut known, &mut server, &|problem| lock().problem(problem));
        }
        if std::mem::take(&mut unsaved) {
            if let Err(e) = keep(&store, &known) {
                lock().problem(t!("Cannot save the game list: {e}", e));
            }
        }
        if stop.load(Relaxed) {
            break;
        }
        // Those on servers may take a while longer.
        show(&known);
    }
    if stop.load(Relaxed) {
        return;
    }
    if unsaved {
        if let Err(e) = keep(&store, &known) {
            lock().problem(t!("Cannot save the game list: {e}", e));
        }
    }
    if let Some(first) = broken.first() {
        let file = first.file_name().unwrap_or_default().to_string_lossy();
        lock().problem(match broken.len() - 1 {
            0 => t!("Cannot read {file}", file),
            more => t!("Cannot read {file} and {more} more", file, more),
        });
    }
    if std::env::var_os("RFE_VERBOSE").is_some() {
        eprintln!("rfe: games: {all} files, {new} new, {again} looked at again, {gone} gone");
    }
    show(&known);
    Warm::new(dirs, Settings::new(dirs.settings.clone()).cache_limits()).clean();
    FINISHED.store(true, Relaxed);
    UNFINISHED.store(false, Relaxed);
}

/// Looks for BIOS files in archives that are not known to be games. Each version of one is only looked into once.
/// Returns whether any of them is no game after all.
fn look_for_bios(dirs: &Dirs, stage: &[PathBuf], closed: &[PathBuf], there: &There, known: &mut Known, server: &mut Option<Remote>, problem: &dyn Fn(String)) -> bool {
    use crate::bios::Archive;
    let before = crate::bios::archives(dirs);
    let warm = Warm::new(dirs, 0);
    let now: HashSet<&PathBuf> = there.iter().map(|f| &f.0).collect();
    let mut all = before.clone();
    all.retain(|p, _| now.contains(p) || !stage.iter().any(|f| p.starts_with(f)) || closed.iter().any(|c| p.starts_with(c)) || warm.is_kept(p));
    let mut changed = false;
    for (path, signature) in there.iter().filter(|f| is_archive(&f.0)) {
        let Some(seen) = known.get_mut(path) else { continue };
        if all.get(path).is_none_or(|a| a.signature != *signature) {
            if seen.exact && !crate::bios::sounds_like_one(path) {
                all.remove(path);
                continue;
            }
            let found = match server {
                Some(remote) => {
                    let Some((file, size)) = Address::of(path).and_then(|a| Some((a.path.clone(), remote.skeleton.items.get(&a.path)?.size))) else { continue };
                    crate::packed::list(path, size, &mut |from, len| {
                        let mut data = Vec::new();
                        remote.server.read(&file, from, len, &mut |b| { data.extend_from_slice(b); true })?;
                        Ok(data)
                    })
                }
                None => Ok(readers::archive_entries(path).map(|all| all.iter().map(|e| (e.name.clone(), e.size)).collect())),
            };
            match found {
                Ok(found) => drop(all.insert(path.clone(), Archive::of(signature, &found.unwrap_or_default()))),
                Err(e) if e.lost => {
                    problem(format!("{}: {e}", stage[0].display()));
                    break;
                }
                Err(e) => eprintln!("rfe: {}: {e}", path.display()),
            }
        }
        if all.get(path).is_some_and(|a| a.only) && seen.entry.take().is_some() {
            changed = true;
        }
    }
    if all != before {
        if let Err(e) = crate::bios::set_archives(dirs, &all) {
            problem(e);
        }
    }
    changed
}

/// Err: it could not be read. None: it is no game that rfe can start. With: was it recognised
/// by its contents, so that no other databases would know better? `part`: only its ends are there.
fn identify(checker: &Checker, path: &Path, part: bool) -> Result<Option<(Entry, bool)>, String> {
    let file = if readers::ext_of(&path.to_string_lossy()) == "m3u" { in_playlist(path).into_iter().next() } else { Some(path.to_path_buf()) };
    let Some(file) = file else { return Ok(None) };
    std::fs::File::open(&file).map_err(|e| e.to_string())?;
    // Other errors are about files that only look like games.
    let Ok(game) = (if part { checker.identify_part(&file) } else { checker.identify(&file) }) else { return Ok(None) };
    let Some(system) = game.system.id.clone().filter(|s| !cores::for_system(s).is_empty()) else { return Ok(None) };
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let title = game.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| names::title(&names::of_file(&stem)));
    let disc = game.tags.iter().find_map(|t| t.strip_prefix("Disc ")?.trim().parse().ok());
    let others = game.tags.iter().filter(|t| !t.starts_with("Disc ") && Some(t.as_str()) != game.region.as_deref() && !is_languages(t));
    let release: Vec<&str> = game.region.as_deref().into_iter().chain(others.map(String::as_str)).collect();
    // The series themselves; subseries are in the same list.
    let of_kind = |kind: &str| game.hub_links.iter().filter(|l| l.kind == kind).collect::<Vec<_>>();
    let mut series: Vec<String> = of_kind("Series").iter().map(|l| l.name.clone()).collect();
    if series.is_empty() {
        series.extend(game.metadata.get("franchise").and_then(Value::as_str).map(String::from));
    }
    let mut subseries: Vec<(String, String)> = of_kind("Subseries").iter().flat_map(|l| checker.hubs.series_of(l.id).into_iter().map(|s| (s, l.name.clone()))).collect();
    // One that the hubs do not have
    if title.contains("Luigi's Mansion") {
        subseries.push(("Mario".into(), "Luigi's Mansion".into()));
        if !series.iter().any(|s| s == "Mario") {
            series.push("Mario".into());
        }
    }
    let badges = game.hub_links.iter().filter(|l| ["Series", "Subseries", "License"].contains(&l.kind.as_str())).filter_map(|l| Some((l.name.clone(), l.badge.clone()?))).collect();
    let publisher = game.publishers.first().cloned().or_else(|| game.metadata.get("publisher")?.as_str().map(String::from)).filter(|p| !p.trim().is_empty());
    let art = checker.artwork(&game).into_iter().find(|a| a.0 == "boxart").map(|a| a.1.into_iter().map(|a| a.url).collect()).unwrap_or_default();
    let console = systems::name_of(&system);
    // A hack goes with its original.
    let original = game.based_on.as_deref().map(names::title);
    let date_in = |region: &str| date_of(checker, &title, &system, region).or_else(|| date_of(checker, original.as_deref()?, &system, region));
    let date = date_in("").or_else(|| printed_date(&system, &file));
    let (date, year) = (date, date_in(&release.join(", ")).map(|d| d.0));
    let launch = launch(&system);
    let locked = system == "3ds" && match readers::archive_entries(&file) {
        Some(all) => all.iter().filter(|e| ["3ds", "cci", "cxi", "cia"].contains(&readers::ext_of(&e.name).as_str())).any(|e| crate::cartridge::is_encrypted(&**e)),
        None => crate::cartridge::is_encrypted(&readers::FileSrc(file.clone())),
    };
    let entry = Entry {
        locked, chip: None, locked_on: None,
        path: path.into(), release: release.join(", "), year, disc, art, badges, system, sha1: game.sha1.clone(), original: original.as_deref().map(natural).unwrap_or_default(),
        tags: Tags { title: natural(&title), console: short(&console).into(), series, subseries, licenses: game.licenses.clone(), publisher, date, launch },
    };
    Ok(Some((entry, game.matched_bytes > 0)))
}

/// Systems of Sega's whose games say themselves when they were made
const DATED: [&str; 5] = ["megadrive", "segacd", "32x", "saturn", "dreamcast"];

/// What the game's own header says, for those that the databases have no date of
fn printed_date(system: &str, file: &Path) -> Option<Date> {
    use gamechecker::inspect;
    if !DATED.contains(&system) {
        return None;
    }
    let entries = readers::archive_entries(file);
    let fields = if inspect::is_disc(system) {
        let disc = match &entries {
            Some(all) => readers::open_archive_disc(all),
            None => readers::open_disc(file),
        };
        inspect::disc(system, &disc?)
    } else {
        match &entries {
            Some(all) => {
                let largest = all.iter().max_by_key(|e| e.size)?;
                inspect::rom(system, &readers::ext_of(&largest.name), &**largest, largest.size)
            }
            None => inspect::rom(system, &readers::ext_of(&file.to_string_lossy()), &readers::FileSrc(file.into()), file.metadata().ok()?.len()),
        }
    };
    let launch = launch(system).0;
    let found = fields.iter().filter(|f| ["Copyright and date", "Date"].contains(&f.name)).find_map(|f| date_in_text(&f.value));
    // Some have anything there.
    found.filter(|d| (launch..launch + 14).contains(&d.0))
}

/// "(C)SEGA 1994.OCT", "(C)T-45 1993.11" or "1995-11-22"
fn date_in_text(text: &str) -> Option<Date> {
    const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
    let parts: Vec<String> = text.to_uppercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()).map(String::from).collect();
    let at = parts.iter().position(|p| p.len() >= 4 && p.as_bytes()[..4].iter().all(u8::is_ascii_digit) && (p.starts_with("19") || p.starts_with("20")))?;
    let (year, rest) = parts[at].split_at(4);
    let month = if rest.is_empty() { parts.get(at + 1).map_or("", |p| p) } else { rest };
    let number = month.parse().ok().filter(|m| (1..=12).contains(m));
    let named = || MONTHS.iter().position(|m| month.starts_with(m)).map(|m| m as u8 + 1);
    Some((year.parse().ok()?, number.or_else(named).unwrap_or(13)))
}

/// When a game first came out for this system. `release`: in one of the regions that this begins with;
/// if it is empty, anywhere
fn date_of(checker: &Checker, title: &str, system: &str, release: &str) -> Option<Date> {
    let number = |r: &gamechecker::database::Record, key: &str| -> Option<u16> {
        let v = r.meta.get(key)?;
        v.as_u64().map(|n| n as u16).or_else(|| v.as_str()?.trim().parse().ok())
    };
    let dates = checker.db.by_title(title, system).into_iter().filter(|r| release.is_empty() || release.split(", ").any(|place| r.regions.iter().any(|region| region == place))).filter_map(|r| Some((number(&r, "releaseyear").filter(|y| *y > 1970)?, number(&r, "releasemonth").filter(|m| (1..=12).contains(m)).unwrap_or(13) as u8)));
    dates.min()
}

/// "En,Fr,De"
fn is_languages(tag: &str) -> bool {
    tag.split([',', '+', '-']).all(|l| matches!(l.trim().as_bytes(), [a, b] if a.is_ascii_uppercase() && b.is_ascii_lowercase()))
}

/// "Lion King, The" is how databases sort it.
fn natural(title: &str) -> String {
    for article in ["The", "A", "An", "Le", "La", "Les", "L'", "Die", "Der", "Das", "El", "Los"] {
        let marker = format!(", {article}");
        if let Some(at) = title.find(&marker) {
            let (first, rest) = (&title[..at], &title[at + marker.len()..]);
            if rest.is_empty() || rest.starts_with(" - ") || rest.starts_with(':') {
                return format!("{article}{}{first}{rest}", if article.ends_with('\'') { "" } else { " " });
            }
        }
    }
    title.into()
}

/// "Sega Mega Drive / Genesis" is long for a small picture.
fn short(console: &str) -> &str {
    console.split(" / ").next().unwrap_or(console).split(" (").next().unwrap_or(console)
}

/// "FinalFantasyVII_SCUS_94163_2.cue": what comes before the number at the end of a disc's name, and that
fn numbered(path: &Path) -> Option<(String, u32)> {
    if !readers::DISC_EXTS.contains(&readers::ext_of(&path.to_string_lossy()).as_str()) {
        return None;
    }
    let stem = path.file_stem()?.to_string_lossy().to_lowercase();
    let before = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = stem[before.len()..].parse().ok().filter(|n| (1..=9).contains(n))?;
    before.ends_with(|c: char| !c.is_alphanumeric()).then(|| (before.to_string(), number)).or_else(|| ["cd", "disc", "disk"].iter().any(|d| before.ends_with(d)).then(|| (before.to_string(), number)))
}

/// Only the first disc of a game: the others are not where it starts. No downloadable content either,
/// if its game is there.
fn tidy(mut entries: Vec<Entry>) -> Vec<Entry> {
    let key = |e: &Entry| (e.system.clone(), same_title(&e.tags.title), e.release.clone(), e.path.parent().map(PathBuf::from));
    // Files of one game that only differ in a number are its discs. What the databases say of them may be
    // wrong: some have the serial number of the first disc on all.
    let mut sets: HashMap<_, HashMap<u32, usize>> = HashMap::new();
    for (i, e) in entries.iter().enumerate().filter(|(_, e)| !e.tags.title.is_empty()) {
        if let Some((before, number)) = numbered(&e.path) {
            sets.entry((key(e), before)).or_default().insert(number, i);
        }
    }
    for (number, i) in sets.into_values().filter(|s| s.len() > 1).flatten() {
        entries[i].disc = Some(number);
    }
    let mut first: HashMap<_, u32> = HashMap::new();
    for e in &entries {
        if let Some(disc) = e.disc {
            first.entry(key(e)).and_modify(|d| *d = disc.min(*d)).or_insert(disc);
        }
    }
    let is_extra = |e: &Entry| e.release.split(", ").any(|p| p == "DLC");
    let games: HashSet<_> = entries.iter().filter(|e| !is_extra(e)).map(|e| (e.system.clone(), same_title(&e.tags.title))).collect();
    entries.retain(|e| !is_extra(e) || !games.contains(&(e.system.clone(), same_title(&e.tags.title))));
    entries.into_iter().filter(|e| e.disc.is_none_or(|d| first[&key(e)] == d)).collect()
}

/// What was found out about a file
struct Seen {
    /// Its size and time then
    signature: String,
    /// The stamp of those that were asked
    databases: String,
    /// It was recognised by its contents.
    exact: bool,
    /// Only its ends were looked at, as it is on a server.
    part: bool,
    /// Its date was looked for.
    dated: bool,
    /// Its hash was asked for, which earlier versions did not.
    hashed: bool,
    /// So was what it is a hack of.
    based: bool,
    /// So was whether it is encrypted.
    tried: bool,
    /// None: not a game
    entry: Option<Entry>,
}

type Known = HashMap<PathBuf, Seen>;

fn load(store: &Path) -> Known {
    let Some(all) = std::fs::read(store).ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok()) else { return Known::new() };
    if all["version"] != VERSION {
        return Known::new();
    }
    let strings = |v: &Value| v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect::<Vec<_>>();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let pairs = |v: &Value| v.as_array().into_iter().flatten().map(|s| (text(&s[0]), text(&s[1]))).collect::<Vec<_>>();
    all["files"].as_object().into_iter().flatten().map(|(path, file)| {
        let path = PathBuf::from(path);
        let g = &file["game"];
        let entry = g.is_object().then(|| Entry {
            chip: None, locked_on: None, path: path.clone(), system: text(&g["system"]), release: text(&g["release"]), year: g["year"].as_u64().map(|y| y as u16), disc: g["disc"].as_u64().map(|d| d as u32), art: strings(&g["art"]), badges: pairs(&g["badges"]), sha1: g["sha1"].as_str().map(String::from), original: text(&g["original"]), locked: g["locked"] == true,
            tags: Tags {
                title: text(&g["title"]), console: text(&g["console"]), series: strings(&g["series"]), licenses: strings(&g["licenses"]),
                publisher: g["publisher"].as_str().map(String::from),
                subseries: pairs(&g["subseries"]),
                date: g["date"][0].as_u64().zip(g["date"][1].as_u64()).map(|(y, m)| (y as u16, m as u8)),
                launch: launch(&text(&g["system"])),
            },
        });
        // Earlier versions did not keep what a hack is made from, but its picture is that of the original.
        // Nor did they find it for every hack that the databases list. Now `false` stands for having none.
        let based = !text(&g["release"]).contains("Hack") || g.get("original").is_some_and(|o| o != "");
        let entry = entry.map(|e| if based { e } else { Entry { original: e.art.first().map(|a| pictured(a)).filter(|t| same_title(t) != same_title(&e.tags.title)).unwrap_or_default(), ..e } });
        (path, Seen { signature: text(&file["signature"]), databases: text(&file["databases"]), exact: file["exact"] == true, part: file["part"] == true, dated: !g.is_object() || g.get("date").is_some() && g.get("year").is_some(), hashed: !g.is_object() || g.get("sha1").is_some(), based, tried: (g["system"] != "3ds" || g["locked"].is_boolean()) && !(g["date"].is_null() && DATED.iter().any(|s| g["system"] == *s)), entry })
    }).collect()
}

/// The title of the game that a picture of libretro's is of, by its address
fn pictured(address: &str) -> String {
    let name = address.rsplit('/').next().unwrap_or_default().as_bytes();
    let (mut plain, mut i) = (Vec::new(), 0);
    while i < name.len() {
        let code = name.get(i + 1..i + 3).filter(|_| name[i] == b'%').and_then(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok());
        plain.push(code.unwrap_or(name[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    natural(&names::title(String::from_utf8_lossy(&plain).trim_end_matches(".png")))
}

/// Is it a hack of which it is not known what it is made from?
fn is_alone(game: &Value) -> bool {
    game["original"] == "" && game["release"].as_str().is_some_and(|r| r.contains("Hack"))
}

/// Names that are not Unicode are looked at anew each time.
fn keep(store: &Path, known: &Known) -> Result<(), String> {
    let files: serde_json::Map<String, Value> = known.iter().filter_map(|(path, seen)| {
        let game = seen.entry.as_ref().map(|e| json!({
            "system": e.system, "release": e.release, "year": e.year, "disc": e.disc, "art": e.art, "badges": e.badges, "title": e.tags.title, "console": e.tags.console, "series": e.tags.series,
            "subseries": e.tags.subseries, "licenses": e.tags.licenses, "publisher": e.tags.publisher, "date": e.tags.date, "sha1": e.sha1, "original": e.original, "locked": e.locked,
        }));
        // Not yet looked for: that is seen by there being none.
        let game = game.map(|mut g| { if !seen.dated { g.as_object_mut().map(|g| g.remove("year")); }
            if !seen.hashed { g.as_object_mut().map(|g| g.remove("sha1")); }
            if !seen.tried || g["system"] != "3ds" { g.as_object_mut().map(|g| g.remove("locked")); }
            // `false`: it has none, not even in its header.
            if seen.tried && g["date"].is_null() && DATED.iter().any(|s| g["system"] == *s) { g["date"] = false.into(); }
            if is_alone(&g) { g["original"] = false.into(); }
            if !seen.based { g.as_object_mut().map(|g| g.remove("original")); }
            g
        });
        Some((path.to_str()?.to_string(), json!({ "signature": seen.signature, "databases": seen.databases, "exact": seen.exact, "part": seen.part, "game": game })))
    }).collect();
    let text = serde_json::to_vec(&json!({ "version": VERSION, "files": files })).unwrap_or_default();
    write_atomic(store, &text).map_err(|e| format!("{}: {e}", store.display()))
}

/// Pictures of the games' boxes, from libretro's collection. Dropping it stops the downloads.
pub struct Boxes {
    folder: PathBuf,
    wanted: Option<mpsc::Sender<(PathBuf, Vec<String>)>>,
    got: mpsc::Receiver<PathBuf>,
    asked: HashSet<PathBuf>,
}

/// No box is larger.
const LARGEST: u64 = 16 << 20;

/// The longest side of a picture that is stored: what a screen 1080 pixels high has room for
const SIDE: u32 = 400;

/// The same picture for the cache, a few times smaller: the originals are larger, and lossless.
fn shrink(original: Vec<u8>) -> Vec<u8> {
    let Ok(picture) = image::load_from_memory(&original) else { return original };
    let picture = if picture.width().max(picture.height()) > SIDE { picture.resize(SIDE, SIDE, image::imageops::FilterType::CatmullRom) } else { picture }.to_rgba8();
    let mut small = Vec::new();
    let written = if picture.pixels().all(|p| p[3] == 255) {
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut small, 88);
        image::DynamicImage::ImageRgba8(picture).to_rgb8().write_with_encoder(encoder)
    } else {
        picture.write_to(&mut std::io::Cursor::new(&mut small), image::ImageFormat::Png)
    };
    if written.is_ok() && small.len() < original.len() { small } else { original }
}

/// Earlier versions kept the originals, as .png.
fn shrink_all(folder: &Path) {
    for old in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "png")) {
        let Ok(original) = std::fs::read(&old) else { continue };
        if write_atomic(&old.with_extension(""), &shrink(original)).is_ok() {
            let _ = std::fs::remove_file(&old);
        }
    }
}

/// One from the cache; what it is shows only in its contents.
pub fn open_picture(file: &Path) -> Option<image::RgbaImage> {
    // It may just have been made smaller.
    let data = std::fs::read(file).or_else(|_| std::fs::read(file.with_extension(""))).ok()?;
    Some(image::load_from_memory(&data).ok()?.to_rgba8())
}

impl Boxes {
    /// Without `download` there are only those that were downloaded before.
    pub fn new(dirs: &Dirs, download: bool) -> Boxes {
        let folder = dirs.cache.join("boxes");
        let (wanted, jobs) = mpsc::channel::<(PathBuf, Vec<String>)>();
        let (done, got) = mpsc::channel();
        let old = folder.clone();
        std::thread::spawn(move || shrink_all(&old));
        if download {
            let jobs = Arc::new(Mutex::new(jobs));
            for _ in 0..3 {
                let (jobs, done, folder) = (jobs.clone(), done.clone(), folder.clone());
                std::thread::spawn(move || loop {
                    let job = jobs.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok((file, urls)) = job else { return };
                    match urls.iter().find_map(|u| fetch(u).transpose()) {
                        // An empty file: there is none.
                        result @ (None | Some(Ok(_))) => {
                            let picture = result.and_then(Result::ok).map(shrink).unwrap_or_default();
                            let written = std::fs::create_dir_all(&folder).and_then(|()| write_atomic(&file, &picture));
                            if written.is_ok() && !picture.is_empty() && done.send(file).is_err() {
                                return;
                            }
                        }
                        Some(Err(e)) => eprintln!("rfe: no box: {e}"),
                    }
                });
            }
        }
        Boxes { folder, wanted: download.then_some(wanted), got, asked: HashSet::new() }
    }

    /// The picture's file, if it is there. If not it is asked for.
    pub fn of(&mut self, entry: &Entry) -> Option<PathBuf> {
        self.picture(&entry.art)
    }

    /// The same for one that may be at any of these addresses
    pub fn picture(&mut self, urls: &[String]) -> Option<PathBuf> {
        let file = self.folder.join(format!("{:08x}", crc32fast::hash(urls.first()?.as_bytes())));
        let there = [file.clone(), file.with_extension("png")].into_iter().find_map(|f| Some((f.metadata().ok()?.len(), f)));
        match there.ok_or(()) {
            Ok((size, file)) => (size > 0).then_some(file),
            Err(_) => {
                if let Some(wanted) = self.wanted.as_ref().filter(|_| self.asked.insert(file.clone())) {
                    let _ = wanted.send((file, urls.to_vec()));
                }
                None
            }
        }
    }

    /// Has any come since the last call?
    pub fn news(&self) -> bool {
        self.got.try_iter().count() > 0
    }
}

/// The picture at this address, if it was downloaded before
pub fn picture_there(folder: &Path, url: &str) -> Option<PathBuf> {
    let file = folder.join(format!("{:08x}", crc32fast::hash(url.as_bytes())));
    file.metadata().is_ok_and(|m| m.len() > 0).then_some(file)
}

/// The same, but it is downloaded if need be, which takes its time.
pub fn picture_now(folder: &Path, url: &str) -> Option<PathBuf> {
    let file = folder.join(format!("{:08x}", crc32fast::hash(url.as_bytes())));
    if let Ok(there) = file.metadata() {
        return (there.len() > 0).then_some(file);
    }
    let picture = fetch(url).map_err(|e| eprintln!("rfe: no picture: {e}")).ok()?.map(shrink).unwrap_or_default();
    std::fs::create_dir_all(folder).and_then(|()| write_atomic(&file, &picture)).ok()?;
    (!picture.is_empty()).then_some(file)
}

/// Ok(None): there is no such picture.
fn fetch(url: &str) -> Result<Option<Vec<u8>>, String> {
    let mut url = url.to_string();
    for _ in 0..3 {
        let (status, body) = gamechecker::web::get_prefix(&url, LARGEST).map_err(|e| e.to_string())?;
        match status {
            200 if body.starts_with(b"\x89PNG") => return Ok(Some(body)),
            // A link within the collection comes as the name of the other file.
            200 if body.len() < 1024 => {
                let name = String::from_utf8_lossy(&body).trim().to_string();
                let folder = url.rsplit_once('/').map_or("", |u| u.0);
                if !name.ends_with(".png") || name.contains('/') {
                    return Ok(None);
                }
                url = format!("{folder}/{}", gamechecker::art::quote(&name));
            }
            200 | 404 => return Ok(None),
            status => return Err(format!("{url}: HTTP {status}")),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(root: &Path) -> Dirs {
        let p = |name: &str| root.join(name);
        Dirs {
            cores: p("cores"), system: p("system"), saves: p("saves"), secrets: p("secrets"), layouts: p("layouts"), mappings: p("mappings"),
            settings: p("settings"), states: p("states"), shaders: p("shaders"), cache: p("cache"), kept: p("kept"), hacks: p("patches"), manuals: p("manuals"),
        }
    }

    /// BIOS files in archives, on this computer and as if on a server
    #[test]
    fn bios_in_archives() {
        use crate::packed::tests::{noise, seven, zip};
        let (root, dirs) = crate::warm::tests::dirs("packed-bios");
        let settings = Settings::new(dirs.settings.clone());
        let (near, far) = (root.join("near"), root.join("far"));
        let address = PathBuf::from(format!("file://{}", far.display()));
        let data: Vec<Vec<u8>> = (1..5).map(|n| noise(524288, n)).collect();
        let mut game = b"NES\x1a\x02\x01\0\0\0\0\0\0\0\0\0\0".to_vec();
        game.extend(noise(40960, 9));
        let write = |path: PathBuf, data: &[u8]| { std::fs::create_dir_all(path.parent().unwrap()).unwrap(); std::fs::write(path, data).unwrap() };
        write(near.join("My BIOS.zip"), &zip(&[("PSX/scph5500.bin", &data[0]), ("PSX/scph1001.bin", &data[3]), ("read me.txt", b"x")]));
        // A game that has one with it stays a game.
        write(near.join("Some Game.zip"), &zip(&[("Some Game.nes", &game), ("gba_bios.bin", &noise(16384, 5))]));
        write(far.join("psx/scph5502.7z"), &seven(&[("scph5502.bin", &data[1]), ("scph5501.bin", &data[2])], true));
        write(far.join("psx/z/scph5501.bin"), &data[2]);
        write(far.join("nes/Other Game.zip"), &zip(&[("Other Game.nes", &game[..40000])]));
        write(far.join("nes/z/Other Game.nes"), &game[..40000]);
        for folder in [&near, &address] {
            settings.set_folder(folder.to_str().unwrap(), true).unwrap();
        }
        let mut kept = Vec::new();
        for again in [false, true] {
            let found = wait(&Library::search(dirs.clone(), vec![near.clone(), address.clone()], Scan::Asked));
            let mut names: Vec<String> = found.iter().map(|e| e.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
            names.sort();
            assert_eq!(names, ["Other Game.nes", "Other Game.zip", "Some Game.zip"], "{again}");
            // The one that is not packed
            let (games, _) = merged(found, &HashSet::new());
            assert!(games.iter().any(|g| g.path == address.join("nes/z/Other Game.nes")) && games.len() == 2);
            kept.push(crate::bios::archives(&dirs));
        }
        assert_eq!(kept[0], kept[1]);
        let all = crate::bios::all(&dirs, &settings);
        assert_eq!(all.iter().filter(|f| f.system == "psx").map(|f| (f.place.as_str(), f.inside.as_deref())).collect::<Vec<_>>(),
            [("scph5500.bin", Some("PSX/scph5500.bin")), ("scph5501.bin", Some("scph5501.bin")), ("scph5501.bin", None), ("scph5502.bin", Some("scph5502.bin"))]);
        let wanted = crate::bios::wanted(&dirs, &settings, cores::bios("swanstation", "psx", Path::new("a.cue")), "psx");
        assert_eq!(wanted.iter().filter(|f| f.place == "scph5501.bin").map(|f| &f.path).collect::<Vec<_>>(), [&address.join("psx/z/scph5501.bin")]);
        let copies = Warm::new(&dirs, 1_000_000_000);
        for file in &wanted {
            let copy = crate::bios::copy_of(&dirs, file).or_else(|| {
                let address = Address::of(&file.path)?;
                let known = known_of(&dirs, &file.path);
                crate::warm::bring(&dirs, 1_000_000_000.into(), &address, &known, &Default::default(), &mut || remote::connect(&address, &Secrets { path: dirs.secrets.clone() }, &settings, None)).ok()??.into_iter().next()
            });
            crate::bios::place(&dirs, file, &copy.unwrap()).unwrap();
        }
        for (name, data) in [("scph5500.bin", &data[0]), ("scph5502.bin", &data[1]), ("scph5501.bin", &data[2])] {
            assert!(std::fs::read(dirs.system.join(name)).is_ok_and(|d| d == *data), "{name}");
        }
        drop(copies);
        // An archive that is gone
        std::fs::remove_file(near.join("My BIOS.zip")).unwrap();
        wait(&Library::search(dirs.clone(), vec![near.clone(), address.clone()], Scan::Asked));
        assert!(!crate::bios::all(&dirs, &settings).iter().any(|f| f.place == "scph5500.bin"));
        std::fs::remove_dir_all(root).unwrap();
    }

    fn wait(library: &Library) -> Vec<Entry> {
        while library.progress().is_some() {
            std::thread::sleep(Duration::from_millis(10));
        }
        library.news(&mut 0).unwrap_or_default()
    }

    #[test]
    fn dates_in_headers() {
        for (text, date) in [
            ("(C)SEGA 1994.OCT", Some((1994, 10))), ("(C)T-45 1993.11", Some((1993, 11))), ("1995-11-22", Some((1995, 11))), ("(C)T-45  1995JUL", Some((1995, 7))),
            ("(C)ACLD 1991", Some((1991, 13))), ("(C)SEGA", None), ("", None),
        ] {
            assert_eq!(date_in_text(text), date, "{text}");
        }
    }

    #[test]
    fn copies() {
        let game = |path: &str, title: &str, release: &str, sha1: &str| Entry {
            path: path.into(), system: "snes".into(), release: release.into(), sha1: Some(sha1.to_string()).filter(|s| !s.is_empty()), tags: Tags { title: title.into(), ..Default::default() }, ..Default::default()
        };
        let all = vec![game("/b/x/A.sfc", "A", "USA", "0123456789"), game("/b/B.sfc", "B", "USA", ""), game("/a/x/A.sfc", "a", "USA", ""), game("/a/A.sfc", "A", "Japan", ""), game("/a/A (USA).smc", "A", "USA", "")];
        let (games, copies) = merged(all.clone(), &HashSet::new());
        assert_eq!(games.iter().map(|g| g.path.to_str().unwrap()).collect::<Vec<_>>(), ["/a/A (USA).smc", "/b/B.sfc", "/a/A.sfc"]);
        // As much of the folders as is needed
        assert_eq!((copies.len(), file_names(&copies[&games[0].path])), (1, vec!["A (USA).smc".into(), "a/x/A.sfc".into(), "b/x/A.sfc (01234567)".into()]));
        let (games, copies) = merged(all, &["/b/x/A.sfc".into()].into());
        assert!(games[0].path == Path::new("/b/x/A.sfc") && copies[&games[0].path].len() == 3);
    }

    #[test]
    fn the_same_data() {
        let game = |path: &str, sha1: &str| Entry { path: path.into(), system: "snes".into(), sha1: Some(sha1.to_string()).filter(|s| !s.is_empty()), tags: Tags { title: "A".into(), ..Default::default() }, ..Default::default() };
        let all = vec![game("sftp://x/A.sfc", "AB"), game("/z/A.sfc", "ab"), game("/z/B.sfc", "cd"), game("/z/C.sfc", ""), game("/z/D.sfc", "")];
        let paths = |picked: &str| {
            let (games, copies) = merged(all.clone(), &[picked.into()].into());
            (games[0].path.to_string_lossy().into_owned(), copies[&games[0].path].iter().map(|e| e.path.to_string_lossy().into_owned()).collect::<Vec<_>>())
        };
        // Files whose data is not known are not the same.
        let (one, mut kept) = paths("");
        assert!(kept.contains(&one));
        kept.sort();
        assert_eq!(kept, ["/z/A.sfc", "/z/B.sfc", "/z/C.sfc", "/z/D.sfc"]);
        // The other one was picked.
        assert_eq!((paths("sftp://x/A.sfc").0.as_str(), paths("/z/B.sfc").0.as_str()), ("/z/A.sfc", "/z/B.sfc"));
        // Nothing is left to choose from.
        let (games, copies) = merged(all[..2].to_vec(), &HashSet::new());
        assert_eq!((games.len(), copies.len()), (1, 0));
    }

    #[test]
    fn titles_written_differently() {
        let entry = |path: &str, title: &str| Entry { path: path.into(), system: "gb".into(), release: "World".into(), tags: Tags { title: title.into(), ..Default::default() }, ..Default::default() };
        let all = vec![entry("/a", "Metroid II - Return of Samus"), entry("/b", "Metroid II: Return of Samus"), entry("/c", "Metroid"), entry("/d", "ポケモン 赤"), entry("/e", "ポケモン 緑"), entry("/f", "Pokémon Red"), entry("/g", "Mega Man 2"), entry("/h", "Mega Man 3")];
        let (games, copies) = merged(all, &HashSet::new());
        assert_eq!((games.len(), copies.len(), copies[Path::new("/a")].len()), (7, 1, 2));
    }

    #[test]
    fn originals_by_picture() {
        let of = |name: &str| pictured(&format!("https://x.example/Named_Boxarts/{name}.png"));
        assert_eq!(of("Super%20Metroid%20%28Japan%2C%20USA%29%20%28En%2CJa%29"), "Super Metroid");
        assert_eq!(of("Super%20Mario%20Land%202%20DX%20%5BHack%20by%20toruzz%5D"), "Super Mario Land 2 DX");
        assert_eq!((of("Legend%20of%20Zelda%2C%20The%20%28USA%29"), of("100%")), ("The Legend of Zelda".into(), "100%".into()));
        let store = std::env::temp_dir().join(format!("rfe-library-{}.json", std::process::id()));
        let game = |more: Value| { let mut g = json!({"system": "snes", "title": "Rotation", "release": "USA, Hack", "art": ["x/Super%20Metroid%20%28USA%29.png"]}); g.as_object_mut().unwrap().extend(more.as_object().unwrap().clone()); json!({"signature": "1", "game": g}) };
        std::fs::write(&store, json!({"version": VERSION, "files": {"/a": game(json!({})), "/b": game(json!({"original": ""})), "/c": game(json!({"release": "USA"})), "/d": game(json!({"original": false}))}}).to_string()).unwrap();
        let known = load(&store);
        let _ = std::fs::remove_file(&store);
        let original = |p: &str| { let k = &known[Path::new(p)]; (k.based, k.entry.as_ref().unwrap().original.clone()) };
        assert_eq!([original("/a"), original("/b"), original("/c"), original("/d")], [(false, "Super Metroid".into()), (false, "Super Metroid".into()), (true, String::new()), (true, String::new())]);
        // One that was looked at again, and still has none, is left alone from then on.
        let mut known = known;
        known.values_mut().for_each(|k| { k.based = true; k.entry.as_mut().unwrap().original.clear(); });
        keep(&store, &known).unwrap();
        assert!(load(&store).values().all(|k| k.based && k.entry.as_ref().unwrap().original.is_empty()));
        let _ = std::fs::remove_file(&store);
    }

    #[test]
    fn hacks_go_with_their_original() {
        let game = |path: &str, title: &str, release: &str, original: &str| Entry {
            path: path.into(), system: "snes".into(), release: release.into(), original: original.into(), tags: Tags { title: title.into(), ..Default::default() }, ..Default::default()
        };
        let all = vec![
            game("/a.sfc", "V", "USA, Hack", "Super Metroid"), game("/b.sfc", "Super Metroid", "Europe", ""), game("/c.sfc", "Super Metroid", "USA", ""),
            game("/d.sfc", "Rotation", "USA, Hack", "Super Metroid"), game("/e.sfc", "X", "USA, Hack", "Not Here"), game("/f.sfc", "Y", "Hack", "Not Here"),
        ];
        let (games, copies) = merged(all.clone(), &["/a.sfc".into()].into());
        // The one that was picked stands for the game, by the game's name.
        assert_eq!(games.iter().map(|g| (g.path.to_str().unwrap(), g.tags.title.as_str())).collect::<Vec<_>>(), [("/b.sfc", "Super Metroid"), ("/a.sfc", "Super Metroid"), ("/e.sfc", "X")]);
        assert_eq!(copies[Path::new("/a.sfc")].iter().map(|e| e.path.to_str().unwrap()).collect::<Vec<_>>(), ["/c.sfc", "/a.sfc", "/d.sfc"]);
        assert_eq!(copies[Path::new("/e.sfc")].len(), 2);
        assert_eq!(merged(all, &HashSet::new()).0[1].path, Path::new("/c.sfc"));
    }

    #[test]
    fn a_glance_stops_nothing() {
        let library = Library { found: Default::default(), stop: Default::default() };
        let glance = library.glance();
        assert!(glance.is_running() && !glance.is_complete());
        drop(glance);
        assert!(!library.stop.load(Relaxed));
        library.found.lock().unwrap().finished = true;
        assert!(library.is_complete());
    }

    #[test]
    fn progress_of_all() {
        let mut f = Found { stage: (0, 2), listing: true, ..Default::default() };
        let mut parts = Vec::new();
        for (stage, listing, listed, before, done, total) in [(0, true, 0.0, (0, 0), 0, 0), (0, true, 0.5, (0, 0), 0, 0), (0, false, 0.5, (0, 0), 0, 4), (0, false, 0.5, (0, 0), 3, 4), (1, true, 0.0, (4, 4), 4, 4), (1, false, 1.0, (4, 4), 5, 6), (1, false, 1.0, (4, 4), 6, 6)] {
            (f.stage.0, f.listing, f.listed, f.before, f.done, f.total) = (stage, listing, listed, before, done, total);
            parts.push((f.progress().part * 1000.0).round() / 1000.0);
        }
        assert_eq!(parts, [0.0, 0.025, 0.025, 0.381, 0.5, 0.775, 1.0]);
        // Nothing new: that stage is over once it was listed.
        assert_eq!(Found { stage: (0, 1), listed: 1.0, ..Default::default() }.progress().part, 1.0);
    }

    #[test]
    fn says_which_folders() {
        let folder = std::env::temp_dir().join(format!("rfe-visits-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("NES/Hacks")).unwrap();
        let found = Mutex::new(Found { stage: (0, 1), listing: true, ..Default::default() });
        walk(&[folder.clone()], &|v| found.lock().unwrap().visit(v));
        let mut found = found.into_inner().unwrap();
        assert_eq!(found.log, ["NES/", "NES/Hacks/"]);
        assert_eq!(found.progress().text(), "Scanning directory 3 of 3 discovered");
        found.visit(Visit::Closed("/g/x", &Failure { lost: false, text: "denied".into() }));
        assert_eq!(found.log.back().unwrap(), "! /g/x: denied");
        found.listing = false;
        found.total = 3;
        assert_eq!(found.progress().text(), "Scanning file 1 of 3");
        assert_eq!(end_of(&format!("/a/{}", "é".repeat(60))).chars().count(), 48);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn small_pictures() {
        let folder = std::env::temp_dir().join(format!("rfe-boxes-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let picture = |alpha: u8| image::RgbaImage::from_fn(500, 700, |x, y| image::Rgba([(x * y % 251) as u8, (x / 2) as u8, (y / 3) as u8, if x < 9 { alpha } else { 255 }]));
        picture(255).save(folder.join("1.png")).unwrap();
        picture(0).save(folder.join("2.png")).unwrap();
        std::fs::write(folder.join("3.png"), "").unwrap();
        let size = |name: &str| folder.join(name).metadata().unwrap().len();
        let before = size("1.png") + size("2.png");
        shrink_all(&folder);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
        assert!(size("1") + size("2") < before / 2 && size("3") == 0);
        assert!(std::fs::read(folder.join("1")).unwrap().starts_with(&[0xFF, 0xD8]));
        let clear = open_picture(&folder.join("2")).unwrap();
        assert_eq!((clear.dimensions(), clear.get_pixel(1, 9)[3]), ((286, 400), 0));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn finding() {
        let root = std::env::temp_dir().join(format!("rfe-library-{}", std::process::id()));
        let games = root.join("games");
        std::fs::create_dir_all(games.join("deeper")).unwrap();
        let mut nes = b"NES\x1a\x10\x10\x40\0\0\0\0\0\0\0\0\0".to_vec();
        nes.resize(16 + 0x60000, 0xA5);
        std::fs::write(games.join("deeper/Super Mario Bros. 3 (USA).nes"), &nes).unwrap();
        nes[100] = 0;
        std::fs::write(games.join("My Own Game (World).nes"), &nes).unwrap();
        std::fs::write(games.join("notes.txt"), "not a game").unwrap();
        std::fs::write(games.join("film.mkv"), "not one either").unwrap();
        let search = |scan| Library::search(dirs(&root), vec![games.clone()], scan);
        let library = search(Scan::Quiet);
        let first = wait(&library);
        assert!(library.is_live(), "the first time there is nothing else to show");
        assert_eq!(first.iter().map(|e| (e.tags.title.as_str(), e.system.as_str())).collect::<Vec<_>>(), [("My Own Game", "nes"), ("Super Mario Bros. 3", "nes")]);
        assert!(first[1].tags.series.contains(&"Mario".to_string()) && first[1].release == "USA" && first[1].art[0].ends_with(".png"), "{:?}", first[1]);
        // Then everything is known: a wrong entry stays, unless other databases might know better.
        let store = root.join("cache/library.json");
        let change = |exact, databases: Option<&str>| {
            let mut known = load(&store);
            assert_eq!(known.len(), 2);
            let mario = known.get_mut(&first[1].path).unwrap();
            mario.entry.as_mut().unwrap().tags.title = "Changed".into();
            (mario.exact, mario.databases) = (exact, databases.map_or(mario.databases.clone(), String::from));
            keep(&store, &known).unwrap();
        };
        for (exact, databases, title) in [(false, None, "Changed"), (true, Some("others"), "Changed"), (false, Some("others"), "Super Mario Bros. 3")] {
            change(exact, databases);
            let library = search(Scan::Quiet);
            assert_eq!(wait(&library)[1].tags.title, title);
            assert!(!library.is_live() && library.problems().is_empty());
        }
        // A file that is gone, first without looking
        std::fs::remove_file(games.join("My Own Game (World).nes")).unwrap();
        assert_eq!(wait(&search(Scan::Never)).len(), 2);
        assert_eq!((wait(&search(Scan::Quiet)), load(&store).len()), (first[1..].to_vec(), 1));
        // A disk that is not connected
        std::fs::rename(&games, root.join("elsewhere")).unwrap();
        let library = search(Scan::Quiet);
        assert_eq!((wait(&library).len(), library.problems().len(), load(&store).len()), (0, 1, 1));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn discs() {
        let entry = |name: &str, disc| Entry { path: format!("/g/{name}").into(), disc, tags: Tags { title: "FF7".into(), ..Default::default() }, ..Default::default() };
        let all = tidy(vec![entry("1", Some(1)), entry("2", Some(2)), entry("other", None)]);
        assert_eq!(all.iter().map(|e| e.path.to_str().unwrap()).collect::<Vec<_>>(), ["/g/1", "/g/other"]);
        // As they are on a server: the serial number of the first disc is on all of the second set.
        let game = |name: &str, disc, title: &str, release: &str| Entry { release: release.into(), tags: Tags { title: title.into(), ..Default::default() }, ..entry(name, disc) };
        let all = tidy(vec![
            game("A_SCUS_94163_1.cue", Some(3), "FF7", "USA"), game("A_SCUS_94163_2.cue", None, "FF7", "USA"), game("A_SCUS_94163_3.cue", None, "FF7", "USA"), game("FF7.m3u", Some(1), "FF7", "USA"),
            game("Tekken 2.cue", None, "Tekken 2", "USA"), game("Tekken 3.cue", None, "Tekken 3", "USA"),
            game("Mega Man 9.wad", None, "Mega Man 9", "USA, WiiWare"), game("Mega Man 9 (DLC).wad", None, "Mega Man 9", "USA, WiiWare, DLC"), game("Alone (DLC).wad", None, "Alone", "DLC"),
        ]);
        let names = |all: &[Entry]| all.iter().map(|e| e.path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names(&all), ["A_SCUS_94163_1.cue", "FF7.m3u", "Tekken 2.cue", "Tekken 3.cue", "Mega Man 9.wad", "Alone (DLC).wad"]);
        let (games, copies) = merged(all, &HashSet::new());
        assert_eq!((names(&games), copies.len()), (["FF7.m3u", "Tekken 2.cue", "Tekken 3.cue", "Mega Man 9.wad", "Alone (DLC).wad"].map(String::from).to_vec(), 1));
    }

    #[test]
    fn titles() {
        assert_eq!(natural("Lion King, The"), "The Lion King");
        assert_eq!(natural("Legend of Zelda, The - A Link to the Past"), "The Legend of Zelda - A Link to the Past");
        assert_eq!(natural("Me, Theo"), "Me, Theo");
        assert!(is_languages("En,Fr,De") && !is_languages("USA") && !is_languages("Rev 1"));
        assert_eq!(short("Sega Mega Drive / Genesis"), "Sega Mega Drive");
    }
}
