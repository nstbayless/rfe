//! A game's save data and save states, for each set of patches: pages in big picture mode, a window on the desktop.
use super::game_page::Done;
use super::hack_pages::file_of;
use super::pause::ago;
use super::*;
use crate::cores::Progress;
use crate::library::Entry;
use crate::hacks;
use crate::saves::{self, Group, Saved, Set, Slot};
use crate::settings::game_key;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// "4 saves, 3 states", if there is anything
pub(super) fn summary((data, states): (usize, usize)) -> Option<String> {
    let parts = [data_count(data), state_count(states)];
    let parts: Vec<String> = parts.into_iter().zip([data, states]).filter(|p| p.1 > 0).map(|p| p.0).collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn data_count(n: usize) -> String {
    tn!("{n} save", "{n} saves", n as u64)
}

fn state_count(n: usize) -> String {
    tn!("{n} state", "{n} states", n as u64)
}

/// The same, for the desktop window's menu. For `rfe_free`; null if there is nothing
#[no_mangle]
extern "C" fn rfe_saves_of(game: *const c_char) -> *mut c_char {
    let path = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(game) }.to_bytes()));
    let text = crate::disk::state().and_then(|(dirs, _)| summary(saves::count(&dirs, path)));
    text.map_or(std::ptr::null_mut(), |t| c(&t).into_raw())
}

/// The game whose saves the desktop window shows
struct Shown {
    dirs: Dirs,
    system: String,
    rom: PathBuf,
    enabled: Option<Set>,
}

static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);

impl Shown {
    fn groups(&self) -> Vec<Group> {
        saves::groups(&self.dirs, &self.system, &self.rom, self.enabled.as_ref())
    }
}

fn core_name(system: &str, id: &str) -> String {
    crate::cores::for_system(system).iter().find(|c| c.id == id).map_or(id, |c| c.name).to_string()
}

fn heading(group: &Group) -> String {
    let name = group.set.name();
    if group.enabled && group.set.crc.is_some() { t!("{name} (enabled)", name) } else { name }
}

fn state_name(state: &Saved) -> String {
    t!("Slot {n}", n = state.number + 1)
}

/// Below its picture
fn about_state(system: &str, state: &Saved) -> String {
    let mut lines = vec![core_name(system, &state.core), saves::date(state.time)];
    lines.extend(state.slot.map(|s| t!("Save data: {slot}", slot = saves::letters(s))));
    if !saves::picture_of(&state.file).is_file() {
        lines.insert(0, t!("No thumbnail").into());
    }
    lines.join("\n")
}

fn about_data((size, time): (u64, SystemTime)) -> String {
    format!("{}, {}", saves::size(size), ago(time))
}

fn changed((size, time): (u64, SystemTime)) -> String {
    t!("{size}, last changed {date}", size = saves::size(size), date = saves::date(time))
}

fn file_name(shown: &Shown, set: &Set, slot: usize) -> String {
    saves::file(&shown.dirs, &shown.rom, set.crc, slot).file_name().unwrap_or_default().to_string_lossy().into_owned()
}

#[no_mangle]
extern "C" fn rfe_saves() -> *mut c_char {
    let shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(shown) = &*shown else { return c("[]").into_raw() };
    let groups: Vec<_> = shown.groups().iter().map(|g| {
        let slots: Vec<_> = g.slots.iter().map(|s| json!({
            "name": saves::letters(s.number), "number": s.number, "used": s.written.is_some(), "size": s.written.map_or(t!("Empty").into(), |w| saves::size(w.0)),
            "date": s.written.map_or(String::new(), |w| saves::date(w.1)), "launch": g.launch == s.number,
            "about": format!("{}: {}\n{}\n{}", g.set.name(), saves::letters(s.number), file_name(shown, &g.set, s.number), g.set.files().replace(", ", "\n")).trim(),
        })).collect();
        let states: Vec<_> = g.states.iter().map(|s| json!({
            "name": state_name(s), "size": saves::size(s.size), "date": saves::date(s.time), "core": core_name(&shown.system, &s.core),
            "picture": saves::picture_of(&s.file).to_string_lossy(), "about": format!("{}\n{}\n{}", g.set.name(), state_name(s), about_state(&shown.system, s)),
        })).collect();
        json!({"name": heading(g), "slots": slots, "states": states})
    }).collect();
    c(&json!(groups).to_string()).into_raw()
}

/// The user has agreed to these. The window has the list as it was: what is meant by the numbers is looked up in the
/// same order. `to`: copy it there. Below 0: delete it. For `rfe_free`; null if it worked
#[no_mangle]
extern "C" fn rfe_saves_change(state: bool, group: c_int, line: c_int, to_group: c_int, to_line: c_int) -> *mut c_char {
    let shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(shown) = &*shown else { return std::ptr::null_mut() };
    let groups = shown.groups();
    let slot = |group: c_int, line: c_int| groups.get(group as usize).and_then(|g| Some((g.set.crc, g.slots.get(line as usize)?.number)));
    let result = if state {
        groups.get(group as usize).and_then(|g| g.states.get(line as usize)).map(|s| saves::delete_state(&s.file))
    } else if to_group < 0 {
        slot(group, line).map(|(crc, n)| saves::delete(&shown.dirs, &shown.rom, crc, n))
    } else {
        slot(group, line).zip(slot(to_group, to_line)).map(|(from, to)| saves::copy(&shown.dirs, &shown.rom, from, to))
    };
    match result.unwrap_or_else(|| Err(t!("not found").into())) {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => c(&e).into_raw(),
    }
}

/// What a line of the lists is about: which group, and which of its slots or states
type Place = (usize, usize);

/// Without their names. `from`: what is to be copied
fn slot_items(groups: &[Group], shown: &Shown, from: Option<Place>) -> Vec<Item<'static>> {
    let mut items = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        for (s, slot) in group.slots.iter().enumerate() {
            let source = from == Some((g, s));
            let files = group.set.files();
            let name = file_name(shown, &group.set, slot.number);
            items.push(Item {
                heading: if s == 0 { heading(group) } else { String::new() },
                value: if source { t!("Copy source").into() } else { slot.written.map_or(t!("Empty").into(), about_data) },
                note: if files.is_empty() { name } else { format!("{name} - {files}") },
                tag: if from.is_none() && group.launch == slot.number && group.slots.len() > 1 { t!("used by Launch") } else { "" },
                grey: source, fixed: source, held: source,
                ..Default::default()
            });
        }
    }
    items
}

impl Qt {
    /// Shows a page of big picture mode, and returns the line that is chosen.
    fn choose_line(&mut self, page: &Page, at: usize) -> Option<usize> {
        self.answers.clear();
        if let Some(menu) = &mut self.menu {
            menu.show(page);
            menu.point_at(at.min(page.items.len().saturating_sub(1)));
        }
        loop {
            if self.poll().quit {
                return None;
            }
            match self.answer() {
                Some(Answer::Line(n)) => return Some(n),
                Some(Answer::Back) => return None,
                _ => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    /// The hand is at "Cancel" first.
    pub(super) fn agrees(&mut self, title: &str, subtitle: &str, text: &str, yes: &str) -> bool {
        let items = [t!("Cancel"), yes].map(|name| Item { name, ..Default::default() }).into();
        self.choose_line(&Page { title, subtitle, text, items, ..Default::default() }, 0) == Some(1)
    }

    /// Does this in the background if the game is large, as it is read then. None: the user did not want to wait.
    fn with_target<T: Send + 'static>(&mut self, target: Option<PathBuf>, job: impl FnOnce(Option<&Path>) -> T + Send + 'static) -> Option<T> {
        if target.as_ref().and_then(|t| t.metadata().ok()).map_or(0, |m| m.len()) < 32 << 20 {
            return Some(job(target.as_deref()));
        }
        self.wait(t!("Reading ROM..."), &Arc::<Progress>::default(), move || job(target.as_deref()))
    }

    fn target_of(&self, shown: &Shown) -> Option<PathBuf> {
        file_of(&shown.dirs, &shown.rom).map(|f| hacks::target(&f))
    }

    /// Plays with this set of patches, this slot and this state.
    fn launch_saved(&mut self, shown: &Shown, set: &Set, slot: Option<usize>, state: Option<&Path>) -> Result<Done, String> {
        let (settings, dirs, system, rom, wanted) = (self.settings.clone(), shown.dirs.clone(), shown.system.clone(), shown.rom.clone(), set.clone());
        let game = Entry { path: shown.rom.clone(), system: shown.system.clone(), ..Default::default() };
        if state.is_none() && !self.has_core(&shown.dirs, &game)? {
            return Ok(Done::Nothing);
        }
        let done = self.with_target(self.target_of(shown), move |target| saves::enable(&settings, &dirs, &system, &rom, &wanted, target));
        let Some(done) = done else { return Ok(Done::Nothing) };
        done?;
        if let Some(slot) = slot {
            saves::set_slot(&shown.dirs, &game_key(&shown.system, &shown.rom), set.crc, slot)?;
        }
        *saves::LOAD.lock().unwrap_or_else(|e| e.into_inner()) = state.map(Path::to_path_buf);
        Ok(Done::Launch)
    }

    pub(super) fn show_saves(&mut self, dirs: &Dirs, game: &Entry) -> Result<Done, String> {
        let mut shown = Shown { dirs: dirs.clone(), system: game.system.clone(), rom: game.path.clone(), enabled: None };
        let (settings, d, system, rom) = (self.settings.clone(), dirs.clone(), game.system.clone(), game.path.clone());
        let enabled = self.with_target(self.target_of(&shown), move |target| saves::enabled(&settings, &d, &system, &rom, target));
        let Some(enabled) = enabled else { return Ok(Done::Nothing) };
        let mut problem = String::new();
        shown.enabled = enabled.unwrap_or_else(|e| {
            problem = e;
            None
        });
        let title = self.title_of(game);
        if self.menu.is_none() {
            return self.show_saves_window(shown, &title, problem);
        }
        let mut at = 0;
        loop {
            let (data, states) = saves::count(dirs, &shown.rom);
            let items = [(t!("Save Data..."), data_count(data)), (t!("Save States..."), state_count(states))];
            let items = items.into_iter().map(|(name, value)| Item { name, value, ..Default::default() }).collect();
            let page = Page { title: &title, subtitle: t!("Saved Data"), problem: &std::mem::take(&mut problem), items, ..Default::default() };
            let Some(n) = self.choose_line(&page, at) else { return Ok(Done::Nothing) };
            at = n;
            let done = if n == 0 { self.show_save_data(&shown, &title) } else { self.show_save_states(&shown, &title) }?;
            if self.closing || matches!(done, Done::Launch) {
                return Ok(done);
            }
        }
    }

    fn show_save_data(&mut self, shown: &Shown, title: &str) -> Result<Done, String> {
        let (mut at, mut problem) = (None, String::new());
        loop {
            let groups = shown.groups();
            let places: Vec<Place> = groups.iter().enumerate().flat_map(|(g, group)| (0..group.slots.len()).map(move |s| (g, s))).collect();
            // At first where the next launch would play
            let usual = || {
                let now = groups.iter().position(|g| g.enabled).unwrap_or(0);
                places.iter().position(|p| p.0 == now && groups[now].slots[p.1].number == groups[now].launch).unwrap_or(0)
            };
            let line = at.unwrap_or_else(usual);
            let names: Vec<String> = places.iter().map(|p| saves::letters(groups[p.0].slots[p.1].number)).collect();
            let items = named(slot_items(&groups, shown, None), &names);
            let page = Page { title, subtitle: t!("Save Data"), problem: &std::mem::take(&mut problem), items, ..Default::default() };
            let Some(n) = self.choose_line(&page, line) else { return Ok(Done::Nothing) };
            at = Some(n);
            let (g, s) = places[n];
            match self.show_slot(shown, &groups, (g, s)) {
                Ok(Done::Launch) => return Ok(Done::Launch),
                Ok(_) => {}
                Err(e) => problem = e,
            }
            if self.closing {
                return Ok(Done::Nothing);
            }
        }
    }

    /// What can be done with a slot
    fn show_slot(&mut self, shown: &Shown, groups: &[Group], (g, s): Place) -> Result<Done, String> {
        let (group, slot): (&Group, &Slot) = (&groups[g], &groups[g].slots[s]);
        let (name, letter) = (group.set.name(), saves::letters(slot.number));
        let text = slot.written.map_or(t!("Empty").to_string(), changed);
        let mut at = 0;
        loop {
            let mut items = vec![Item { name: t!("Launch"), note: t!("Launch with this save data. It stays selected for later launches.").into(), ..Default::default() }];
            if slot.written.is_some() {
                items.extend([t!("Copy To..."), t!("Delete...")].map(|name| Item { name, ..Default::default() }));
            }
            let page = Page { title: &name, subtitle: &t!("Save Data {slot}", slot = letter), text: &text, items, ..Default::default() };
            let Some(n) = self.choose_line(&page, at) else { return Ok(Done::Nothing) };
            at = n;
            match n {
                0 => return self.launch_saved(shown, &group.set, Some(slot.number), None),
                1 => {
                    if self.copy_slot(shown, groups, (g, s))? {
                        return Ok(Done::Nothing);
                    }
                }
                _ => {
                    if self.agrees(t!("Delete save data?"), &format!("{name}: {letter}"), &format!("{text}\n{}", t!("This cannot be undone.")), t!("Delete")) {
                        return saves::delete(&shown.dirs, &shown.rom, group.set.crc, slot.number).map(|()| Done::Nothing);
                    }
                }
            }
            if self.closing {
                return Ok(Done::Nothing);
            }
        }
    }

    /// Lets the user choose where to, and copies it. False: they went back.
    fn copy_slot(&mut self, shown: &Shown, groups: &[Group], from: Place) -> Result<bool, String> {
        let places: Vec<Place> = groups.iter().enumerate().flat_map(|(g, group)| (0..group.slots.len()).map(move |s| (g, s))).collect();
        let called = |(g, s): Place| format!("{}: {}", groups[g].set.name(), saves::letters(groups[g].slots[s].number));
        let names: Vec<String> = places.iter().map(|p| saves::letters(groups[p.0].slots[p.1].number)).collect();
        // The empty one that is next
        let source = places.iter().position(|p| *p == from).unwrap_or(0);
        let empty = |p: &Place| groups[p.0].slots[p.1].written.is_none();
        let mut at = (source..places.len()).find(|i| empty(&places[*i])).or_else(|| places.iter().position(empty)).unwrap_or(0);
        loop {
            let page = Page { title: t!("Copy Save Data"), subtitle: &called(from), items: named(slot_items(groups, shown, Some(from)), &names), ..Default::default() };
            let Some(n) = self.choose_line(&page, at) else { return Ok(false) };
            at = n;
            let to = places[n];
            let (old, new) = (groups[to.0].slots[to.1].written, groups[from.0].slots[from.1].written);
            let mut text = vec![t!("From {place}", place = called(from)) + &new.map_or(String::new(), |w| format!(" ({})", changed(w))), t!("To {place}", place = called(to)) + &old.map_or(String::new(), |w| format!(" ({})", changed(w)))];
            if old.is_some() {
                text.push(t!("The save data there is overwritten. This cannot be undone.").into());
            }
            let (title, yes) = if old.is_some() { (t!("Overwrite save data?"), t!("Overwrite")) } else { (t!("Copy save data?"), t!("Copy")) };
            if self.agrees(title, "", &text.join("\n"), yes) {
                let slot = |(g, s): Place| (groups[g].set.crc, groups[g].slots[s].number);
                saves::copy(&shown.dirs, &shown.rom, slot(from), slot(to))?;
                if let Some(menu) = &self.menu {
                    menu.saved();
                }
                return Ok(true);
            }
            if self.closing {
                return Ok(false);
            }
        }
    }

    fn show_save_states(&mut self, shown: &Shown, title: &str) -> Result<Done, String> {
        let (mut at, mut problem) = (0, String::new());
        loop {
            let groups = shown.groups();
            let all: Vec<(&Group, &Saved, bool)> = groups.iter().flat_map(|g| g.states.iter().enumerate().map(move |(i, s)| (g, s, i == 0))).collect();
            let names: Vec<String> = all.iter().map(|a| state_name(a.1)).collect();
            let picture = |s: &Saved| Some(saves::picture_of(&s.file)).filter(|p| p.is_file());
            let items = all.iter().zip(&names).map(|((g, s, first), name)| Item {
                name, value: ago(s.time), heading: if *first { heading(g) } else { String::new() }, picture: picture(s), aside: about_state(&shown.system, s), ..Default::default()
            }).collect::<Vec<_>>();
            let text = if items.is_empty() { t!("No save states") } else { "" };
            let some = !items.is_empty();
            let page = Page { title, subtitle: t!("Save States"), text, problem: &std::mem::take(&mut problem), items, pictures: some, aside: some, ..Default::default() };
            let Some(n) = self.choose_line(&page, at) else { return Ok(Done::Nothing) };
            at = n;
            let Some((group, state, _)) = all.get(n) else { continue };
            let items = [t!("Launch and Load"), t!("Delete...")].map(|name| Item { name, picture: picture(state), aside: about_state(&shown.system, state), ..Default::default() }).into();
            let page = Page { title: &group.set.name(), subtitle: &t!("Save State: {slot}", slot = names[n]), items, aside: true, ..Default::default() };
            let done = match self.choose_line(&page, 0) {
                Some(0) => self.launch_saved(shown, &group.set, state.slot, Some(&state.file)),
                Some(_) => {
                    let about = format!("{}, {}\n{}", core_name(&shown.system, &state.core), saves::date(state.time), t!("This cannot be undone."));
                    if self.agrees(t!("Delete save state?"), &format!("{}: {}", group.set.name(), names[n]), &about, t!("Delete")) {
                        saves::delete_state(&state.file).map(|()| Done::Nothing)
                    } else {
                        Ok(Done::Nothing)
                    }
                }
                None => Ok(Done::Nothing),
            };
            match done {
                Ok(Done::Launch) => return Ok(Done::Launch),
                Ok(_) => {}
                Err(e) => problem = e,
            }
            if self.closing {
                return Ok(Done::Nothing);
            }
        }
    }

    fn show_saves_window(&mut self, shown: Shown, title: &str, problem: String) -> Result<Done, String> {
        *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some(shown);
        let mut problem = problem;
        let done = loop {
            let mut chosen = [0 as c_int; 3];
            let launches = unsafe { rfq_saves(c(title).as_ptr(), c(&problem).as_ptr(), chosen.as_mut_ptr()) };
            let Some(shown) = SHOWN.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|_| launches) else { break Done::Nothing };
            let groups = shown.groups();
            let [state, group, line] = chosen.map(|n| n as usize);
            let result = match groups.get(group) {
                Some(g) if state == 1 => g.states.get(line).map(|s| self.launch_saved(&shown, &g.set, s.slot, Some(&s.file))),
                Some(g) => g.slots.get(line).map(|s| self.launch_saved(&shown, &g.set, Some(s.number), None)),
                None => None,
            };
            match result {
                Some(Ok(Done::Launch)) => break Done::Launch,
                Some(Err(e)) => problem = e,
                _ => problem.clear(),
            }
            if self.closing {
                break Done::Nothing;
            }
            *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some(shown);
        };
        *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(done)
    }
}

fn named<'a>(items: Vec<Item<'a>>, names: &'a [String]) -> Vec<Item<'a>> {
    items.into_iter().zip(names).map(|(item, name)| Item { name, ..item }).collect()
}

extern "C" {
    /// `chosen`: whether it is a state, its group, and its line in there. False: nothing is to be launched.
    fn rfq_saves(title: *const c_char, problem: *const c_char, chosen: *mut c_int) -> bool;
}
