//! Big picture mode's main screen (`home`) and its settings: how they are worked.
use crate::webpad::{self, Hostname};
use crate::disk;
use crate::netplay::identity;
use crate::look;
use crate::remote;
use crate::library::{edited, file_names, standing_for, merged, Copies};
use crate::warm::{Whereabouts, Warm, MIB};
use super::achievements::Ra;
use super::game_page::{Done, Download, What};
use super::*;
use crate::home::{Inserted, Corner, Home, Keys, Outcome};
use crate::library::{Boxes, Entry, Library, Scan};
use crate::tree::{self, Node, Tags};


/// The pages of the settings that are just lists
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Group {
    Main,
    Library,
    Cache,
    Netplay,
    Interface,
    Emulation,
    DualScreen,
    Colours,
    Sounds,
    /// What opens the suspend menu
    Pause,
    RetroAchievements,
    /// Keys to other sites
    Integrations,
    /// What only needs a key: a number in `keys`
    Service(usize),
    Web,
    /// Newer versions of rfe
    Updates,
}

/// Their names in `secrets`, what they are called, what for and where from
fn keys() -> [(&'static str, &'static str, &'static str, &'static str); 3] {
    [
        (RETROACHIEVEMENTS, "RetroAchievements", t!("Series and badges"), t!("From retroachievements.org/settings")),
        (ROMHACK_PLAZA, "Romhack Plaza", t!("Hack downloads"), t!("romhackplaza.org > Settings > API Keys")),
        (SCREENSCRAPER, "ScreenScraper", t!("Manual downloads"), t!("Developer ID and password. Format: id:password")),
    ]
}

impl Group {
    /// Where the key for hacks is entered
    pub(super) const PLAZA: Group = Group::Service(1);

    fn name(self) -> &'static str {
        match self {
            Group::Main => "",
            Group::Library => t!("Library"),
            Group::Cache => t!("Server cache"),
            Group::Netplay => t!("Netplay"),
            Group::Interface => t!("User Interface"),
            Group::Emulation => t!("Emulation"),
            Group::DualScreen => t!("Dual Screen"),
            Group::Colours => t!("Colours"),
            Group::Sounds => t!("Sounds"),
            Group::Pause => t!("Suspend Menu"),
            Group::RetroAchievements => "RetroAchievements",
            Group::Integrations => t!("Integrations"),
            Group::Service(i) => keys()[i].1,
            Group::Web => t!("HTTP Gamepad"),
            Group::Updates => t!("Updates"),
        }
    }

    /// The page that it is opened from
    fn parent(self) -> Group {
        match self {
            Group::Cache => Group::Library,
            Group::DualScreen => Group::Emulation,
            Group::Colours | Group::Sounds | Group::Pause => Group::Interface,
            Group::RetroAchievements | Group::Service(_) => Group::Integrations,
            _ => Group::Main,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Setting {
    Open(Group),
    Folders,
    Bios,
    Disk,
    Boxes,
    Rescan,
    ScanAtStart,
    ShowScan,
    ShowFps,
    MaskPopping,
    Confirm,
    DeadZone,
    /// A number in `dual_lines`
    /// A system with several screens, and a line of `dual_lines`
    Dual(&'static str, usize),
    /// How much room copies of games from servers may take
    Cache,
    Reserve,
    Small,
    /// A number in `look::PARTS`
    Colour(usize),
    /// A number in `look::SOUNDS`
    Sound(usize),
    Hold,
    Guide,
    Grips,
    Focus,
    Unplug,
    RetroAchievements(Ra),
    /// A number in `keys`
    Key(usize),
    Web(Web),
    Username,
    OwnColour,
    Stress,
    Dns,
    /// Only on Android
    #[cfg(target_os = "android")]
    Orientation,
    #[cfg(target_os = "android")]
    InstallUpdates,
    CheckUpdates,
    LookForUpdate,
    DiscardUpdate,
    Exit,
}

/// About the HTTP gamepad
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Web {
    On,
    Port,
    Host,
    Display,
    Scale,
    Rate,
}

/// Those that can also be set during a game: name, value, and what is said of it
pub(super) fn web_line(now: &webpad::Config, what: Web) -> (&'static str, String, &'static str) {
    match what {
        Web::On => (t!("HTTP gamepad"), on_off(now.on), t!("A page for browsers in the network, found with the QR code in the gamepad setup")),
        Web::Port => (t!("Port"), now.port.to_string(), t!("Where this device waits for browsers")),
        Web::Host => (t!("Hostname"), now.shown_host(), ""),
        Web::Display => (t!("Connection display"), now.display.name().into(), t!("In the gamepad setup")),
        Web::Scale => (t!("Stream scale"), webpad::scale_name(now.scale), t!("Size of the game's picture on the page, compared to the core's")),
        Web::Rate => (t!("Stream frame rate"), now.rate.name(), t!("How many of the game's frames are skipped")),
    }
}

struct Line {
    setting: Setting,
    name: String,
    /// "...": there is a page behind it
    value: String,
    note: String,
    swatch: Option<usize>,
    level: Option<u32>,
    mark: bool,
    /// For CSS
    colour: Option<String>,
    /// Shown after the value: does it work?
    works: Option<bool>,
}

enum Shown {
    List(Group),
    /// What the HTTP gamepad's address has for this device
    Hosts,
    Folders,
    /// Choosing one: where the user is looking
    Browse(PathBuf),
    /// Android does not let rfe read this one yet.
    #[cfg(target_os = "android")]
    Allow(PathBuf),
    /// This one is to be taken from the list.
    Remove(PathBuf),
    /// BIOS files in the games folders
    Bios,
    Disk,
    /// The games in the cache, or those that are kept
    Copies(bool),
    /// What to do with this one
    Copy(bool, usize),
    /// Save data or manuals
    Own(disk::Kind),
    /// One of these
    OwnOne(disk::Kind, usize),
    /// Is it to be deleted?
    OwnGone(disk::Kind, usize),
}

/// What there is to choose from: in GiB, and in MiB
const CACHES: [f64; 10] = [0.0, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0];
const RESERVES: [f64; 8] = [0.0, 64.0, 128.0, 256.0, 512.0, 1024.0, 2048.0, 4096.0];
const SMALLS: [f64; 8] = [0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0];
/// In seconds; 0: off
const HOLDS: [f64; 5] = [0.0, 1.0, 2.0, 3.0, 5.0];
/// In percent
const DEAD_ZONES: [f64; 9] = [15.0, 25.0, 35.0, 45.0, 55.0, 65.0, 75.0, 85.0, 95.0];
const VOLUMES: [f64; 11] = [0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0];

/// The next one after `now`, up or down as far as they go. `up` is None: once around
fn step(all: &[f64], now: f64, up: Option<bool>) -> f64 {
    let above = all.iter().copied().find(|v| *v > now);
    match up {
        Some(false) => all.iter().copied().rev().find(|v| *v < now).unwrap_or(all[0].min(now)),
        Some(true) => above.unwrap_or(now),
        None => above.unwrap_or(all[0]),
    }
}

/// In the unit that suits it
fn size_text(mib: f64) -> String {
    match mib {
        m if m > 0.0 && m < 1.0 => format!("{} KiB", (m * 1024.0).round()),
        m if m >= 1024.0 => format!("{} GiB", (m / 1024.0 * 100.0).round() / 100.0),
        m => format!("{m} MiB"),
    }
}

fn on_off(on: bool) -> String {
    if on { t!("On") } else { t!("Off") }.into()
}

/// Tells the desktop window what is in a category.
/// `parts`: the games that there is only a part of. `old`: those with a newer version
fn send_games(node: &Node, games: &[Entry], copies: &Copies, depth: c_int, parent: &str, warm: &Warm, [wanted, parts, old]: [&HashSet<PathBuf>; 3]) {
    for child in &node.children {
        // One with several files is a folder with these.
        if let tree::Kind::Game(i) = child.kind {
            if let Some(files) = copies.get(&games[i].path) {
                let (e, none) = (&games[i], c(""));
                let id = format!("{parent}\u{1f}{}\u{1f}", e.path.display());
                let details = [e.tags.console.clone(), e.released(), e.tags.publisher.clone().unwrap_or_default()].map(|d| c(&d));
                unsafe { rfq_library_add(depth, c(&child.name).as_ptr(), c(&id).as_ptr(), none.as_ptr(), details[0].as_ptr(), details[1].as_ptr(), details[2].as_ptr(), Whereabouts::Own as c_int, 0) };
                let children = file_names(files).into_iter().enumerate().map(|(i, name)| Node { kind: tree::Kind::Game(i), name, children: Vec::new() }).collect();
                send_games(&Node { kind: child.kind, name: String::new(), children }, files, &Copies::new(), depth + 1, &id, warm, [wanted, parts, old]);
                continue;
            }
        }
        let (id, path, details) = match child.kind {
            tree::Kind::Game(i) => {
                let e = &games[i];
                (format!("{parent}\u{1f}{}", e.path.display()), c_path(&e.path), [e.tags.console.clone(), e.released(), e.tags.publisher.clone().unwrap_or_default()])
            }
            kind => (format!("{parent}\u{1f}{kind:?} {}", child.name), CString::default(), Default::default()),
        };
        let details = details.map(|d| c(&d));
        let place = if let tree::Kind::Game(i) = child.kind { warm.whereabouts(&games[i].path) } else { Whereabouts::Own };
        let keeps = matches!(child.kind, tree::Kind::Game(i) if warm.is_kept(&games[i].path) || wanted.contains(&games[i].path));
        // Bits that qt.cpp knows
        let can = keeps as c_int | match child.kind {
            tree::Kind::Game(i) => (crate::inspect::has_contents(&games[i].system, &games[i].path) as c_int) << 1 | (crate::achievements::covers(&games[i].system) as c_int) << 2
                | ((matches!(place, Whereabouts::Cached | Whereabouts::Kept) || parts.contains(&games[i].path)) as c_int) << 3 | (old.contains(&games[i].path) as c_int) << 4,
            _ => 0,
        };
        unsafe { rfq_library_add(depth, c(&child.name).as_ptr(), c(&id).as_ptr(), path.as_ptr(), details[0].as_ptr(), details[1].as_ptr(), details[2].as_ptr(), place as c_int, can) };
        send_games(child, games, copies, depth + 1, &id, warm, [wanted, parts, old]);
    }
}

/// Once after each start of rfe
/// So much of a game's title is said beside the prompts, or there would be no room.
const LONGEST_TITLE: usize = 32;

fn shortened(text: &str, most: usize) -> String {
    if text.chars().count() <= most { text.into() } else { format!("{}…", text.chars().take(most - 1).collect::<String>().trim_end()) }
}

fn first_scan(settings: &crate::settings::Settings) -> Scan {
    // One that a game interrupted goes on.
    let done = crate::library::FINISHED.load(std::sync::atomic::Ordering::Relaxed) || !settings.scans_at_start();
    if done && !crate::library::is_unfinished() { Scan::Never } else { Scan::Quiet }
}

/// The folders in a folder, without hidden ones
fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.is_dir() && !p.file_name().unwrap_or_default().to_string_lossy().starts_with('.')).collect();
    all.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    all
}

fn last_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// What games folders are called: a server's by its host, with the path only if another folder is
/// on a host of that name too; a folder here by its last name.
fn folder_names(folders: &[PathBuf]) -> Vec<String> {
    let addresses: Vec<_> = folders.iter().map(|f| crate::remote::Address::of(f)).collect();
    let hosts = |host: &str| addresses.iter().flatten().filter(|a| a.host().eq_ignore_ascii_case(host)).count();
    folders.iter().zip(&addresses).map(|(folder, address)| match address {
        Some(a) if hosts(a.host()) > 1 => format!("{}{}", a.host(), a.path),
        Some(a) => a.host().to_string(),
        None => last_name(folder),
    }).collect()
}

impl Qt {
    pub(super) fn send_folders(&self) {
        let folders: Vec<String> = self.settings.folders().iter().map(|f| f.to_string_lossy().into_owned()).collect();
        unsafe { rfq_set_folders(c(&folders.join("\n")).as_ptr()) };
        unsafe { rfq_set_cache(self.settings.cache(), self.settings.small_games().0, self.settings.small_games().1, self.settings.scans_at_start()) };
    }

    /// The same in the desktop window, which shows the games like a file manager.
    pub fn choose_in_window(&mut self, dirs: &Dirs, problem: &str) -> Option<PathBuf> {
        self.send_folders();
        let warm = Warm::new(dirs, 0);
        let settings = self.settings.clone();
        let show = |games: &[Entry]| {
            let sizes: Vec<f64> = games.iter().filter_map(|e| Some(warm.size(&e.path)? as f64 / MIB)).collect();
            let (games, copies) = merged(games.to_vec(), &HashSet::new());
            let games = &games;
            let tags: Vec<Tags> = games.iter().map(|e| e.tags.local()).collect();
            let none = c("");
            unsafe {
                rfq_set_cached(sizes.as_ptr(), sizes.len() as c_int);
                rfq_library_begin();
                rfq_library_add(0, c(t!("All Games")).as_ptr(), c("all").as_ptr(), none.as_ptr(), none.as_ptr(), none.as_ptr(), none.as_ptr(), 0, 0);
                let old = crate::updates::outdated(dirs).into_iter().collect();
                send_games(&tree::build(&tags), games, &copies, 1, "all", &warm, [&settings.wanted().into_iter().collect(), &crate::partial::games(&dirs.cache), &old]);
                rfq_library_end();
            }
        };
        disk::set(dirs, &[]);
        show(&[]);
        unsafe { rfq_library_show(c(problem).as_ptr()) };
        let mut folders = self.settings.folders();
        let mut library = Library::search(dirs.clone(), folders.clone(), first_scan(&self.settings));
        let (mut version, mut count) = (0, 0);
        let mut said = (String::from("-"), "");
        let mut games: Vec<Entry> = Vec::new();
        for place in [Whereabouts::Cached, Whereabouts::Server, Whereabouts::Kept] {
            unsafe { rfq_set_place_icon(place as c_int, 64, crate::artwork::icon(place, (64, 64), 1.0).as_ptr()) };
        }
        let mut problems: Vec<String> = Vec::new();
        let mut looked = Instant::now();
        loop {
            if looked.elapsed() > Duration::from_millis(500) {
                looked = Instant::now();
                let before = self.fetching.len();
                let news = self.look_after_fetches(dirs, &games);
                if library.progress().is_some() {
                    self.retried.clear();
                } else {
                    self.fetch_wanted(dirs);
                }
                news.iter().for_each(|n| eprintln!("rfe: {n}"));
                if self.fetching.len() < before || !news.is_empty() {
                    show(&edited(games.clone(), &self.settings));
                }
            }
            if let Some(new) = library.news(&mut version) {
                count = merged(edited(new.clone(), &self.settings), &HashSet::new()).0.len();
                show(&edited(new.clone(), &self.settings));
                games = new;
                disk::set(dirs, &edited(games.clone(), &self.settings));
            }
            if disk::has_changed() {
                show(&edited(games.clone(), &self.settings));
            }
            let progress = library.progress().filter(|_| library.is_live());
            problems.extend(library.problems());
            let status = match progress {
                None if !problems.is_empty() => problems.join("\n"),
                Some(p) => p.text(),
                None if count > 0 => tn!("{n} game", "{n} games", count),
                None => String::new(),
            };
            let status = [self.netplay_status(), Some(status).filter(|s| !s.is_empty())].into_iter().flatten().collect::<Vec<_>>().join("\n");
            let nothing = match (folders.is_empty(), library.progress().is_some()) {
                (true, _) => t!("Add a games folder, or open or drop a game file."),
                (false, true) => t!("Scanning for games…"),
                (false, false) => t!("No games found."),
            };
            if (status.as_str(), nothing) != (said.0.as_str(), said.1) {
                unsafe { rfq_library_say(c(&status).as_ptr(), c(nothing).as_ptr()) };
                said = (status, nothing);
            }
            let e = self.poll();
            if e.quit {
                return None;
            }
            if std::mem::take(&mut self.wants_netplay) || self.netplay.as_ref().is_some_and(|n| !n.is_host || n.over.is_some()) {
                let game = self.run_netplay(dirs);
                if game.is_some() || self.closing {
                    return game;
                }
                unsafe { rfq_library_show(c("").as_ptr()) };
                continue;
            }
            if let Some(path) = e.open {
                let game = games.iter().find(|g| g.path == path).cloned();
                if self.is_hosting() {
                    let result = match &game {
                        Some(game) => self.host_game(dirs, game),
                        None => Err(t!("Netplay needs a game from a games folder.").into()),
                    };
                    if matches!(result, Ok(Some(_))) || self.closing {
                        return result.ok().flatten();
                    }
                    unsafe { rfq_library_show(c(result.err().as_deref().unwrap_or_default()).as_ptr()) };
                    continue;
                }
                let ready = game.map_or(Ok(true), |g| self.has_core(dirs, &g));
                if ready == Ok(true) {
                    return Some(path);
                }
                if self.closing {
                    return None;
                }
                unsafe { rfq_library_show(c(ready.err().as_deref().unwrap_or_default()).as_ptr()) };
                continue;
            }
            if let Some((what, path)) = self.wants_done.take() {
                let Some(raw) = games.iter().find(|g| g.path == path).cloned() else { continue };
                let result = self.do_with_game(dirs, &raw, what);
                if matches!(result, Ok(Done::Launch)) {
                    return Some(path);
                }
                unsafe { rfq_library_show(c(result.as_ref().err().map_or("", |e| e)).as_ptr()) };
                if self.closing {
                    return None;
                }
                show(&edited(games.clone(), &self.settings));
            }
            if std::mem::take(&mut self.wants_server) {
                let result = self.add_server(None);
                unsafe { rfq_library_show(c(&result.as_ref().err().cloned().unwrap_or_default()).as_ptr()) };
                if self.closing {
                    return None;
                }
                if result == Ok(true) {
                    self.send_folders();
                    // Also if it was there already: it may be reached only now.
                    folders.clear();
                    self.folders_changed = true;
                }
            }
            if self.wants_other_mode {
                return None;
            }
            if std::mem::take(&mut self.wants_rescan) {
                folders.clear();
                self.folders_changed = true;
            }
            let now = std::mem::take(&mut self.folders_changed).then(|| self.settings.folders());
            if let Some(now) = now.filter(|n| *n != folders) {
                folders = now;
                problems.clear();
                (library, version) = (Library::search(dirs.clone(), folders.clone(), Scan::Asked), 0);
                if folders.is_empty() {
                    count = 0;
                    show(&[]);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn place_file(dirs: &Dirs) -> PathBuf {
        dirs.cache.join("place.json")
    }

    /// For `Home::last`
    fn last_file(dirs: &Dirs) -> PathBuf {
        dirs.cache.join("last-games.json")
    }

    /// Lets the user choose a game. `problem`: what became of the last one. `back`: they come from it, and
    /// its page is to be open. None: they want to leave.
    pub fn choose_at_home(&mut self, dirs: &Dirs, problem: &str, back: bool) -> Option<PathBuf> {
        let place = std::fs::read(Self::place_file(dirs)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
        let place: Vec<String> = place;
        let mut back = place.last().filter(|_| back).and_then(|id| Some(PathBuf::from(id.rsplit_once('\u{1f}')?.1)));
        // The file that was played last still stands for its game.
        self.picked = place.iter().filter_map(|id| Some(PathBuf::from(id.rsplit_once('\u{1f}')?.1))).collect();
        let last: HashMap<String, String> = std::fs::read(Self::last_file(dirs)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
        self.picked.extend(last.values().map(PathBuf::from));
        self.home = Some(Home::new(Boxes::new(dirs, self.settings.boxes()), Warm::new(dirs, 0), place));
        self.home.iter_mut().for_each(|h| h.leaves = self.from_window);
        if let Some(home) = &mut self.home {
            home.last = last;
            let folders = dirs.clone();
            home.opens = Box::new(move |game| crate::unlock::can_open(&folders, &game.path));
            let (folders, settings) = (dirs.clone(), self.settings.clone());
            home.join = Box::new(move |game, cart| edited(vec![crate::lockon::joined(&folders, game, cart)], &settings).remove(0));
            let (dirs, settings) = (dirs.clone(), self.settings.clone());
            home.needs = Box::new(move |game| {
                let of = |there: &dyn Fn(&CoreInfo) -> bool| crate::cores::for_game(&settings, &game.system, &crate::settings::game_key(&game.system, &game.path), there);
                // Without any the recommended one will be offered.
                let core = of(&|c| dirs.core_path(c).exists()).or_else(|| of(&|_| true))?;
                crate::bios::need(&dirs, &settings, core.id, &game.system, &game.path)
            });
        }
        disk::set(dirs, &[]);
        self.searched = self.settings.folders();
        let mut searching = self.searched.clone();
        let mut library = Library::search(dirs.clone(), self.settings.folders(), first_scan(&self.settings));
        let mut version = 0;
        if !problem.is_empty() {
            if let Some(menu) = &mut self.menu {
                menu.set_backdrop(None);
            }
            self.show("ReallyFriendlyEmulator", "", problem, vec![Item { name: t!("OK"), ..Default::default() }], None);
            loop {
                if self.poll().quit {
                    return None;
                }
                if self.answer().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }
        // Its page comes first for those who joined, and for a host whose game is over.
        let mut in_lobby = self.netplay.is_some();
        self.say_stress();
        self.mode = Mode::Home;
        self.forget_presses();
        let mut raw: Vec<Entry> = Vec::new();
        let mut looked = None;
        // What the first download is called
        let mut fetched = String::new();
        let mut waiting = 0;
        #[cfg(target_os = "android")]
        let mut updates = super::releases::Watch::new(dirs, &self.settings);
        let mut scanned = true;
        let chosen = loop {
            let model = self.primary();
            let folders = !self.settings.folders().is_empty();
            let mut refresh = false;
            if looked.is_none_or(|l: Instant| l.elapsed() > Duration::from_millis(500)) {
                looked = Some(Instant::now());
                let before = self.fetching.clone();
                let news = self.look_after_fetches(dirs, &raw);
                if let Some(home) = self.home.as_mut().filter(|_| self.fetching != before) {
                    // Also for the cloud on it
                    home.redraw();
                    refresh = home.is_on_page();
                }
                let scanning = library.progress().is_some();
                // It may have brought keys.
                if std::mem::replace(&mut scanned, scanning) && !scanning {
                    self.home.iter_mut().for_each(|h| h.redraw());
                }
                if scanning {
                    self.retried.clear();
                } else {
                    self.fetch_wanted(dirs);
                }
                fetched = self.fetching.first().map_or(String::new(), |f| shortened(&self.fetched_title(&raw, f), LONGEST_TITLE));
                waiting = if self.fetching.is_empty() { 0 } else { self.count_waiting(dirs) };
                self.home.iter_mut().for_each(|h| news.iter().for_each(|n| h.warn(n.clone())));
            }
            if let Some(home) = &mut self.home {
                // A row is not made anew while something is on its way in it.
                if let Some(games) = Some(&mut library).filter(|_| !home.is_inserting()).and_then(|l| l.news(&mut version)) {
                    raw = games.clone();
                    let all = edited(games, &self.settings);
                    disk::set(dirs, &all);
                    if let Some(session) = &mut self.netplay {
                        session.set_games(all.iter().map(|g| (g.system.clone(), g.path.clone())).collect());
                    }
                    let games;
                    (games, self.copies) = merged(all, &self.picked);
                    home.also = self.copies.iter().map(|(path, all)| (path.clone(), all.iter().map(|e| e.tags.title.clone()).collect())).collect();
                    // On a game's page nothing else is in sight that could change.
                    let on_page = home.is_on_page();
                    if library.is_live() || on_page { home.set_games(games) } else { home.offer(games) }
                    refresh |= on_page && home.is_on_page();
                    refresh |= back.take_if(|b| home.selected().is_some_and(|g| g.path == *b)).is_some();
                    if back.is_none() && !refresh && !home.is_on_page() {
                        // rfe was closed on that page, and starts beside it.
                        home.part();
                    }
                }
                library.problems().into_iter().for_each(|p| home.warn(p));
                let seen = library.progress().filter(|_| self.settings.shows_scan());
                // There is room for one of the two: a download goes before a scan.
                let manual = crate::manuals::coming().into_iter().next();
                let (status, part) = match self.fetching.as_slice() {
                    [] if manual.is_some() => {
                        let one = manual.as_ref().expect("checked just now");
                        (t!("Downloading {title}: {part}%", title = shortened(&one.name, LONGEST_TITLE), part = format!("{:.0}", one.part() * 100.0)), Some(one.part()))
                    }
                    [] => (seen.as_ref().map_or(String::new(), |p| p.text()), seen.map(|p| p.part)),
                    all => {
                        // One at a time: see `fetches`.
                        let far = all[0].part();
                        let part = format!("{:.0}", far * 100.0);
                        let what = match (fetched.is_empty(), waiting) {
                            // Begun just now
                            (true, _) => t!("Downloading: {part}%", part),
                            (_, 0) => t!("Downloading {title}: {part}%", title = fetched, part),
                            (_, n) => t!("Downloading {title}: {part}% ({n} queued)", title = fetched, part, n),
                        };
                        (what, Some(far))
                    }
                };
                let keyboard = model.kind == Kind::Keyboard;
                let key = |name: &str| Some(Glyph::Framed(name.into()));
                let keys = if keyboard {
                    Keys { enter: None, search: key("S"), settings: key("C"), netplay: key("N") }
                } else {
                    Keys { enter: Some(prompt(model, 2)), search: has_delete(model).then(|| delete(model)), ..Default::default() }
                };
                let settings = if keyboard { Glyph::Framed("C".into()) } else { prompt(model, 2) };
                let message = match (folders, library.progress().is_some()) {
                    (false, _) => t!("No games folders.<br>Press {button} for settings to add one.", button = crate::menu::glyph(&settings)),
                    (true, true) => t!("Scanning for games…<br>View details in Settings &gt; Library &gt; Scan in Progress...").into(),
                    (true, false) => t!("No games found.<br>Press {button} for settings.", button = crate::menu::glyph(&settings)),
                };
                home.say([prompt(model, 0), prompt(model, 1)], keys, status, part, message);
            }
            if refresh {
                self.show_game_page(dirs);
            }
            let events = self.poll();
            if events.quit {
                break None;
            }
            if events.open.is_some() {
                break events.open;
            }
            let mut actions = std::mem::take(&mut self.actions);
            for (id, source) in std::mem::take(&mut self.pressed) {
                let Some(host) = self.pads.host(id) else { continue };
                let Some(action) = action(host.model, source) else { continue };
                actions.push(action);
            }
            let mut result = None;
            if !actions.is_empty() {
                back = None;
                #[cfg(target_os = "android")]
                { updates.pressed = Instant::now() }
            }
            for action in actions {
                let on_page = self.home.as_ref().is_some_and(Home::is_on_page);
                let outcome = self.home.as_mut().map_or(Outcome::Nothing, |h| h.handle(action));
                let Some(menu) = &self.menu else { continue };
                match outcome {
                    Outcome::Nothing => {}
                    Outcome::Moved => menu.cursor_sound(),
                    Outcome::Opened | Outcome::Updated => menu.confirm_sound(),
                    Outcome::Closed => {
                        menu.cancel_sound();
                        if on_page {
                            result = Some(outcome);
                            break;
                        }
                    }
                    Outcome::Chosen | Outcome::Line(_) | Outcome::Corner(_) => {
                        menu.confirm_sound();
                        result = Some(outcome);
                        break;
                    }
                }
            }
            if std::mem::take(&mut in_lobby) || self.netplay.as_ref().is_some_and(|n| n.over.is_some()) {
                result = Some(Outcome::Corner(Corner::Netplay));
            }
            #[cfg(not(target_os = "android"))]
            if let (Some(version), Some(home)) = (crate::releases::news(), &mut self.home) {
                home.hint(t!("Version {version} was downloaded. It is installed the next time rfe starts.", version));
            }
            #[cfg(target_os = "android")]
            {
                let free = result.is_none() && self.netplay.is_none() && !self.home.as_ref().is_some_and(Home::is_on_page);
                if let Some(news) = updates.news(dirs, &self.settings, free) {
                    use super::releases::News;
                    self.mode = Mode::Menu;
                    let done = self.over_home(|qt| match news {
                        News::Offer(release) => qt.offer_update(dirs, &release),
                        News::Install(app) => qt.install_update(app, t!("Installing an update. rfe closes: open it again afterwards")),
                    });
                    self.mode = Mode::Home;
                    self.forget_presses();
                    if self.closing {
                        break None;
                    }
                    if let Some(home) = &mut self.home {
                        done.err().into_iter().for_each(|e| home.warn(e));
                        home.show_again();
                    }
                }
            }
            let inserted = self.home.as_mut().and_then(Home::inserted);
            if inserted == Some(Inserted::Met) {
                self.menu.iter().for_each(|m| m.bump_sound());
            }
            if inserted == Some(Inserted::Done) {
                result = Some(Outcome::Chosen);
            }
            match result {
                Some(Outcome::Chosen) if inserted.is_none() && self.home.as_ref().is_some_and(Home::is_locking_on) => {
                    // With several files one is picked first: see below.
                    let joins = self.copies_of_selected().is_none();
                    if let Some(home) = &mut self.home {
                        if joins {
                            home.join_selected();
                        }
                        home.insert();
                    }
                }
                Some(Outcome::Corner(Corner::Netplay)) => {
                    self.mode = Mode::Menu;
                    let game = self.over_home(|qt| qt.run_netplay(dirs));
                    self.mode = Mode::Home;
                    self.forget_presses();
                    if game.is_some() || self.closing {
                        break game;
                    }
                    self.home.iter_mut().for_each(Home::show_again);
                    // They may host now, or not any more.
                    if self.home.as_ref().is_some_and(Home::is_on_page) {
                        self.show_game_page(dirs);
                    }
                }
                Some(Outcome::Chosen) => {
                    // Of several files one is picked first: see below.
                    self.picking = self.copies_of_selected().is_some();
                    if !self.picking {
                        self.home.iter_mut().for_each(Home::join_selected);
                    }
                    self.show_game_page(dirs);
                    self.point_at_copy();
                }
                Some(Outcome::Closed) => {
                    // From a game's page to its files
                    if !self.picking && self.copies_of_selected().is_some() {
                        self.picking = true;
                        self.show_game_page(dirs);
                        self.point_at_copy();
                    }
                }
                Some(Outcome::Line(n)) if self.picking => {
                    let Some((entry, copies)) = self.copies_of_selected() else { continue };
                    let Some(picked) = copies.get(n).map(|c| standing_for(c, &copies)) else { continue };
                    self.picking = false;
                    if picked.path != entry.path {
                        copies.iter().for_each(|c| { self.picked.remove(&c.path); });
                        self.copies.remove(&entry.path);
                        self.copies.insert(picked.path.clone(), copies);
                        self.home.iter_mut().for_each(|h| h.replace(&entry.path, picked.clone()));
                    }
                    self.picked.insert(picked.path);
                    self.home.iter_mut().for_each(Home::join_selected);
                    self.show_game_page(dirs);
                    self.home.iter_mut().for_each(|h| h.point_at_line(0));
                }
                Some(Outcome::Line(n)) => {
                    let Some(entry) = self.home.as_ref().and_then(Home::selected).cloned() else { continue };
                    let Some(what) = self.game_lines(dirs, &entry).get(n).map(|l| l.0) else { continue };
                    if what == What::LockOn {
                        self.home.iter_mut().for_each(|h| { h.lock_on(); });
                        continue;
                    }
                    if matches!(what, What::Launch | What::LaunchOld) && self.is_hosting() {
                        self.mode = Mode::Menu;
                        let result = self.over_home(|qt| qt.host_game(dirs, &entry));
                        self.mode = Mode::Home;
                        self.forget_presses();
                        if matches!(result, Ok(Some(_))) || self.closing {
                            break result.ok().flatten();
                        }
                        if let Some(home) = &mut self.home {
                            result.err().into_iter().for_each(|e| home.warn(e));
                            home.show_again();
                        }
                        self.show_game_page(dirs);
                        looked = None;
                        continue;
                    }
                    if let (What::Launch | What::LaunchOld, Err(e)) = (what, crate::cores::can_start(&entry.system, &entry.path)) {
                        self.home.iter_mut().for_each(|h| h.warn(e.clone()));
                        continue;
                    }
                    if matches!(what, What::Launch | What::LaunchOld) && self.core_of(dirs, &entry).is_none() {
                        self.mode = Mode::Menu;
                        let ready = self.over_home(|qt| qt.has_core(dirs, &entry));
                        self.mode = Mode::Home;
                        self.forget_presses();
                        if self.closing {
                            break None;
                        }
                        self.home.iter_mut().for_each(|h| h.show_again());
                        self.show_game_page(dirs);
                        if ready != Ok(true) {
                            continue;
                        }
                    }
                    if what == What::Launch {
                        let two = entry.locked_on.is_some();
                        if !two && Warm::new(dirs, 0).is_here(&entry.path) && !crate::updates::is_outdated(dirs, &entry.path) {
                            break Some(entry.path);
                        }
                        self.mode = Mode::Menu;
                        let result = self.over_home(|qt| if two { qt.download_parts(dirs, &entry) } else { qt.download(dirs, &entry) });
                        self.mode = Mode::Home;
                        self.forget_presses();
                        if self.closing {
                            break None;
                        }
                        if matches!(result, Ok(Download::Done | Download::Stream)) {
                            if two {
                                self.how = crate::lockon::how(&entry);
                            }
                            break Some(entry.path);
                        }
                        if let Some(home) = &mut self.home {
                            result.err().into_iter().for_each(|e| home.warn(e));
                            home.show_again();
                        }
                        looked = None;
                        continue;
                    }
                    if what == What::Keep {
                        let asks = self.loses(dirs, &entry.path);
                        let result = if asks {
                            self.mode = Mode::Menu;
                            let result = self.over_home(|qt| qt.switch_keep(dirs, &entry.path));
                            self.mode = Mode::Home;
                            self.forget_presses();
                            if self.closing {
                                break None;
                            }
                            self.home.iter_mut().for_each(|h| h.show_again());
                            result
                        } else {
                            self.switch_keep(dirs, &entry.path)
                        };
                        if let (Err(e), Some(home)) = (result, &mut self.home) {
                            home.warn(e);
                        }
                        self.show_game_page(dirs);
                        looked = None;
                        continue;
                    }
                    if what == What::Remove {
                        self.mode = Mode::Menu;
                        let title = self.title_of(&entry);
                        let sure = self.over_home(|qt| qt.agrees(&title, t!("Remove"), t!("Delete the downloaded game. Saves are kept."), t!("Remove")));
                        self.mode = Mode::Home;
                        self.forget_presses();
                        if self.closing {
                            break None;
                        }
                        self.home.iter_mut().for_each(|h| h.show_again());
                        if !sure {
                            self.show_game_page(dirs);
                            continue;
                        }
                    }
                    if what == What::Remove || what == What::LaunchOld {
                        match self.do_with_game(dirs, &entry, what) {
                            Ok(Done::Launch) => break Some(entry.path),
                            Ok(_) => {}
                            Err(e) => self.home.iter_mut().for_each(|h| h.warn(e.clone())),
                        }
                        self.home.iter_mut().for_each(|h| h.redraw());
                        self.show_game_page(dirs);
                        looked = None;
                        continue;
                    }
                    // As it was before it was edited
                    let entry = raw.iter().find(|r| r.path == entry.path).cloned().unwrap_or(entry);
                    self.mode = Mode::Menu;
                    let result = self.over_home(|qt| qt.do_with_game(dirs, &entry, what));
                    self.mode = Mode::Home;
                    self.forget_presses();
                    if self.closing {
                        break None;
                    }
                    if matches!(result, Ok(Done::Launch)) {
                        break Some(entry.path);
                    }
                    if let Some(home) = &mut self.home {
                        match &result {
                            Ok(Done::Nothing | Done::Launch) => {}
                            Ok(Done::Edited) => {
                                let games;
                                (games, self.copies) = merged(edited(raw.clone(), &self.settings), &self.picked);
                                home.set_games(games);
                            }
                            Err(e) => home.warn(e.clone()),
                        }
                        home.show_again();
                    }
                    if self.home.as_ref().is_some_and(Home::is_on_page) {
                        self.show_game_page(dirs);
                    }
                }
                Some(Outcome::Corner(Corner::Leave)) => {
                    self.wants_other_mode = true;
                    break None;
                }
                Some(Outcome::Corner(Corner::Search)) => {
                    self.mode = Mode::Menu;
                    let (mut problem, mut typed) = ("", None);
                    while let Some(term) = self.over_home(|qt| qt.type_in(t!("Search"), "", problem, typed.as_deref())) {
                        let term = term.trim();
                        if term.is_empty() || self.home.as_mut().is_some_and(|h| h.search(term)) {
                            break;
                        }
                        (problem, typed) = (t!("No games found."), Some(term.to_string()));
                    }
                    self.mode = Mode::Home;
                    self.forget_presses();
                    if self.closing {
                        break None;
                    }
                    self.home.iter_mut().for_each(Home::show_again);
                }
                Some(Outcome::Corner(Corner::Settings)) => {
                    if library.is_complete() {
                        self.searched = searching.clone();
                    }
                    let before = (self.settings.folders(), self.settings.boxes());
                    self.mode = Mode::Menu;
                    self.scan = library.progress().is_some().then(|| (library.glance(), searching.clone()));
                    let again = self.run_settings();
                    self.scan = None;
                    self.mode = Mode::Home;
                    self.forget_presses();
                    let Some(again) = again else { break None };
                    // One that is under way already does for "Rescan".
                    let under_way = library.progress().is_some() && searching == self.settings.folders();
                    if again && under_way {
                        library.watch();
                    } else if again || before.0 != self.settings.folders() {
                        searching = self.settings.folders();
                        library = Library::search(dirs.clone(), searching.clone(), Scan::Asked);
                        version = 0;
                        if let Some(home) = self.home.as_mut().filter(|_| self.settings.folders().is_empty()) {
                            home.set_games(Vec::new());
                        }
                    }
                    if again {
                        self.mode = Mode::Menu;
                        let goes_on = self.over_home(|qt| qt.show_scan(&library));
                        self.mode = Mode::Home;
                        self.forget_presses();
                        if !goes_on {
                            break None;
                        }
                    }
                    if let Some(home) = &mut self.home {
                        if before.1 != self.settings.boxes() {
                            home.boxes = Boxes::new(dirs, self.settings.boxes());
                        }
                        home.show_again();
                    }
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(4));
        };
        self.mode = Mode::Menu;
        if let Some(home) = self.home.take().filter(|h| !h.is_empty()) {
            let (place, last) = (serde_json::to_vec(&home.place()).unwrap_or_default(), serde_json::to_vec(&home.last).unwrap_or_default());
            for (file, what) in [(Self::place_file(dirs), place), (Self::last_file(dirs), last)] {
                if let Err(e) = crate::cores::write_atomic(&file, &what) {
                    eprintln!("rfe: {e}");
                }
            }
        }
        chosen
    }

    /// How far the search is, until it is over, cancelled, or sent to the background. False: rfe should close.
    /// The selected game, and its files if it has several
    fn copies_of_selected(&self) -> Option<(Entry, Vec<Entry>)> {
        let entry = self.home.as_ref()?.selected()?;
        Some((entry.clone(), self.copies.get(&entry.path)?.clone()))
    }

    fn point_at_copy(&mut self) {
        let Some((entry, copies)) = self.copies_of_selected().filter(|_| self.picking) else { return };
        let at = copies.iter().position(|c| c.path == entry.path).unwrap_or(0);
        self.home.iter_mut().for_each(|h| h.point_at_line(at));
    }

    /// The first part of the page of a game with several files: which one is meant
    pub(super) fn copy_lines(&mut self) -> Option<Vec<crate::home::Line>> {
        if !self.picking {
            return None;
        }
        let copies = self.copies_of_selected().map(|c| c.1);
        // A search may have left only one.
        self.picking = copies.is_some();
        let copies = copies?;
        Some(file_names(&copies).into_iter().zip(&copies).map(|(name, e)| {
            let release = if e.release.is_empty() { String::new() } else { format!(" ({})", e.release) };
            crate::home::Line { name, note: format!("{}\n{}{release}", t!("Select a ROM"), e.tags.title), path: e.path.display().to_string(), ..Default::default() }
        }).collect())
    }

    fn show_scan(&mut self, library: &Library) -> bool {
        let title = t!("Scanning games folders");
        if let Some(menu) = &mut self.menu {
            menu.show(&Page { title, progress: Some(library.progress().map_or(0.0, |p| p.part * 100.0)), background: Some(t!("run in background")), log: true, ..Default::default() });
        }
        let mut log = Vec::new();
        while let Some(progress) = library.progress() {
            if self.poll().quit {
                return false;
            }
            match self.answer() {
                Some(Answer::Back) if self.menu.is_some() => return true,
                Some(Answer::Alt | Answer::Back) => {
                    library.cancel();
                    return true;
                }
                _ => {}
            }
            let new = library.log();
            if let Some(menu) = self.menu.as_mut().filter(|_| !new.is_empty()) {
                log.extend(new);
                menu.log(&log);
            }
            if let Some(menu) = &mut self.menu {
                menu.progress(&progress.text(), progress.part * 100.0);
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        // It stays, for what it says to be read.
        log.extend(library.log());
        log.retain(|l| !l.ends_with('/'));
        let end = log[log.len().saturating_sub(crate::menu::LOG - 4)..].join("\n");
        self.pick(t!("Scan complete"), &end, "", &[(t!("OK").to_string(), String::new())]);
        !self.closing
    }

    /// Is there a search of all games folders under way?
    fn is_scanning(&self) -> bool {
        self.scan.as_ref().is_some_and(|(scan, folders)| scan.is_running() && *folders == self.settings.folders())
    }

    fn settings_lines(&self, group: Group) -> Vec<Line> {
        let line = |setting, name: &str, value: String, note: &str| Line { setting, name: name.into(), value, note: note.into(), swatch: None, level: None, mark: false, colour: None, works: None };
        let open = |group: Group, note: &str| line(Setting::Open(group), group.name(), "...".into(), note);
        let key = |i: usize| line(Setting::Key(i), t!("API Key..."), if self.secrets.get(keys()[i].0).is_empty() { t!("Not set") } else { t!("Set") }.into(), keys()[i].3);
        let look = look::now();
        // Until they have been looked through
        let scanning = self.is_scanning();
        let changed = !scanning && self.settings.folders() != self.searched;
        let none = self.settings.folders().is_empty();
        match group {
            Group::Main => vec![
                Line { mark: changed || none, ..open(Group::Library, t!("Games folders, box art, scanning and the server cache")) },
                open(Group::Emulation, t!("Dual screen, FPS, stick deadzone, audio")),
                open(Group::Interface, t!("Colours, sounds, suspend menu")),
                open(Group::Netplay, t!("Username, colour, stress test")),
                open(Group::Web, if cfg!(target_os = "android") { t!("Not supported on Android") } else { t!("Play with a phone's browser as the gamepad") }),
                open(Group::Integrations, "RetroAchievements, Romhack Plaza, ScreenScraper"),
                open(Group::Updates, &t!("Version {version}", version = crate::releases::VERSION)),
                line(Setting::Exit, t!("Exit"), String::new(), "ReallyFriendlyEmulator"),
            ],
            Group::Library => vec![
                Line { mark: none, ..line(Setting::Folders, t!("Games folders"), "...".into(), if none { t!("No folders added") } else { t!("Local and remote folders") }) },
                Line { mark: changed, ..line(Setting::Rescan, if scanning { t!("Scan in Progress...") } else { t!("Rescan") }, String::new(), if scanning { t!("View details") } else if changed { t!("Games folders have changed") } else { t!("Scan for new games") }) },
                line(Setting::Boxes, t!("Download box art"), on_off(self.settings.boxes()), t!("Box art from libretro, series badges from RetroAchievements")),
                line(Setting::ScanAtStart, t!("Scan on startup"), on_off(self.settings.scans_at_start()), t!("Scan for new games on startup")),
                line(Setting::ShowScan, t!("Show scan progress"), on_off(self.settings.shows_scan()), t!("Progress bar for background scans")),
                open(Group::Cache, t!("Local copies of remote games")),
                line(Setting::Bios, t!("BIOS Files"), "...".into(), t!("BIOS files in the games folders")),
                line(Setting::Disk, t!("Disk Usage"), "...".into(), t!("Storage breakdown, cached and kept games")),
            ],
            Group::Interface => vec![
                open(Group::Colours, t!("Windows, background, players")),
                open(Group::Sounds, t!("Volume of each sound")),
                open(Group::Pause, t!("In-game suspend options")),
                line(Setting::Confirm, t!("PlayStation gamepad confirm"), self.settings.confirm().name().into(), t!("The other button cancels. Auto: Cross on PS5, and on older ones Circle in East Asia")),
                #[cfg(target_os = "android")]
                line(Setting::Orientation, t!("Screen orientation"), match crate::android::orientation(None).as_deref() {
                    Ok("landscape") => t!("Landscape"),
                    Ok("portrait") => t!("Portrait"),
                    _ => t!("Automatic"),
                }.into(), t!("For the menus and all games")),
            ],
            Group::Emulation => vec![
                open(Group::DualScreen, t!("Where the console's screens are shown")),
                line(Setting::ShowFps, t!("Show FPS"), on_off(self.settings.shows_fps()), t!("Frames per second during play")),
                line(Setting::DeadZone, t!("Stick deadzone for buttons"), format!("{}%", self.settings.dead_zone()), t!("How far a stick is pushed to press a button, such as a C button")),
                line(Setting::MaskPopping, t!("Mask audio popping"), on_off(self.settings.masks_popping()), t!("Slows the sound slightly when a game lags")),
            ],
            Group::DualScreen => crate::dual::systems().into_iter().flat_map(|system| {
                let lines = super::pause::dual_lines(self.settings.dual_screen(system));
                lines.into_iter().enumerate().map(move |(i, l)| (system, i, l))
            }).map(|(system, i, l)| line(Setting::Dual(system, i), &format!("{}: {}", crate::detect::named(system).name, l.name), l.value, &l.note)).collect(),
            Group::Updates => vec![
                #[cfg(target_os = "android")]
                line(Setting::CheckUpdates, t!("Check on startup"), on_off(self.settings.checks_updates()), t!("Asks before anything is installed, unless that is automatic")),
                #[cfg(target_os = "android")]
                line(Setting::InstallUpdates, t!("Install automatically"), on_off(self.settings.installs_updates()), t!("Downloads updates and installs them on the next startup. Android may ask first")),
                #[cfg(not(target_os = "android"))]
                line(Setting::CheckUpdates, t!("Check on startup"), on_off(self.settings.checks_updates()), &crate::releases::may_replace().err().unwrap_or_else(|| t!("Downloads updates and installs them on the next startup").into())),
                line(Setting::LookForUpdate, t!("Check now"), String::new(), &t!("Version {version}", version = crate::releases::VERSION)),
            ].into_iter().chain(disk::state().and_then(|(dirs, _)| crate::releases::waiting(&dirs)).map(|version| {
                line(Setting::DiscardUpdate, &t!("Discard version {version}", version), String::new(), t!("Deletes the download. A later check can find it again"))
            })).collect(),
            Group::Cache => {
                let (reserve, small) = self.settings.small_games();
                let sizes = self.home.as_ref().map(Home::cached_sizes).unwrap_or_default();
                let count = sizes.iter().filter(|s| (**s as f64) < small * MIB).count();
                let share = if sizes.is_empty() { t!("Cache is empty").into() } else { t!("{count} of {all} cached games", count, all = sizes.len()) };
                let (size, about) = match self.settings.cache() {
                    0.0 => (t!("Off").to_string(), t!("One remote game at a time")),
                    size => (size_text(size * 1024.0), t!("Least recently played games are removed first")),
                };
                vec![
                    line(Setting::Cache, t!("Cache size"), size, about),
                    line(Setting::Reserve, t!("Small ROM reserve"), size_text(reserve), t!("Not available to larger games. At most half of the cache")),
                    line(Setting::Small, t!("Small game limit"), size_text(small), &share),
                ]
            }
            Group::Netplay => {
                let own = disk::state().map(|(dirs, _)| identity::own(&dirs)).unwrap_or_else(identity::usual);
                let [r, g, b] = own.colour;
                vec![
                    line(Setting::Username, t!("Username"), own.name, t!("Shown to other players, and in games that ask for a name")),
                    Line { colour: Some(format!("rgb({r}, {g}, {b})")), ..line(Setting::OwnColour, t!("Colour"), format!("#{r:02x}{g:02x}{b:02x}"), t!("Shown to other players. Select to restore the default.")) },
                    line(Setting::Stress, t!("Stress-test"), "...".into(), if self.netplay.is_some() { t!("Unavailable during netplay") } else { t!("Emulate the load of netplay on this device") }),
                    line(Setting::Dns, t!("DNS Redirection"), "...".into(), t!("Which DNS server is asked for the hosts that games look for")),
                ]
            }
            Group::Colours => look.colours.iter().enumerate().map(|(i, colour)| {
                let name = match i {
                    0 => t!("Windows").to_string(),
                    look::BACKGROUND => t!("Background").to_string(),
                    _ => t!("Player {n}", n = i - look::BACKGROUND),
                };
                Line { swatch: Some(*colour), ..line(Setting::Colour(i), &name, crate::text::of(look::COLOURS[*colour].0).into(), "") }
            }).collect(),
            Group::Sounds => {
                let names = [t!("All sounds"), t!("Cursor"), t!("Confirm"), t!("Cancel"), t!("Error"), t!("Save")];
                names.iter().zip(look.sounds).enumerate().map(|(i, (name, volume))| Line { level: Some(volume), ..line(Setting::Sound(i), name, if volume == 0 { t!("Off").into() } else { format!("{volume}%") }, "") }).collect()
            }
            Group::Pause => {
                let by = self.settings.pause_by();
                vec![
                    line(Setting::Hold, t!("Hold Select + Start"), if by.hold == 0 { t!("Off").into() } else { t!("{n} s", n = by.hold) }, t!("On any gamepad")),
                    line(Setting::Guide, t!("Guide button"), on_off(by.guide), if self.from_steam { t!("Unavailable: used by Steam") } else { t!("Unavailable in some contexts.") }),
                    line(Setting::Grips, t!("R4+L4"), on_off(by.grips), t!("Press R4+L4 simultaneously (N/A on many gamepads)")),
                    line(Setting::Focus, t!("On focus loss"), on_off(by.focus), t!("When the Steam overlay or another window opens")),
                    line(Setting::Unplug, t!("On gamepad disconnect"), by.unplug.name().into(), t!("Suspend automatically when one (or all) gamepads disconnect")),
                ]
            }
            Group::RetroAchievements => self.ra_lines().into_iter().map(|l| line(Setting::RetroAchievements(l.what), l.name, l.value, l.note)).chain([key(0)]).collect(),
            Group::Integrations => vec![open(Group::RetroAchievements, t!("Achievements, account, series and badges")), open(Group::Service(1), keys()[1].2), open(Group::Service(2), keys()[2].2)],
            Group::Service(i) => vec![key(i)],
            Group::Web => {
                let now = self.settings.web();
                let url = now.url();
                let web = |what| {
                    let (name, value, note) = web_line(&now, what);
                    line(Setting::Web(what), name, value, note)
                };
                vec![
                    web(Web::On),
                    web(Web::Port),
                    Line { works: self.web_works(), ..line(Setting::Web(Web::Host), web_line(&now, Web::Host).0, now.shown_host(), &url) },
                    web(Web::Display),
                    web(Web::Scale),
                    web(Web::Rate),
                ]
            }
        }
    }

    /// "Check now": what is newer is downloaded for the next start.
    #[cfg(not(target_os = "android"))]
    fn look_for_update(&mut self, dirs: &Dirs) -> Result<(), String> {
        let progress = std::sync::Arc::<crate::cores::Progress>::default();
        let (dirs, of) = (dirs.clone(), progress.clone());
        if let Some(text) = self.wait(t!("Checking for updates"), &progress, move || crate::releases::fetch_and_say(&dirs, &of)).transpose()? {
            self.pick(t!("Updates"), &text, "", &[(t!("OK").to_string(), String::new())]);
        }
        Ok(())
    }

    /// Is the HTTP gamepad found where others are told that it is?
    fn web_works(&self) -> Option<bool> {
        let now = self.settings.web();
        now.on.then(|| webpad::is_reached(&now.url())).flatten()
    }

    /// Is something held for small steps?
    fn is_fine(&self) -> bool {
        (unsafe { rfq_menu_alt() }) || self.pads.hosts().iter().any(|h| is_fine(h.model, |s| self.pads.is_down(h.id, s)))
    }

    fn add_folder(&self, folder: &Path) -> Result<(), String> {
        self.settings.set_folder(folder.to_str().ok_or(t!("Folder name is not valid UTF-8."))?, true)?;
        self.menu.iter().for_each(Menu::saved);
        Ok(())
    }

    /// Lets the user choose one in Android's own way, and adds it if rfe may read it. Returns the page to go on with.
    #[cfg(target_os = "android")]
    fn choose_folder(&mut self) -> Result<Shown, String> {
        use crate::android::Chosen;
        let progress = std::sync::Arc::<crate::cores::Progress>::default();
        let stop = progress.clone();
        Ok(match self.wait(t!("Waiting for Android"), &progress, move || crate::android::choose_folder(&stop.cancel)).transpose()? {
            Some(Chosen::Folder(folder)) if crate::android::may_read_folders() => {
                self.add_folder(&folder)?;
                Shown::Folders
            }
            Some(Chosen::Folder(folder)) => Shown::Allow(folder),
            Some(Chosen::NoPicker) => Shown::Browse("/storage".into()),
            Some(Chosen::Nothing) | None => Shown::Folders,
        })
    }

    /// Changes one that has a value. `up`: to the right or left; None: it was chosen.
    fn change_setting(&mut self, setting: Setting, up: Option<bool>) -> Result<(), String> {
        if let Setting::Web(what) = setting {
            return self.change_web(what, up);
        }
        let (settings, look) = (&self.settings, look::now());
        let (reserve, small) = settings.small_games();
        match setting {
            Setting::OwnColour => {
                let Some((dirs, _)) = disk::state() else { return Ok(()) };
                identity::set_colour(&dirs, up.map(|up| identity::turned(identity::own(&dirs).colour, up)))
            }
            #[cfg(target_os = "android")]
            Setting::Orientation => {
                let all = ["", "landscape", "portrait"];
                let now = crate::android::orientation(None)?;
                let now = all.iter().position(|o| *o == now).unwrap_or(0);
                crate::android::orientation(Some(all[(now + if up == Some(false) { all.len() - 1 } else { 1 }) % all.len()])).map(drop)
            }
            #[cfg(target_os = "android")]
            Setting::InstallUpdates => settings.set_installs_updates(!settings.installs_updates()),
            Setting::CheckUpdates => settings.set_checks_updates(!settings.checks_updates()),
            Setting::Dual(system, line) => self.turn_dual(system, line, up),
            Setting::Boxes => settings.set_boxes(!settings.boxes()),
            Setting::ScanAtStart => settings.set_scans_at_start(!settings.scans_at_start()),
            Setting::ShowScan => settings.set_shows_scan(!settings.shows_scan()),
            Setting::ShowFps => settings.set_shows_fps(!settings.shows_fps()),
            Setting::MaskPopping => settings.set_masks_popping(!settings.masks_popping()),
            Setting::Confirm => settings.set_confirm(settings.confirm().next(up != Some(false))),
            Setting::DeadZone => {
                settings.set_dead_zone(step(&DEAD_ZONES, settings.dead_zone().into(), up) as u32)?;
                crate::input::set_dead_zone(settings.dead_zone());
                Ok(())
            }
            Setting::Cache => settings.set_cache(step(&CACHES, settings.cache(), up)),
            Setting::Reserve => settings.set_small_games(step(&RESERVES, reserve, up), small),
            Setting::Small => settings.set_small_games(reserve, step(&SMALLS, small, up)),
            Setting::Hold | Setting::Guide | Setting::Grips | Setting::Focus | Setting::Unplug => {
                let mut by = settings.pause_by();
                match setting {
                    Setting::Hold => by.hold = step(&HOLDS, by.hold.into(), up) as u32,
                    Setting::Guide => by.guide = !by.guide,
                    Setting::Grips => by.grips = !by.grips,
                    Setting::Unplug => by.unplug = by.unplug.next(up != Some(false)),
                    _ => by.focus = !by.focus,
                }
                settings.set_pause_by(by, !self.from_steam)
            }
            Setting::Colour(part) => {
                let all = look::COLOURS.len();
                self.set_colour(part, (look.colours[part] + if up == Some(false) { all - 1 } else { 1 }) % all)
            }
            Setting::Sound(sound) => {
                let now = look.sounds[sound];
                // Choosing it turns it off, or on again.
                let next = match up {
                    None if now > 0 => 0,
                    None => look::DEFAULT.sounds[sound],
                    Some(true) if self.is_fine() => (now + 1).min(100),
                    Some(false) if self.is_fine() => now.saturating_sub(1),
                    up => step(&VOLUMES, now as f64, up) as u32,
                };
                self.set_volume(sound, next)
            }
            _ => Ok(()),
        }
    }

    /// Is there something on this line that the Alt button deletes?
    /// `up`: None if it was chosen
    pub(super) fn change_web(&mut self, what: Web, up: Option<bool>) -> Result<(), String> {
        let mut now = self.settings.web();
        match what {
            Web::On => now.on = !now.on,
            Web::Display => now.display = webpad::turned(&webpad::Display::all().collect::<Vec<_>>(), now.display, up),
            Web::Scale => now.scale = webpad::turned(&webpad::SCALES, now.scale, up),
            Web::Rate => now.rate = webpad::turned(&webpad::RATES, now.rate, up),
            Web::Port | Web::Host => {}
        }
        self.settings.set_web(&now)
    }

    pub(super) fn reset_web(&mut self, what: Web) -> Result<(), String> {
        let (mut now, first) = (self.settings.web(), Settings::usual().web());
        match what {
            Web::On => now.on = first.on,
            Web::Port => now.port = first.port,
            Web::Host => now.host = first.host,
            Web::Display => now.display = first.display,
            Web::Scale => now.scale = first.scale,
            Web::Rate => now.rate = first.rate,
        }
        self.settings.set_web(&now)
    }

    /// Can Alt set it back to what is usual?
    fn resets(setting: Setting) -> bool {
        match setting {
            Setting::LookForUpdate | Setting::DiscardUpdate => false,
            Setting::RetroAchievements(what) => what.turns(),
            Setting::Open(_) | Setting::Folders | Setting::Bios | Setting::Disk | Setting::Rescan | Setting::Key(_) | Setting::Stress | Setting::Dns | Setting::Exit => false,
            _ => true,
        }
    }

    fn reset_setting(&mut self, setting: Setting) -> Result<(), String> {
        let (settings, usual) = (&self.settings, Settings::usual());
        match setting {
            Setting::RetroAchievements(what) => self.reset_ra(what),
            Setting::Web(what) => self.reset_web(what),
            Setting::Username | Setting::OwnColour => {
                let Some((dirs, _)) = disk::state() else { return Ok(()) };
                if setting == Setting::Username { identity::set_name(&dirs, "") } else { identity::set_colour(&dirs, None) }
            }
            #[cfg(target_os = "android")]
            Setting::Orientation => crate::android::orientation(Some("")).map(drop),
            #[cfg(target_os = "android")]
            Setting::InstallUpdates => settings.set_installs_updates(usual.installs_updates()),
            Setting::CheckUpdates => settings.set_checks_updates(usual.checks_updates()),
            Setting::Dual(system, line) => self.reset_dual(system, line),
            Setting::LookForUpdate | Setting::DiscardUpdate => Ok(()),
            Setting::Boxes => settings.set_boxes(usual.boxes()),
            Setting::ScanAtStart => settings.set_scans_at_start(usual.scans_at_start()),
            Setting::ShowScan => settings.set_shows_scan(usual.shows_scan()),
            Setting::ShowFps => settings.set_shows_fps(usual.shows_fps()),
            Setting::MaskPopping => settings.set_masks_popping(usual.masks_popping()),
            Setting::Confirm => settings.set_confirm(usual.confirm()),
            Setting::DeadZone => {
                settings.set_dead_zone(usual.dead_zone())?;
                crate::input::set_dead_zone(settings.dead_zone());
                Ok(())
            }
            Setting::Cache => settings.set_cache(usual.cache()),
            Setting::Reserve => settings.set_small_games(usual.small_games().0, settings.small_games().1),
            Setting::Small => settings.set_small_games(settings.small_games().0, usual.small_games().1),
            Setting::Hold | Setting::Guide | Setting::Grips | Setting::Focus | Setting::Unplug => {
                let (mut by, first) = (settings.pause_by(), usual.pause_by());
                match setting {
                    Setting::Hold => by.hold = first.hold,
                    Setting::Guide => by.guide = first.guide,
                    Setting::Grips => by.grips = first.grips,
                    Setting::Unplug => by.unplug = first.unplug,
                    _ => by.focus = first.focus,
                }
                settings.set_pause_by(by, !self.from_steam)
            }
            Setting::Colour(part) => self.set_colour(part, look::DEFAULT.colours[part]),
            Setting::Sound(sound) => self.set_volume(sound, look::DEFAULT.sounds[sound]),
            Setting::Open(_) | Setting::Folders | Setting::Bios | Setting::Disk | Setting::Rescan | Setting::Key(_) | Setting::Stress | Setting::Dns | Setting::Exit => Ok(()),
        }
    }

    fn set_colour(&mut self, part: usize, colour: usize) -> Result<(), String> {
        self.settings.set_colour(part, colour)?;
        look::set(self.settings.look());
        if part == look::BACKGROUND {
            self.home.iter_mut().for_each(Home::repaint);
            self.set_backdrop();
        }
        Ok(())
    }

    fn set_volume(&mut self, sound: usize, volume: u32) -> Result<(), String> {
        self.settings.set_sound(sound, volume)?;
        look::set(self.settings.look());
        self.menu.iter().for_each(|m| m.try_sound(sound));
        Ok(())
    }

    fn can_remove(&self, page: &Shown, line: usize) -> bool {
        match page {
            Shown::Folders => line < self.settings.folders().len(),
            Shown::Copies(kept) => line < self.usage.games(*kept).len(),
            Shown::Own(kind) => self.usage.own(*kind).get(line).is_some_and(|o| !o.folder),
            Shown::List(group @ (Group::RetroAchievements | Group::Service(_))) => match self.settings_lines(*group).get(line).map(|l| l.setting) {
                Some(Setting::Key(i)) => !self.secrets.get(keys()[i].0).is_empty(),
                _ => *group == Group::RetroAchievements && self.can_remove_ra(line),
            },
            _ => false,
        }
    }

    fn show_settings(&mut self, page: &Shown, line: usize, problem: &str) {
        let removable: Vec<bool> = (0..self.settings.folders().len().max(self.usage.games(true).len()).max(self.usage.games(false).len()).max(self.usage.saves.len()).max(self.usage.manuals.len()) + 64).map(|i| self.can_remove(page, i)).collect();
        let list = if let Shown::List(group) = page { self.settings_lines(*group) } else { Vec::new() };
        if self.menu.is_none() {
            return;
        }
        // The hint at the bottom, and the way out of a page
        let mut lines: Vec<(String, String, String)> = Vec::new();
        let mut looks = Vec::new();
        let mut own_colours: Vec<Option<String>> = Vec::new();
        // Of the same lines: does it work? And is there something else behind it than values?
        let mut works: Vec<(Option<bool>, bool)> = Vec::new();
        let mut resets: Vec<bool> = Vec::new();
        // Those that do not work now
        let mut off: Vec<usize> = Vec::new();
        let subtitle: &str;
        let mut text = String::new();
        match page {
            Shown::List(group) => {
                subtitle = match group {
                    Group::Cache => t!("Library: server cache"),
                    Group::DualScreen => t!("Emulation: dual screen"),
                    Group::Colours => t!("User Interface: colours"),
                    Group::Sounds => t!("User Interface: sounds"),
                    Group::Pause => t!("User Interface: suspend menu"),
                    group => group.name(),
                };
                let is_off = |setting| match setting {
                    Setting::Stress => self.netplay.is_some(),
                    Setting::Open(Group::Web) => cfg!(target_os = "android"),
                    Setting::Dual(system, 1) => !self.settings.dual_screen(system).layout.has_ratio(),
                    _ => false,
                };
                off = (0..list.len()).filter(|i| is_off(list[*i].setting)).collect();
                resets = list.iter().map(|l| Qt::resets(l.setting)).collect();
                works = list.iter().map(|l| (l.works, matches!(l.setting, Setting::Web(Web::Port | Web::Host)))).collect();
                if *group == Group::Web {
                    text = webpad::problem().unwrap_or_default();
                }
                own_colours = list.iter().map(|l| l.colour.clone()).collect();
                for line in list {
                    let opens = line.value == "...";
                    lines.push(if opens { (line.name + "...", String::new(), line.note) } else { (line.name, line.value, line.note) });
                    looks.push((line.swatch, line.level, line.mark));
                }
            }
            Shown::Hosts => {
                subtitle = t!("HTTP Gamepad: hostname");
                lines.push((t!("Enter manually...").into(), String::new(), if let Hostname::Typed(host) = self.settings.web().host { host } else { t!("A hostname or IP address").into() }));
                lines.extend(webpad::hosts().into_iter().map(|(_, name, note)| (name, String::new(), note)));
            }
            Shown::Folders => {
                subtitle = t!("Library: games folders");
                let folders = self.settings.folders();
                lines.extend(folder_names(&folders).into_iter().zip(&folders).map(|(name, f)| (name, String::new(), f.to_string_lossy().into_owned())));
                lines.push((t!("Add a folder...").into(), String::new(), t!("Subfolders are included").into()));
                lines.push((t!("Add a server...").into(), String::new(), t!("FTP, FTPS or SFTP").into()));
            }
            Shown::Browse(at) => {
                (subtitle, text) = (t!("Library: add a folder"), at.to_string_lossy().into_owned());
                lines.push((t!("Use this folder").into(), String::new(), t!("Subfolders are included").into()));
                lines.push((t!("Up").into(), String::new(), at.parent().map_or(t!("Top level").into(), |p| p.to_string_lossy().into_owned())));
                lines.extend(folders_in(at).iter().map(|f| (last_name(f), String::new(), String::new())));
            }
            #[cfg(target_os = "android")]
            Shown::Allow(folder) => {
                (subtitle, text) = (t!("Library: add a folder"), t!("{folder}\n\nAndroid does not let rfe read this folder yet. Turn on access to files for rfe in Android's settings, then come back.", folder = folder.display()));
                lines.push((t!("Open Android's settings").into(), String::new(), String::new()));
                lines.push((t!("Cancel").into(), String::new(), String::new()));
            }
            Shown::Remove(folder) => {
                (subtitle, text) = (t!("Library: games folders"), t!("Remove this games folder?\n{folder}\n\nNo files are deleted.", folder = folder.display()));
                lines.push((t!("Cancel").into(), String::new(), String::new()));
                lines.push((t!("Remove").into(), String::new(), String::new()));
                if crate::remote::is_remote(folder) {
                    lines.push((t!("Reconnect").into(), String::new(), t!("Enter credentials again").into()));
                }
            }
            Shown::Disk => {
                subtitle = t!("Library: disk usage");
                text = disk::summary(&self.usage);
                lines.extend(disk::KINDS.iter().zip(self.usage.sizes).map(|((kind, _), size)| (format!("{}{}", kind.name(), if kind.has_list() { "..." } else { "" }), disk::size_text(size), kind.note().into())));
            }
            Shown::Copies(kept) => {
                subtitle = if *kept { t!("Disk usage: kept games") } else { t!("Disk usage: cached games") };
                let games = self.usage.games(*kept);
                if games.is_empty() {
                    lines.push((t!("None").into(), String::new(), String::new()));
                }
                lines.extend(games.iter().map(|g| (g.name.clone(), disk::size_text(g.copy.size), disk::about(g))));
            }
            Shown::Own(kind) => {
                subtitle = kind.name();
                let all = self.usage.own(*kind);
                if all.is_empty() {
                    lines.push((t!("None").into(), String::new(), String::new()));
                }
                lines.extend(all.iter().map(|o| (o.name.clone(), disk::size_text(o.size), o.about.clone())));
            }
            Shown::OwnOne(kind, n) | Shown::OwnGone(kind, n) => {
                let asks = matches!(page, Shown::OwnGone(..));
                subtitle = kind.name();
                let Some(own) = self.usage.own(*kind).get(*n) else { return };
                let files: Vec<String> = own.files.iter().map(|f| f.display().to_string()).collect();
                text = format!("{}{} ({})\n\n{}", if asks { format!("{}\n\n", t!("Delete permanently?")) } else { String::new() }, own.name, disk::size_text(own.size), files.join("\n"));
                lines.push((if asks { t!("Cancel") } else { t!("Back") }.into(), String::new(), String::new()));
                if asks {
                    lines.push((t!("Delete").into(), String::new(), String::new()));
                } else if !own.folder {
                    lines.push((t!("Delete...").into(), String::new(), tn!("{n} file", "{n} files", files.len())));
                }
            }
            Shown::Bios => {
                subtitle = t!("BIOS files");
                if let Some((dirs, _)) = disk::state() {
                    let all = crate::bios::all(&dirs, &self.settings);
                    if all.is_empty() {
                        text = t!("No BIOS files in the games folders").into();
                    }
                    lines.extend(all.iter().map(|f| self.bios_line(&dirs, f)));
                }
            }
            Shown::Copy(kept, n) => {
                subtitle = if *kept { t!("Disk usage: kept games") } else { t!("Disk usage: cached games") };
                if let Some(game) = self.usage.games(*kept).get(*n) {
                    text = format!("{}\n{}", game.name, disk::size_text(game.copy.size));
                }
                lines.push((t!("Cancel").into(), String::new(), String::new()));
                lines.push((t!("Delete copy").into(), String::new(), t!("The file on the server is not affected").into()));
                if *kept {
                    lines.push((t!("Move to cache").into(), String::new(), t!("May be removed when the cache is full").into()));
                }
            }
        }
        // Only there to be read
        let own: Vec<bool> = if let (Shown::Bios, Some((dirs, _))) = (page, disk::state()) { crate::bios::all(&dirs, &self.settings).iter().map(|f| !remote::is_remote(&f.path)).collect() } else { Vec::new() };
        let fixed = |i: usize| own.get(i).is_some_and(|o| *o) || matches!(page, Shown::Disk if !disk::KINDS[i].0.has_list());
        let items = lines.iter().enumerate().map(|(i, (name, value, note))| {
            let (swatch, level, mark) = looks.get(i).copied().unwrap_or_default();
            Item { name, value: value.clone(), note: note.clone(), swatch, level, mark, colour: matches!(page, Shown::Disk).then(|| disk::KINDS[i].1).or(own_colours.get(i).and_then(|c| c.as_deref())), removable: removable.get(i).is_some_and(|r| *r), fixed: fixed(i) || off.contains(&i), grey: off.contains(&i), works: works.get(i).and_then(|w| w.0), still: works.get(i).is_some_and(|w| w.1), resets: resets.get(i).is_some_and(|r| *r), ..Default::default() }
        }).collect();
        // Only where something has a value
        let turns = matches!(page, Shown::Bios) || matches!(page, Shown::List(g) if !matches!(g, Group::Main | Group::Integrations | Group::Service(_)));
        let volumes = matches!(page, Shown::List(Group::Sounds));
        let actions = if matches!(page, Shown::Browse(_)) { 2 } else { 0 };
        let shares = if matches!(page, Shown::Disk) { self.usage.sizes.map(|s| s as f64).into() } else { Vec::new() };
        let Some(menu) = &mut self.menu else { return };
        menu.show(&Page { title: t!("Settings"), subtitle, text: &text, problem, items, actions, turns, volumes, shares, ..Default::default() });
        menu.point_at(line.min(lines.len().saturating_sub(1)));
    }

    /// Its name, whether it is kept, and what there is to know of it. As with games, `*`: not here yet
    fn bios_line(&self, dirs: &Dirs, file: &crate::bios::File) -> (String, String, String) {
        let name = file.inside.as_ref().map_or(file.path.as_path(), Path::new).file_name().unwrap_or_default().to_string_lossy();
        // For one in an archive that is the archive.
        let place = if file.inside.is_some() { &file.path } else { file.path.parent().unwrap_or(Path::new("")) };
        let console = gamechecker::systems::SYSTEMS.iter().find(|s| s.id == file.system).map_or(file.system, |s| s.name.as_str());
        let about = format!("{console} · {} · {}", disk::size_text(file.size), place.display());
        if !remote::is_remote(&file.path) {
            return (name.into_owned(), t!("Local").into(), about);
        }
        let here = Warm::new(dirs, 0).is_here(&file.path);
        let keep = self.keeps(dirs, &file.path);
        let value = match self.fetching.iter().find(|f| f.game == file.path && f.end.is_none()) {
            Some(fetch) => format!("{:.0}%", fetch.part() * 100.0),
            None if keep => t!("Keep: on").into(),
            None => t!("Keep: off").into(),
        };
        let state = match (keep, here) {
            (true, true) => t!("Stored permanently"),
            (true, false) => t!("Stored permanently once downloaded"),
            (false, true) => t!("Cached: may be removed when the cache is full"),
            (false, false) => t!("* Downloads now"),
        };
        (format!("{name}{}", if here || keep { "" } else { "*" }), value, format!("{state}\n{about}"))
    }

    /// Some(true): the games should be looked for again. None: rfe should close.
    fn run_settings(&mut self) -> Option<bool> {
        self.over_home(|qt| qt.settings_pages(Group::Main))
    }

    fn set_backdrop(&mut self) {
        let mut size = (1, 1);
        unsafe { rfq_menu_size(&mut size.0, &mut size.1) };
        if let Some(menu) = &mut self.menu {
            let colours = self.home.as_mut().map_or_else(|| look::now().scheme(), Home::scheme);
            menu.set_colours(Some(colours));
            menu.expect_size(size);
        }
    }

    /// Shows pages of the menu, with the main screen's colours behind them.
    fn over_home<T>(&mut self, pages: impl FnOnce(&mut Self) -> T) -> T {
        if self.menu.is_none() {
            return pages(self);
        }
        self.set_backdrop();
        self.answers.clear();
        let result = pages(self);
        if let Some(menu) = &mut self.menu {
            menu.set_colours(None);
        }
        result
    }

    /// `start`: where they begin, and where Back leaves them
    pub(super) fn settings_pages(&mut self, start: Group) -> Option<bool> {
        let mut page = Shown::List(start);
        self.show_settings(&page, 0, "");
        let mut scanning = self.is_scanning();
        let mut looked = Instant::now();
        let mut web = (None, None);
        loop {
            if self.poll().quit {
                return None;
            }
            if let Some((_, folders)) = self.scan.take_if(|s| s.0.is_complete()) {
                self.searched = folders;
            }
            let Some(answer) = self.answer() else {
                // That may have come to its end, or the folders are others now.
                if scanning != self.is_scanning() {
                    scanning = !scanning;
                    if matches!(page, Shown::List(Group::Main | Group::Library)) {
                        let line = self.menu.as_ref().map_or(0, |m| m.selected());
                        self.show_settings(&page, line, "");
                    }
                }
                if matches!(page, Shown::List(Group::Web)) && looked.elapsed() > Duration::from_millis(200) {
                    looked = Instant::now();
                    let now = (self.web_works(), webpad::problem());
                    if now != web {
                        web = now;
                        let line = self.menu.as_ref().map_or(0, |m| m.selected());
                        self.show_settings(&page, line, "");
                    }
                }
                if matches!(page, Shown::Bios) && looked.elapsed() > Duration::from_millis(500) {
                    looked = Instant::now();
                    if let Some((dirs, _)) = disk::state() {
                        let before = self.fetching.clone();
                        let news = self.look_after_fetches(&dirs, &[]);
                        if !self.is_scanning() {
                            self.fetch_wanted(&dirs);
                        }
                        if self.fetching != before || !news.is_empty() {
                            let line = self.menu.as_ref().map_or(0, |m| m.selected());
                            self.show_settings(&page, line, &news.join("\n"));
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(8));
                continue;
            };
            let mut problem = String::new();
            let mut line = 0;
            page = match (page, answer) {
                (Shown::List(group), Answer::Back) if group == start || group == Group::Main => return Some(false),
                (Shown::List(group), Answer::Back) => {
                    line = self.settings_lines(group.parent()).iter().position(|l| l.setting == Setting::Open(group)).unwrap_or(0);
                    Shown::List(group.parent())
                }
                (Shown::List(group), answer @ (Answer::Line(n) | Answer::Turn(n, _))) => {
                    line = n;
                    let Some(setting) = self.settings_lines(group).get(n).map(|l| l.setting) else {
                        page = Shown::List(group);
                        continue;
                    };
                    let up = if let Answer::Turn(_, up) = answer { Some(up) } else { None };
                    match setting {
                        Setting::Open(_) | Setting::Folders | Setting::Bios | Setting::Disk | Setting::Rescan | Setting::Key(_) | Setting::Username | Setting::Stress | Setting::Dns | Setting::Exit if up.is_some() => {
                            page = Shown::List(group);
                            continue;
                        }
                        Setting::Open(other) => {
                            line = 0;
                            Shown::List(other)
                        }
                        Setting::Folders => {
                            line = 0;
                            Shown::Folders
                        }
                        Setting::Bios => {
                            line = 0;
                            self.retried.clear();
                            Shown::Bios
                        }
                        Setting::Disk => match self.wait(t!("Calculating disk usage"), &Default::default(), disk::usage) {
                            Some(usage) => {
                                (self.usage, line) = (usage, 0);
                                Shown::Disk
                            }
                            None if self.closing => return None,
                            None => Shown::List(group),
                        },
                        Setting::Rescan => return Some(true),
                        Setting::RetroAchievements(what) => {
                            if up.is_none() || what.turns() {
                                problem = self.change_ra(what).err().unwrap_or_default();
                            }
                            if self.closing {
                                return None;
                            }
                            Shown::List(group)
                        }
                        Setting::Key(i) => {
                            let (secret, name, _, from) = keys()[i];
                            // Nothing entered: nothing changed.
                            if let Some(key) = self.type_in(&format!("{name}: {}", t!("API Key")), from, "", None).filter(|k| !k.trim().is_empty()) {
                                problem = self.save_key(secret, &key).err().unwrap_or_default();
                            }
                            if self.closing {
                                return None;
                            }
                            Shown::List(group)
                        }
                        Setting::Username => {
                            let Some((dirs, _)) = disk::state() else { return Some(false) };
                            problem = self.type_username(&dirs).err().unwrap_or_default();
                            if self.closing {
                                return None;
                            }
                            Shown::List(group)
                        }
                        Setting::Dns => {
                            self.run_dns();
                            if self.closing {
                                return None;
                            }
                            Shown::List(group)
                        }
                        Setting::Stress => {
                            let begun = self.netplay.is_none() && self.run_stress();
                            if self.closing {
                                return None;
                            }
                            if begun {
                                return Some(false);
                            }
                            Shown::List(group)
                        }
                        Setting::Web(Web::Port | Web::Host) if up.is_some() => {
                            page = Shown::List(group);
                            continue;
                        }
                        Setting::Web(Web::Host) => {
                            let now = self.settings.web().host;
                            line = webpad::hosts().iter().position(|h| h.0 == now).map_or(0, |i| i + 1);
                            Shown::Hosts
                        }
                        Setting::Web(Web::Port) => {
                            let mut now = self.settings.web();
                            if let Some(typed) = self.type_in(t!("Port"), &t!("Default: {port}", port = webpad::PORT), "", Some(&now.port.to_string())) {
                                problem = webpad::Config::port_from(&typed).and_then(|port| {
                                    now.port = port;
                                    self.settings.set_web(&now)
                                }).err().unwrap_or_default();
                            }
                            if self.closing {
                                return None;
                            }
                            Shown::List(group)
                        }
                        Setting::DiscardUpdate => {
                            if let (None, Some((dirs, _))) = (up, disk::state()) {
                                crate::releases::discard(&dirs);
                                line = line.saturating_sub(1);
                            }
                            Shown::List(group)
                        }
                        Setting::LookForUpdate => {
                            if let (None, Some((dirs, _))) = (up, disk::state()) {
                                problem = self.look_for_update(&dirs).err().unwrap_or_default();
                            }
                            if self.closing {
                                return None;
                            }
                            Shown::List(group)
                        }
                        Setting::Exit => return None,
                        setting => {
                            problem = self.change_setting(setting, up).err().unwrap_or_default();
                            Shown::List(group)
                        }
                    }
                }
                (Shown::List(group), Answer::Reset(n)) => {
                    line = n;
                    if let Some(setting) = self.settings_lines(group).get(n).map(|l| l.setting) {
                        problem = self.reset_setting(setting).err().unwrap_or_default();
                    }
                    if self.closing {
                        return None;
                    }
                    Shown::List(group)
                }
                (Shown::List(group @ (Group::RetroAchievements | Group::Service(_))), Answer::Remove(n)) => {
                    problem = match self.settings_lines(group).get(n).map(|l| l.setting) {
                        Some(Setting::Key(i)) => self.save_key(keys()[i].0, ""),
                        _ => self.remove_ra(n),
                    }.err().unwrap_or_default();
                    line = n;
                    Shown::List(group)
                }
                (Shown::Hosts, Answer::Line(n)) => {
                    let mut now = self.settings.web();
                    let chosen = if n == 0 {
                        let typed = if let Hostname::Typed(host) = &now.host { host.clone() } else { String::new() };
                        let typed = self.type_in(t!("Hostname"), t!("A name or an address, with a port if it is another one"), "", Some(&typed));
                        if self.closing {
                            return None;
                        }
                        typed.map(|t| webpad::Config::host_from(&t))
                    } else {
                        webpad::hosts().into_iter().nth(n - 1).map(|h| Ok(h.0))
                    };
                    match chosen {
                        // Nothing was entered.
                        None => Shown::Hosts,
                        Some(host) => {
                            problem = host.and_then(|host| {
                                now.host = host;
                                self.settings.set_web(&now)
                            }).err().unwrap_or_default();
                            line = 2;
                            if problem.is_empty() { Shown::List(Group::Web) } else {
                                line = 0;
                                Shown::Hosts
                            }
                        }
                    }
                }
                (Shown::Hosts, _) => {
                    line = 2;
                    Shown::List(Group::Web)
                }
                (Shown::Folders, Answer::Remove(n)) => {
                    line = 1;
                    self.settings.folders().get(n).map_or(Shown::Folders, |f| Shown::Remove(f.clone()))
                }
                // One that is kept was asked for, and may be large.
                (Shown::Copies(true), Answer::Remove(n)) => {
                    line = 1;
                    Shown::Copy(true, n)
                }
                (Shown::Copies(false), Answer::Remove(n)) => {
                    problem = self.usage.games(false).get(n).and_then(|g| disk::remove(&g.copy, false).err()).unwrap_or_default();
                    self.usage.renew();
                    line = n;
                    Shown::Copies(false)
                }
                (Shown::Folders, Answer::Line(n)) => match self.settings.folders().get(n) {
                    Some(folder) => Shown::Remove(folder.clone()),
                    None if n > self.settings.folders().len() => {
                        match self.add_server(None) {
                            Ok(true) => self.menu.iter().for_each(Menu::saved),
                            Ok(false) => {}
                            Err(e) => problem = e,
                        }
                        if self.closing {
                            return None;
                        }
                        line = usize::MAX;
                        Shown::Folders
                    }
                    None => {
                        #[cfg(target_os = "android")]
                        let next = self.choose_folder().unwrap_or_else(|e| {
                            problem = e;
                            Shown::Folders
                        });
                        #[cfg(not(target_os = "android"))]
                        let next = Shown::Browse(std::env::var_os("HOME").map_or("/".into(), PathBuf::from));
                        if self.closing {
                            return None;
                        }
                        if matches!(next, Shown::Folders) {
                            line = n;
                        }
                        next
                    }
                },
                (Shown::Folders, Answer::Back) => Shown::List(Group::Library),
                (Shown::Bios, answer @ (Answer::Line(_) | Answer::Turn(..))) => {
                    let n = if let Answer::Line(n) | Answer::Turn(n, _) = answer { n } else { 0 };
                    line = n;
                    if let Some((dirs, _)) = disk::state() {
                        let file = crate::bios::all(&dirs, &self.settings).into_iter().nth(n).filter(|f| remote::is_remote(&f.path));
                        problem = file.and_then(|f| self.switch_keep(&dirs, &f.path).err()).unwrap_or_default();
                    }
                    Shown::Bios
                }
                (Shown::Bios, _) => {
                    line = self.settings_lines(Group::Library).iter().position(|l| l.setting == Setting::Bios).unwrap_or(0);
                    Shown::List(Group::Library)
                }
                (Shown::Disk, Answer::Line(n)) if matches!(disk::KINDS[n].0, disk::Kind::Saves | disk::Kind::Manuals) => Shown::Own(disk::KINDS[n].0),
                (Shown::Own(kind), answer @ (Answer::Line(n) | Answer::Remove(n))) if n < self.usage.own(kind).len() => {
                    if matches!(answer, Answer::Remove(_)) { Shown::OwnGone(kind, n) } else { Shown::OwnOne(kind, n) }
                }
                (Shown::Own(kind), _) => {
                    line = kind as usize;
                    Shown::Disk
                }
                (Shown::OwnOne(kind, n), Answer::Line(1)) => Shown::OwnGone(kind, n),
                (Shown::OwnOne(kind, n), _) => {
                    line = n;
                    Shown::Own(kind)
                }
                (Shown::OwnGone(kind, n), answer) => {
                    if let (Answer::Line(1), Some(own)) = (answer, self.usage.own(kind).get(n)) {
                        problem = disk::delete(own).err().unwrap_or_default();
                        self.usage.renew();
                    }
                    line = n;
                    Shown::Own(kind)
                }
                (Shown::Disk, Answer::Line(n)) if disk::KINDS[n].0.has_list() => Shown::Copies(disk::KINDS[n].0 == disk::Kind::Kept),
                (Shown::Disk, Answer::Line(n)) => {
                    line = n;
                    Shown::Disk
                }
                (Shown::Disk, _) => {
                    line = self.settings_lines(Group::Library).iter().position(|l| l.setting == Setting::Disk).unwrap_or(0);
                    Shown::List(Group::Library)
                }
                (Shown::Copies(kept), Answer::Line(n)) if n < self.usage.games(kept).len() => Shown::Copy(kept, n),
                (Shown::Copies(kept), _) => {
                    line = kept as usize;
                    Shown::Disk
                }
                (Shown::Copy(kept, n), answer) => {
                    if let (Answer::Line(what @ 1..), Some(game)) = (answer, self.usage.games(kept).get(n).cloned()) {
                        let lost = what == 2 && disk::needs_keeping(&game.copy);
                        let agreed = !lost || self.agrees_to_lose(&game.name);
                        if self.closing {
                            return None;
                        }
                        if agreed {
                            problem = disk::remove(&game.copy, what == 2 && !lost).err().unwrap_or_default();
                        }
                        self.usage.renew();
                    }
                    line = n;
                    Shown::Copies(kept)
                }
                (Shown::Remove(folder), answer) => {
                    if answer == Answer::Line(2) {
                        match self.add_server(Some(&folder)) {
                            // The games are looked for right away.
                            Ok(true) => return Some(true),
                            Ok(false) => {}
                            Err(e) => problem = e,
                        }
                        if self.closing {
                            return None;
                        }
                    }
                    if answer == Answer::Line(1) {
                        problem = self.settings.set_folder(&folder.to_string_lossy(), false).err().unwrap_or_default();
                    }
                    Shown::Folders
                }
                #[cfg(target_os = "android")]
                (Shown::Allow(folder), Answer::Line(0)) => {
                    let progress = std::sync::Arc::<crate::cores::Progress>::default();
                    let stop = progress.clone();
                    problem = match self.wait(t!("Waiting for Android"), &progress, move || crate::android::ask_to_read_folders(&stop.cancel)) {
                        Some(Ok(true)) => self.add_folder(&folder).err().unwrap_or_default(),
                        Some(Ok(false)) => t!("Android did not permit it.").into(),
                        Some(Err(e)) => e,
                        None => String::new(),
                    };
                    if self.closing {
                        return None;
                    }
                    line = usize::MAX;
                    Shown::Folders
                }
                #[cfg(target_os = "android")]
                (Shown::Allow(_), _) => Shown::Folders,
                (Shown::Browse(at), Answer::Line(0)) => {
                    problem = self.add_folder(&at).err().unwrap_or_default();
                    line = usize::MAX;
                    Shown::Folders
                }
                (Shown::Browse(at), Answer::Line(1)) => {
                    let up = at.parent().map_or(at.clone(), Path::to_path_buf);
                    // The hand is on where they came from.
                    line = folders_in(&up).iter().position(|f| *f == at).map_or(0, |i| i + 2);
                    Shown::Browse(up)
                }
                (Shown::Browse(at), Answer::Line(n)) => Shown::Browse(folders_in(&at).into_iter().nth(n - 2).unwrap_or(at)),
                (Shown::Browse(_), Answer::Back) => Shown::Folders,
                (same, _) => same,
            };
            self.show_settings(&page, line, &problem);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortening() {
        assert_eq!([shortened("Pokémon", 7), shortened("The Legend of Zelda", 5), shortened("", 5)], ["Pokémon", "The…", ""]);
    }

    #[test]
    fn steps() {
        let go = |now, up| step(&CACHES, now, up);
        assert_eq!((go(4.0, Some(true)), go(4.0, Some(false)), go(4.0, None)), (8.0, 2.0, 8.0));
        // At the ends, and from what was set elsewhere
        assert_eq!((go(256.0, Some(true)), go(256.0, None), go(0.0, Some(false))), (256.0, 0.0, 0.0));
        assert_eq!((go(5.5, Some(false)), go(5.5, Some(true)), go(0.5, Some(false)), go(999.0, Some(true))), (4.0, 8.0, 0.0, 999.0));
    }

    #[test]
    fn sizes() {
        assert_eq!([0.0, 0.5, 4.0, 128.0, 1024.0, 1536.0].map(size_text), ["0 MiB", "512 KiB", "4 MiB", "128 MiB", "1 GiB", "1.5 GiB"]);
    }

    #[test]
    fn folders() {
        let root = std::env::temp_dir().join(format!("rfe-folders-{}", std::process::id()));
        for name in ["b", "A", ".hidden"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::write(root.join("file"), "").unwrap();
        assert_eq!(folders_in(&root).iter().map(|f| last_name(f)).collect::<Vec<_>>(), ["A", "b"]);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!((last_name(Path::new("/")).as_str(), folders_in(Path::new("/nonexistent")).len()), ("/", 0));
    }

    #[test]
    fn names_of_folders() {
        let folders: Vec<PathBuf> = ["ftp://vault/~", "sftp://nas/media/games", "ftp://me@NAS:2121/roms", "/home/me/roms", "ftps://other/"].map(PathBuf::from).into();
        assert_eq!(folder_names(&folders), ["vault", "nas/media/games", "nas/roms", "roms", "other"]);
    }
}
