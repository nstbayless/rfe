//! A game's pages for cheats, hacks and patches, in both interfaces.
use super::*;
use crate::cheats::{self, Cheat, Device};
use crate::cores::Progress;
use crate::hacks::{self, Hack, Row, There};
use crate::home::Line;
use super::home_screen::Group;
use super::servers::Later;
use crate::library::Entry;
use crate::patches::Sums;
use crate::plaza::{matches, Details, Plaza};
use crate::remote::{is_remote, Address, Server};
use crate::warm::Warm;
use std::sync::Arc;

/// How many hacks a game has on, and of how many, for the desktop window's menu. Below 0: it cannot have any.
#[no_mangle]
extern "C" fn rfe_hacks(game: *const c_char, all: &mut c_int) -> c_int {
    let path = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(game) }.to_bytes()));
    let Some((dirs, games)) = crate::disk::state() else { return -1 };
    let Some(game) = games.iter().find(|g| g.path == path).filter(|g| hacks::has_any(&g.system)) else { return -1 };
    let hacks = hacks::all(&Settings::new(dirs.settings.clone()), &dirs, &game.system, path, &[]);
    *all = hacks.len() as c_int;
    hacks.iter().filter(|h| h.on).count() as c_int
}

/// Before what is in the line above. (Lines are trimmed of other spaces.)
const INDENT: &str = "\u{a0}\u{a0}\u{a0}\u{a0}";

/// A page of things to turn on and off
#[derive(Default)]
struct Switches<'a> {
    title: &'a str,
    text: &'a str,
    problem: &'a str,
    /// Name, note, whether it is on (None: it only is about the next ones), and whether it can be deleted
    lines: Vec<(String, String, Option<bool>, bool)>,
    /// More about them, and whether they are of no use here. Empty: nothing for any
    about: Vec<(String, bool)>,
    /// Their order counts, and can be changed.
    movable: bool,
    /// What adds another one is called this, and the note to it.
    add: Option<(&'a str, &'a str)>,
    /// Folders that the desktop window can open. What is in them may then be other than before.
    places: &'a [PathBuf],
    changed: Option<&'a dyn Fn() -> bool>,
    /// Is something here that was looked up meanwhile?
    arrived: Option<&'a dyn Fn() -> bool>,
}

/// Ends a download when its page does.
struct Stop(Arc<Progress>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// What a row is, also when there are others
fn key_of(all: &[Hack], row: &Row) -> (String, Option<usize>) {
    match *row {
        Row::Pack(i) => (all[i].pack().unwrap_or_default().into(), None),
        Row::Hack(i) => (all[i].id.clone(), None),
        Row::Text(i, n) => (all[i].id.clone(), Some(n)),
    }
}

enum Did {
    Back,
    Switch(usize),
    Move(usize, usize),
    Add,
    Remove(usize),
    /// Something else did.
    Refresh,
    /// See `arrived`. Where the hand is; None: at what adds another one
    Arrived(Option<usize>),
}

fn on_off(on: bool) -> &'static str {
    if on { t!("On") } else { t!("Off") }
}

/// The game's file, if it is on this machine
pub(super) fn file_of(dirs: &Dirs, path: &Path) -> Option<PathBuf> {
    if let Some(both) = crate::lockon::find(path) {
        return Some(both.path.clone());
    }
    let warm = Warm::new(dirs, 0);
    if is_remote(path) { warm.places(path).find(|p| warm.is_here(path) && p.is_file()) } else { Some(path.to_path_buf()) }
}

/// What a BPS patch is for, and what there is. `reads`: that is still being looked up.
fn about_sums(wanted: Option<u32>, sums: Option<&Sums>, here: bool, reads: bool) -> String {
    let expected = wanted.map_or(t!("unknown").into(), |w| format!("{w:08X}"));
    let actual = match sums {
        Some(s) if wanted.is_some_and(|w| s.is_converted(w)) => t!("{crc} (matches after conversion)", crc = format!("{:08X}", s.own)),
        Some(s) => format!("{:08X}", s.own),
        None if reads => t!("Reading ROM...").into(),
        None if here => t!("unknown").into(),
        None => t!("not downloaded").into(),
    };
    t!("Expected ROM CRC32: {expected}. This ROM: {actual}", expected, actual)
}

/// The checksums of the ROM, if it is here. Those of discs take a while.
fn sums_of(dirs: &Dirs, game: &Entry) -> Later<Option<Sums>> {
    let Some(target) = file_of(dirs, &game.path).map(|f| hacks::target(&f)) else { return Later::none() };
    let system = game.system.clone();
    Later::start(move || hacks::sums(&system, &target))
}

/// The ROM itself, if it is one that may be compared with a checksum
fn rom_of(dirs: &Dirs, path: &Path) -> Option<Vec<u8>> {
    const MOST: u64 = 128 << 20;
    let file = file_of(dirs, path)?;
    match gamechecker::readers::archive_entries(&file) {
        Some(entries) => {
            let largest = entries.iter().max_by_key(|e| e.size).filter(|e| e.size <= MOST)?;
            let mut data = Vec::new();
            largest.stream(&mut |b| data.extend_from_slice(b)).ok()?;
            Some(data)
        }
        None => std::fs::metadata(&file).ok().filter(|m| m.len() <= MOST).and_then(|_| std::fs::read(&file).ok()),
    }
}

impl Qt {
    fn show_switches(&mut self, page: &Switches, at: usize) {
        self.answers.clear();
        let above = page.add.is_some() as usize;
        if let Some(menu) = &mut self.menu {
            let (title, subtitle) = page.title.split_once('\n').unwrap_or((page.title, ""));
            let mut items: Vec<Item> = page.add.iter().map(|(name, note)| Item { name, note: note.to_string(), ..Default::default() }).collect();
            items.extend(page.lines.iter().enumerate().map(|(i, (name, note, on, own))| {
                let (about, grey) = page.about.get(i).cloned().unwrap_or_default();
                let note = [note.clone(), about].into_iter().filter(|n| !n.is_empty()).collect::<Vec<_>>().join(" - ");
                // One that is on can still be turned off.
                Item { name, note, value: on.map_or(String::new(), |on| on_off(on).into()), removable: *own, grey, fixed: grey && *on == Some(false), ..Default::default() }
            }));
            menu.show(&Page { title, subtitle, text: page.text, problem: page.problem, items, actions: above, turns: !page.lines.is_empty(), movable: page.movable, ..Default::default() });
            menu.point_at(at + above);
            return;
        }
        let items = page.lines.iter().map(|(name, note, _, _)| Item { name, note: note.clone(), ..Default::default() }).collect();
        self.show(page.title, page.text, page.problem, items, Some(t!("Toggle")));
        let on: String = page.lines.iter().map(|l| match l.2 { Some(true) => '1', Some(false) => '0', None => '-' }).collect();
        unsafe {
            rfq_checks(c(&on).as_ptr(), page.movable, c(page.add.unwrap_or_default().0).as_ptr());
            for (i, (about, grey)) in page.about.iter().enumerate() {
                rfq_about(i as c_int, c(about).as_ptr(), *grey);
            }
            rfq_places(c(&lines_of(page.places)).as_ptr());
            rfq_select(at as c_int);
        }
    }

    /// What is done on such a page. None: the window was closed
    fn switched(&mut self, page: &Switches) -> Option<Did> {
        let above = page.add.is_some() as usize;
        let mut looked = Instant::now();
        loop {
            if self.poll().quit {
                return None;
            }
            if self.menu.is_none() && looked.elapsed() > Duration::from_secs(1) {
                looked = Instant::now();
                if page.changed.is_some_and(|changed| changed()) {
                    return Some(Did::Refresh);
                }
            }
            match self.answer() {
                Some(Answer::Back) => return Some(Did::Back),
                Some(Answer::Line(0)) if above > 0 && self.menu.is_some() => return Some(Did::Add),
                Some(Answer::Add(_)) if above > 0 => return Some(Did::Add),
                // In the desktop window that is a button and no line.
                Some(answer) => {
                    let above = if self.menu.is_some() { above } else { 0 };
                    match answer {
                        Answer::Line(n) | Answer::Turn(n, _) if n >= above => return Some(Did::Switch(n - above)),
                        Answer::Remove(n) | Answer::Clear(n) if n >= above && page.lines.get(n - above).is_some_and(|l| l.3) => return Some(Did::Remove(n - above)),
                        Answer::Moved(from, to) if from >= above && to >= above => return Some(Did::Move(from - above, to - above)),
                        _ => {}
                    }
                }
                None if page.arrived.is_some_and(|arrived| arrived()) && !self.menu.as_ref().is_some_and(Menu::is_moving) => {
                    let above = if self.menu.is_some() { above } else { 0 };
                    return Some(Did::Arrived(self.pointed().checked_sub(above)));
                }
                None => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    /// A line is on or off now: nothing else on its page has changed.
    fn mark(&mut self, page: &Switches, line: usize, on: bool) {
        match &mut self.menu {
            Some(menu) => menu.set_value(line + page.add.is_some() as usize, on_off(on)),
            // The box may have been ticked for something that did not work.
            None => unsafe { rfq_check(line as c_int, on) },
        }
    }

    pub(super) fn show_hacks(&mut self, dirs: &Dirs, game: &Entry) -> Result<(), String> {
        let (system, rom) = (game.system.as_str(), game.path.as_path());
        let title = format!("{}\n{}", self.title_of(game), t!("Cheats, Hacks, & Patches"));
        let mut problem = String::new();
        let mut at = 0;
        loop {
            let there = self.far_hacks.get(rom).cloned().unwrap_or_default();
            let all = hacks::all(&self.settings, dirs, system, rom, &there);
            let line = |name: &str, value: String, note: String, count: usize| Line { name: name.into(), value, note, count, ..Default::default() };
            let on = all.iter().filter(|h| h.on).count();
            let mut lines = vec![
                line(t!("Toggle Hacks..."), hacks::applied(on, all.len()), t!("Enable and reorder").into(), on),
                line(t!("Download Hacks..."), String::new(), "Romhack Plaza".into(), 0),
            ];
            let core = self.core_of(dirs, game);
            let kinds = cheats::devices(system);
            for kind in kinds {
                let note = match core.filter(|c| !cheats::does_cheats(c.id)) {
                    Some(core) => t!("{core} does not support cheats", core = core.name),
                    None => t!("Enable and add codes").into(),
                };
                lines.push(line(&format!("{}...", cheats::device_name(*kind, system)), String::new(), note, cheats::count(&self.settings, system, rom, *kind)));
            }
            let Some((n, _)) = self.pick_at(&title, "", &problem, &lines, at, false) else { return Ok(()) };
            at = n;
            let result = match n {
                0 => self.switch_hacks(dirs, game, ""),
                1 => self.find_hacks(dirs, game),
                n => self.show_cheats(dirs, game, kinds[n - 2]),
            };
            if self.closing {
                return Ok(());
            }
            problem = result.err().unwrap_or_default();
        }
    }

    /// The patches next to a game on its server. None: the user did not want to wait.
    fn far_hacks(&mut self, rom: &Path) -> Result<Option<Vec<There>>, String> {
        let Some(address) = Address::of(rom) else { return Ok(Some(Vec::new())) };
        let Some(mut server) = self.connect(&address)? else { return Ok(None) };
        let title = t!("Connecting to {server} ...", server = address.server());
        let found = self.wait(&title, &Arc::default(), move || {
            server.hurry();
            hacks::there(&mut *server, &address)
        });
        found.transpose().map_err(|e| e.to_string())
    }

    fn switch_hacks(&mut self, dirs: &Dirs, game: &Entry, news: &str) -> Result<(), String> {
        let mut news = news.to_string();
        let (system, rom) = (game.system.as_str(), game.path.as_path());
        let title = format!("{}\n{}", self.title_of(game), t!("Toggle Hacks"));
        // What there is on its server is only looked up now, and once. Meanwhile there are those that are here.
        let mut looking = if self.far_hacks.contains_key(rom) { Later::none() } else { self.look_there(rom, hacks::there) };
        let mut failed = String::new();
        let mut all = hacks::all(&self.settings, dirs, system, rom, self.far_hacks.get(rom).map_or(&[], Vec::as_slice));
        let mut server: Option<Box<dyn Server>> = None;
        let own = hacks::folder(dirs, rom);
        // None: nobody has asked yet.
        let mut summing: Option<Later<Option<Sums>>> = None;
        let mut sums: Option<Sums> = None;
        let here = file_of(dirs, rom).is_some();
        // By their ids: archives take a while to read.
        let mut wanted: HashMap<String, Option<u32>> = HashMap::new();
        let mut problem = hacks::can_patch(rom).err().unwrap_or_default();
        let mut at = 0;
        // Which one the hand is to be at, wherever that is now
        let mut wants = all.iter().find(|h| h.on).map(|h| (h.id.clone(), None));
        let mut at_add = false;
        loop {
            if let Some(found) = looking.take() {
                match found {
                    Ok(found) => drop(self.far_hacks.insert(rom.into(), found)),
                    Err(e) => failed = e,
                }
                all = hacks::all(&self.settings, dirs, system, rom, self.far_hacks.get(rom).map_or(&[], Vec::as_slice));
            }
            if all.iter().any(|h| h.bps) {
                sums = sums.or(summing.get_or_insert_with(|| sums_of(dirs, game)).take().flatten());
            }
            let reads = summing.as_ref().is_some_and(Later::is_coming);
            if let Some(wants) = wants.take() {
                at = hacks::rows(&all).iter().position(|r| key_of(&all, r) == wants).unwrap_or(at);
            }
            let there = self.far_hacks.get(rom).cloned().unwrap_or_default();
            let there = there.as_slice();
            let server_name = self.server_name(rom);
            let folders = hacks::folders(dirs, rom, there);
            let mut text = Vec::new();
            text.extend([&news, &failed].into_iter().filter(|n| !n.is_empty()).cloned());
            text.extend(looking.is_coming().then(|| t!("Looking for hacks on {server}...", server = server_name)));
            match folders.as_slice() {
                [] => text.push(t!("No hack directory").into()),
                // The desktop window has them on their own, with buttons.
                all if self.menu.is_some() => {
                    text.push(t!("Reading hacks from:").into());
                    text.extend(all.iter().map(|f| f.display().to_string()));
                }
                _ => {}
            }
            for hack in all.iter().filter(|h| h.bps) {
                wanted.entry(hack.id.clone()).or_insert_with(|| hacks::wanted(hack, there));
            }
            // Until that is known, none of them can be turned on.
            let fits = |h: &Hack| !h.bps || !reads && wanted.get(&h.id).copied().flatten().zip(sums.as_ref()).is_none_or(|(w, s)| s.fits(w));
            text.push(if all.is_empty() { t!("No patches found (IPS, BPS, UPS, xdelta, PPF, APS, zip, 7z)") } else if all.iter().any(|h| h.bps) { t!("Applied from top to bottom, BPS first. Only one BPS patch can be enabled. Each patch set has its own saves.") } else { t!("Applied from top to bottom. Each patch set has its own saves.") }.into());
            let place = own.display().to_string();
            let known: Vec<String> = all.iter().map(|h| h.id.clone()).collect();
            let settings = self.settings.clone();
            let changed = || {
                let now = hacks::all(&settings, dirs, system, rom, there);
                now.len() != known.len() || now.iter().any(|h| !known.contains(&h.id)) || hacks::folders(dirs, rom, there) != folders
            };
            let rows = hacks::rows(&all);
            let folder = |of: &str| if folders.len() > 1 { of.to_string() } else { of.split_once('/').map_or(String::new(), |f| f.1.into()) };
            let mut lines: Vec<_> = rows.iter().map(|row| match *row {
                Row::Text(i, n) => (format!("{INDENT}{}", all[i].texts[n]), String::new(), None, false),
                Row::Pack(i) => {
                    let (place, name) = all[i].pack().and_then(|p| p.rsplit_once('/')).unwrap_or_default();
                    (name.to_string(), folder(place), None, false)
                }
                Row::Hack(i) => {
                    let h = &all[i];
                    if let Some(inside) = h.pack().and_then(|p| h.id.get(p.len() + 1..)) {
                        return (format!("{INDENT}{inside}"), String::new(), Some(h.on), false);
                    }
                    let mut note: Vec<String> = Some(folder(h.folder())).filter(|f| !f.is_empty()).into_iter().collect();
                    note.extend(h.file.is_none().then(|| t!("on {server}", server = server_name)));
                    (h.name().to_string(), note.join(" - "), Some(h.on), false)
                }
            }).collect();
            let add = folders.is_empty().then(|| (t!("Create Hack Directory"), place.as_str()));
            let about = rows.iter().map(|row| match *row {
                Row::Hack(i) if all[i].bps => (about_sums(wanted.get(&all[i].id).copied().flatten(), sums.as_ref(), here, reads), !fits(&all[i])),
                _ => Default::default(),
            }).collect();
            if !failed.is_empty() {
                lines.push((t!("Connect to {server}...", server = server_name), String::new(), None, false));
            }
            let arrived = || looking.is_here() || summing.as_ref().is_some_and(Later::is_here);
            let page = Switches { title: &title, text: &text.join("\n"), problem: &problem, lines, about, movable: self.menu.is_none() || !all.is_empty(), add, places: &folders, changed: Some(&changed), arrived: Some(&arrived) };
            self.show_switches(&page, at);
            if let Some(menu) = self.menu.as_mut().filter(|_| std::mem::take(&mut at_add)) {
                menu.point_at(0);
            }
            // Until the page has to be another one
            loop {
                match self.switched(&page) {
                    None | Some(Did::Back) => return Ok(()),
                    Some(Did::Arrived(line)) => {
                        problem = String::new();
                        at_add = line.is_none();
                        at = line.unwrap_or(0);
                        wants = rows.get(at).map(|r| key_of(&all, r));
                        break;
                    }
                    // Its server, now with whatever that asks for
                    Some(Did::Switch(row)) if row == rows.len() && !failed.is_empty() => {
                        at = row;
                        match self.far_hacks(rom) {
                            Ok(Some(found)) => {
                                failed.clear();
                                self.far_hacks.insert(rom.into(), found);
                            }
                            Ok(None) => {}
                            Err(e) => failed = e,
                        }
                        if self.closing {
                            return Ok(());
                        }
                        all = hacks::all(&self.settings, dirs, system, rom, self.far_hacks.get(rom).map_or(&[], Vec::as_slice));
                        break;
                    }
                    Some(did @ (Did::Add | Did::Refresh)) => {
                        problem = match did {
                            Did::Add => std::fs::create_dir_all(&own).err().map_or(String::new(), |e| format!("{place}: {e}")),
                            _ => String::new(),
                        };
                        all = hacks::all(&self.settings, dirs, system, rom, there);
                        wanted.clear();
                        at = at.min(hacks::rows(&all).len().saturating_sub(1));
                        break;
                    }
                    Some(Did::Switch(row)) if row < rows.len() => {
                        at = row;
                        if let Row::Text(i, n) = rows[row] {
                            problem = match hacks::text(&all[i], n) {
                                Ok(text) => {
                                    self.show_text(&format!("{}\n{}", all[i].name(), all[i].texts[n]), &text);
                                    String::new()
                                }
                                Err(e) => e,
                            };
                            if self.closing {
                                return Ok(());
                            }
                            break;
                        }
                        let Row::Hack(n) = rows[row] else { continue };
                        if !all[n].on && !fits(&all[n]) {
                            self.mark(&page, row, false);
                            continue;
                        }
                        if !all[n].on && all[n].file.is_none() {
                            if let Err(e) = self.bring_hack(dirs, game, &all[n], &mut server) {
                                problem = e;
                                break;
                            }
                            if self.closing {
                                return Ok(());
                            }
                            let before = all;
                            let id = before[n].id.clone();
                            all = hacks::all(&self.settings, dirs, system, rom, there);
                            // Their order here may not have been saved yet.
                            all.sort_by_key(|h| before.iter().position(|b| h.id.strip_prefix(&b.id).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))));
                            let inside = all.iter().filter(|h| h.pack() == Some(&id)).count();
                            if inside > 0 {
                                news = t!("Downloaded {n} patches. Enable the one to use.", n = inside);
                            } else {
                                // What it is for may only be known now.
                                let now = all.iter().position(|h| h.id == id && h.file.is_some());
                                let good = now.is_some_and(|n| !all[n].bps || !reads && hacks::wanted(&all[n], there).zip(sums.as_ref()).is_none_or(|(w, s)| s.fits(w)));
                                if let Some(n) = now.filter(|_| good) {
                                    hacks::switch(&mut all, n, true);
                                }
                            }
                            wanted.clear();
                            problem = hacks::save(&self.settings, system, rom, &all).err().unwrap_or_default();
                            break;
                        }
                        let before = all.clone();
                        let on = !all[n].on;
                        hacks::switch(&mut all, n, on);
                        if let Err(e) = hacks::save(&self.settings, system, rom, &all) {
                            all = before;
                            problem = e;
                            break;
                        }
                        // One that is no longer of use cannot be turned on again.
                        if !fits(&all[n]) {
                            break;
                        }
                        for (row, i) in rows.iter().enumerate().filter_map(|(row, r)| if let Row::Hack(i) = *r { Some((row, i)) } else { None }) {
                            if all[i].on != before[i].on {
                                self.mark(&page, row, all[i].on);
                            }
                        }
                    }
                    Some(Did::Move(from, to)) if from < rows.len() && to < rows.len() => {
                        at = hacks::moved(&mut all, from, to);
                        let result = hacks::save(&self.settings, system, rom, &all);
                        // Without archives the desktop window's list already is as it should be.
                        if result.is_err() || self.menu.is_some() || rows.len() > all.len() || at != to {
                            problem = result.err().unwrap_or_default();
                            break;
                        }
                    }
                    // Not that far
                    Some(Did::Move(..)) => break,
                    Some(_) => {}
                }
            }
        }
    }

    /// None: the ROM is not here, or is no plain image.
    fn rom_sums(&mut self, dirs: &Dirs, game: &Entry) -> Option<Sums> {
        let target = hacks::target(&file_of(dirs, &game.path)?);
        let system = game.system.clone();
        // Discs take a while.
        if target.metadata().ok()?.len() < 64 << 20 {
            return hacks::sums(&system, &target);
        }
        self.wait(t!("Reading ROM..."), &Arc::default(), move || hacks::sums(&system, &target))?
    }

    /// Copies one from its server.
    fn bring_hack(&mut self, dirs: &Dirs, game: &Entry, hack: &Hack, server: &mut Option<Box<dyn Server>>) -> Result<(), String> {
        let Some(address) = Address::of(&game.path) else { return Err(t!("Not a remote game.").into()) };
        let connected = match server.take() {
            Some(server) => Some(server),
            None => self.connect(&address)?,
        };
        let Some(mut connected) = connected else { return Ok(()) };
        let (dirs, hack) = (dirs.clone(), hack.clone());
        let title = t!("Downloading {name} from {server}", name = hack.name(), server = self.server_name(&game.path));
        let done = self.wait(&title, &Arc::default(), move || {
            let result = hacks::bring(&mut *connected, &dirs, &hack);
            (connected, result)
        });
        let Some((connected, result)) = done else { return Ok(()) };
        // After a failure the connection may be of no more use.
        *server = Some(connected).filter(|_| result.is_ok());
        result
    }

    /// Asks for Romhack Plaza's key until there is one. None: the user went back.
    fn plaza(&mut self, title: &str) -> Option<Plaza> {
        let text = t!("Romhack Plaza requires an API key. Create one at romhackplaza.org under Settings > API Keys.\nScopes: entries:read, entries:download, metadata:read");
        loop {
            let key = self.secrets.get(ROMHACK_PLAZA);
            if !key.is_empty() {
                return Some(Plaza::new(key));
            }
            let open = t!("Open Settings");
            self.answers.clear();
            if let Some(menu) = &mut self.menu {
                let (title, subtitle) = title.split_once('\n').unwrap_or((title, ""));
                menu.show(&Page { title, subtitle, text, items: vec![Item { name: open, note: t!("Settings > Integrations").into(), ..Default::default() }], alt: Some(t!("settings")), ..Default::default() });
            } else {
                self.show(title, text, "", vec![Item { name: t!("Settings > Integrations"), ..Default::default() }], Some(open));
                // Whichever way they are opened
                unsafe { rfq_integrations(true) };
            }
            let changes = crate::settings::changes();
            let answer = loop {
                if self.poll().quit {
                    break None;
                }
                // They may have been opened from the menu bar, too.
                if self.menu.is_none() && changes != crate::settings::changes() {
                    break Some(Answer::Alt);
                }
                match self.answer() {
                    None => std::thread::sleep(Duration::from_millis(8)),
                    answer => break answer,
                }
            };
            let goes_on = match answer {
                None | Some(Answer::Back) => false,
                Some(Answer::Line(_) | Answer::Alt) if self.menu.is_some() => self.settings_pages(Group::PLAZA).is_some(),
                Some(Answer::Line(_)) => {
                    unsafe { rfq_open_settings() };
                    true
                }
                _ => true,
            };
            if self.menu.is_none() {
                unsafe { rfq_integrations(false) };
            }
            if !goes_on {
                return None;
            }
        }
    }

    fn find_hacks(&mut self, dirs: &Dirs, game: &Entry) -> Result<(), String> {
        let title = format!("{}\n{}", self.title_of(game), t!("Download Hacks"));
        let Some(plaza) = self.plaza(&title) else { return Ok(()) };
        if !self.may_download() {
            return Ok(());
        }
        let (client, system, name) = (plaza.clone(), game.system.clone(), self.title_of(game));
        let Some(found) = self.wait(t!("Searching Romhack Plaza..."), &Arc::default(), move || client.search(&system, &name)) else { return Ok(()) };
        let found = found?;
        if found.is_empty() {
            return Err(t!("Romhack Plaza: no results for {name}", name = self.title_of(game)));
        }
        let kind = |kind: &str| match kind {
            k if k.contains("translation") => t!("Translation"),
            _ => t!("Hack"),
        };
        let lines: Vec<Line> = found.iter().map(|e| Line { name: e.title.clone(), value: kind(&e.kind).into(), ..Default::default() }).collect();
        let (mut at, mut problem) = (0, String::new());
        while let Some((n, _)) = self.pick_at(&title, "", &problem, &lines, at, false) {
            at = n;
            let result = self.show_entry(dirs, game, &plaza, found[n].id);
            if self.closing {
                return Ok(());
            }
            match result {
                Ok(Some(news)) => return self.switch_hacks(dirs, game, &news),
                Ok(None) => problem = String::new(),
                Err(e) => problem = e,
            }
        }
        Ok(())
    }

    /// One of Romhack Plaza's. Some: it was downloaded, and what there is to say about that
    fn show_entry(&mut self, dirs: &Dirs, game: &Entry, plaza: &Plaza, id: u64) -> Result<Option<String>, String> {
        let (client, d, path) = (plaza.clone(), dirs.clone(), game.path.clone());
        let loaded = self.wait(t!("Loading details..."), &Arc::default(), move || {
            let details = client.details(id)?;
            let fits = if details.hashes.is_empty() { None } else { rom_of(&d, &path).and_then(|rom| matches(&details, &rom)) };
            Ok::<_, String>((details, fits))
        });
        let Some(loaded) = loaded else { return Ok(None) };
        let (details, fits) = loaded?;
        // The desktop window has another one for all of it.
        let text = about(&details, fits, if self.menu.is_some() { 30_000 } else { 420 });
        let head = format!("{}\nRomhack Plaza", details.title);
        let mut lines = vec![Line { name: t!("Download").into(), ..Default::default() }];
        if self.menu.is_none() && details.description.chars().count() > 420 {
            lines.push(Line { name: t!("Description...").into(), ..Default::default() });
        }
        loop {
            match self.pick_at(&head, &text, "", &lines, 0, false) {
                None => return Ok(None),
                Some((0, _)) => break,
                Some(_) => self.show_text(&head, &details.description),
            }
        }
        let client = plaza.clone();
        let Some(files) = self.wait(t!("Loading details..."), &Arc::default(), move || client.files(id)) else { return Ok(None) };
        let mut files = files?;
        let file = match files.len() {
            0 => return Err(t!("Romhack Plaza: no files for {name}", name = details.title)),
            1 => files.remove(0),
            _ => {
                let lines: Vec<Line> = files.iter().map(|f| Line { name: f.name.clone(), value: f.size.clone(), ..Default::default() }).collect();
                match self.pick_at(&head, t!("Select a file"), "", &lines, 0, false) {
                    Some((n, _)) => files.remove(n),
                    None => return Ok(None),
                }
            }
        };
        let progress = Arc::new(Progress::default());
        let (client, wanted, p) = (plaza.clone(), file.clone(), progress.clone());
        let Some(data) = self.wait(&t!("Downloading {name} from {server}", name = file.name, server = "Romhack Plaza"), &progress, move || client.download(&wanted, &p)) else { return Ok(None) };
        let (system, rom) = (game.system.as_str(), game.path.as_path());
        let new = hacks::add(dirs, rom, &details.title, &file.name, &data?)?;
        let one = new.len() == 1;
        if one {
            let mut all = hacks::all(&self.settings, dirs, system, rom, &[]);
            let Some(n) = all.iter().position(|h| h.id == new[0]) else { return Err(t!("not found").into()) };
            let sums = if all[n].bps { self.rom_sums(dirs, game) } else { None };
            if hacks::wanted(&all[n], &[]).zip(sums).is_some_and(|(w, s)| !s.fits(w)) {
                return Ok(Some(t!("Downloaded, not enabled: {name} is for another version of this game", name = details.title)));
            }
            hacks::switch(&mut all, n, true);
            hacks::save(&self.settings, system, rom, &all)?;
        }
        Ok(Some(if one { t!("Downloaded and enabled: {name}", name = details.title) } else { t!("Downloaded {n} patches. Enable the one to use.", n = new.len()) }))
    }

    /// Something to read, until the user goes back
    fn show_text(&mut self, title: &str, text: &str) {
        let Some(menu) = &mut self.menu else {
            unsafe { rfq_text(c(title).as_ptr(), c(text).as_ptr()) };
            return;
        };
        self.answers.clear();
        // Far more than a readme has
        let end = text.char_indices().nth(60_000).map_or(text.len(), |i| i.0);
        let (title, subtitle) = title.split_once('\n').unwrap_or((title, ""));
        menu.show(&Page { title, subtitle, text: &text[..end], mono: true, ..Default::default() });
        while !self.poll().quit && !matches!(self.answer(), Some(Answer::Back)) {
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    /// What the server of a game is called for the user
    pub(super) fn server_name(&self, rom: &Path) -> String {
        crate::remote::name_of(&self.settings.folders(), rom)
    }

    fn show_cheats(&mut self, dirs: &Dirs, game: &Entry, kind: Device) -> Result<(), String> {
        let (system, rom) = (game.system.as_str(), game.path.as_path());
        let name = cheats::device_name(kind, system);
        let title = format!("{}\n{name}", self.title_of(game));
        let file = cheats::database(dirs);
        let mut problem = String::new();
        let lacks = !file.is_file();
        let may = !lacks || self.may_download();
        if self.closing {
            return Ok(());
        }
        // The user's own can be used and entered without it.
        let stop = Stop(Arc::default());
        let mut coming = Later::none();
        if may {
            let names = vec![rom.file_stem().unwrap_or_default().to_string_lossy().into_owned(), self.title_of(game), game.tags.title.clone()];
            let (d, s, region, progress) = (dirs.clone(), system.to_string(), game.release.clone(), stop.0.clone());
            coming = Later::start(move || {
                if lacks {
                    cheats::download(&d, &progress)?;
                }
                cheats::known(&file, &s, &names, &region)
            });
        }
        let mut all = cheats::all(&self.settings, system, rom, kind, &[]);
        let mut at = 0;
        let mut wants = None;
        let (mut at_add, mut has_all) = (false, false);
        loop {
            match coming.take() {
                Some(Ok(known)) => {
                    all = cheats::all(&self.settings, system, rom, kind, &known);
                    has_all = true;
                    at = wants.take().and_then(|code| all.iter().position(|c| c.code == code)).or(all.iter().position(|c| c.on)).unwrap_or(0);
                }
                Some(Err(e)) => problem = e,
                None => {}
            }
            let mut text = Vec::new();
            if coming.is_coming() {
                text.push(if lacks { t!("Downloading cheat database...") } else { t!("Loading cheats...") }.into());
            }
            if let Some(core) = self.core_of(dirs, game).filter(|c| !cheats::does_cheats(c.id)) {
                text.push(t!("{core} does not support cheats", core = core.name));
            }
            if self.settings.achievements() && self.settings.hardcore() {
                text.push(t!("Cheats are off in hardcore mode").into());
            }
            if all.is_empty() && has_all {
                text.push(t!("No codes for this game in the database").into());
            }
            let lines = all.iter().map(|c| (c.name.clone(), short(&c.code), Some(c.on), c.own)).collect();
            let page = Switches { title: &title, text: &text.join("\n"), problem: &problem, lines, movable: false, add: Some((t!("Add Code..."), "")), arrived: Some(&|| coming.is_here()), ..Default::default() };
            self.show_switches(&page, at);
            if let Some(menu) = self.menu.as_mut().filter(|_| std::mem::take(&mut at_add)) {
                menu.point_at(0);
            }
            loop {
                match self.switched(&page) {
                    None | Some(Did::Back) => return Ok(()),
                    Some(Did::Arrived(line)) => {
                        problem = String::new();
                        // With nothing else there, it was not chosen.
                        at_add = line.is_none() && !all.is_empty();
                        wants = line.and_then(|n| all.get(n)).map(|c| c.code.clone());
                        break;
                    }
                    Some(Did::Switch(n)) if n < all.len() => {
                        at = n;
                        all[n].on = !all[n].on;
                        if let Err(e) = cheats::save(&self.settings, system, rom, kind, &all) {
                            all[n].on = !all[n].on;
                            problem = e;
                            break;
                        }
                        self.mark(&page, n, all[n].on);
                    }
                    Some(Did::Remove(n)) => {
                        all.remove(n);
                        problem = cheats::save(&self.settings, system, rom, kind, &all).err().unwrap_or_default();
                        at = n.min(all.len().saturating_sub(1));
                        break;
                    }
                    Some(Did::Add) => {
                        problem = String::new();
                        let note = t!("{device} code, e.g. {example}. Join several with +", device = name, example = cheats::example(kind, system));
                        let Some(typed) = self.type_in(name, &note, "", Some("")).filter(|t| !t.trim().is_empty()) else {
                            if self.closing {
                                return Ok(());
                            }
                            break;
                        };
                        match cheats::read(kind, system, &typed) {
                            Err(e) => problem = e,
                            Ok(code) => {
                                let called = self.type_in(t!("Name"), &code, "", Some("")).unwrap_or_default();
                                let called = if called.trim().is_empty() { code.clone() } else { called.trim().into() };
                                all.insert(0, Cheat { name: called, code, on: true, own: true });
                                problem = cheats::save(&self.settings, system, rom, kind, &all).err().unwrap_or_default();
                                at = 0;
                            }
                        }
                        if self.closing {
                            return Ok(());
                        }
                        break;
                    }
                    Some(_) => {}
                }
            }
        }
    }
}

fn lines_of(folders: &[PathBuf]) -> String {
    folders.iter().map(|f| f.to_string_lossy()).collect::<Vec<_>>().join("\n")
}

fn short(code: &str) -> String {
    match code.char_indices().nth(60) {
        Some((at, _)) => format!("{}...", &code[..at]),
        None => code.into(),
    }
}

/// What there is to know before downloading a hack
/// `longest`: how much of its description
fn about(details: &Details, fits: Option<bool>, longest: usize) -> String {
    let mut lines = Vec::new();
    let facts = [details.authors.join(", "), details.version.clone(), details.released.clone(), details.status.clone(), details.languages.join(", ")];
    lines.push(facts.into_iter().filter(|f| !f.is_empty()).collect::<Vec<_>>().join(" - "));
    lines.push(match (details.hashes.is_empty(), fits) {
        (true, _) => String::new(),
        (_, Some(true)) => t!("Checksum: matches this ROM").into(),
        (_, Some(false)) => t!("Checksum: different ROM required ({name})", name = details.hashes[0].0),
        (_, None) => t!("Checksum: not verified").into(),
    });
    lines.push(match details.description.char_indices().nth(longest) {
        Some((at, _)) => format!("{}...", details.description[..at].trim_end()),
        None => details.description.clone(),
    });
    lines.retain(|l| !l.is_empty());
    lines.join("\n")
}
