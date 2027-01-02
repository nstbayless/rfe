//! What can be done with a game: on its page of big picture mode's main screen, and in the menu
//! that it has in the desktop window. What there is to choose then is the same for both.
use crate::fetches;
use super::*;
use super::dns_pages::How;
use crate::core::{options_of, CoreOption, Options};
use crate::cores::{for_system, Progress};
use crate::home::Line;
use crate::library::{edited, Entry, EDITS};
use crate::lockon;
use crate::remote::{is_remote, Address};
use crate::settings::game_key;
use crate::warm::Warm;
use std::sync::Arc;

/// The numbers are known to qt.cpp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    Launch = 1,
    /// Whether it stays here, of one from a server
    Keep,
    Core,
    Settings,
    Edit,
    Contents,
    Achievements,
    /// Its copy, not its saves
    Remove,
    /// The version that is here, though there is a newer one
    LaunchOld,
    Hacks,
    Manual,
    Saves,
    /// Where the console's screens are shown
    Dual,
    /// Another cartridge on top of this one, only in big picture mode
    LockOn,
}

impl What {
    pub fn of(number: c_int) -> Option<What> {
        [What::Keep, What::Core, What::Settings, What::Edit, What::Contents, What::Achievements, What::Remove, What::LaunchOld, What::Hacks, What::Manual, What::Saves, What::Dual].into_iter().find(|w| *w as c_int == number)
    }
}

pub enum Done {
    Nothing,
    /// It is to be played now.
    Launch,
    Edited,
}

/// Lines without notes
fn plain(lines: &[(String, String)]) -> Vec<Line> {
    lines.iter().map(|(name, value)| Line { name: name.clone(), value: value.clone(), note: String::new(), ..Default::default() }).collect()
}

const USUAL: &str = mark!("Restore defaults");

/// The one after or before this, round the ends. None is one of them: as usual
fn turned<'a>(all: &[&'a str], now: Option<&str>, up: bool) -> Option<&'a str> {
    let count = all.len() + 1;
    let at = now.and_then(|n| all.iter().position(|v| *v == n)).map_or(0, |i| i + 1);
    let next = (at + if up { 1 } else { count - 1 }) % count;
    next.checked_sub(1).map(|i| all[i])
}

/// What became of a download
pub(super) enum Download {
    Done,
    /// In the background
    GoesOn,
    /// It is to be played while the rest comes.
    Stream,
    Cancelled,
}

/// Takes note of the end of one.
fn finish(dirs: &Dirs, settings: &Settings, fetch: fetches::Fetch, end: Result<(), String>) -> Result<(), String> {
    let warm = Warm::new(dirs, 0);
    let game = fetch.game.clone();
    // That may have been wished for when it was just over.
    let keep = fetch.keep || settings.wanted().contains(&game);
    fetch.forget();
    end?;
    if keep && !warm.is_kept(&game) {
        warm.keep(&game, true)?;
    }
    settings.set_wanted(&game, false)
}

/// The core that plays a game, for the desktop window's menu. For `rfe_free`; null if none is there
#[no_mangle]
extern "C" fn rfe_core_of(game: *const c_char) -> *mut c_char {
    let path = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(game) }.to_bytes()));
    let core = crate::disk::state().and_then(|(dirs, games)| {
        let game = games.iter().find(|g| g.path == path)?;
        crate::cores::for_game(&Settings::new(dirs.settings.clone()), &game.system, &game_key(&game.system, path), |c| dirs.core_path(c).exists())
    });
    core.map_or(std::ptr::null_mut(), |core| c(core.name).into_raw())
}

/// What the page about its console's screens is called. For `rfe_free`; null if it has only one
#[no_mangle]
extern "C" fn rfe_screens_of(game: *const c_char) -> *mut c_char {
    let path = Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(game) }.to_bytes()));
    let name = crate::disk::state().and_then(|(_, games)| crate::dual::settings_name(&games.iter().find(|g| g.path == path)?.system));
    name.map_or(std::ptr::null_mut(), |name| c(name).into_raw())
}

impl Qt {
    /// Where its screens are shown: the same for all games of the system
    fn show_dual(&mut self, system: &str) {
        let Some(name) = crate::dual::settings_name(system) else { return };
        let (mut at, mut problem) = (0, String::new());
        loop {
            let how = self.settings.dual_screen(system);
            let lines = super::pause::dual_lines(how).into_iter().map(|l| (l.name, l.value, l.note, !l.fixed)).collect();
            let text = if problem.is_empty() { t!("For all games of this console").to_string() } else { problem };
            let page = super::netplay_pages::Shown { title: name.into(), text, lines, resets: true, ..Default::default() };
            let Some((line, how)) = self.pick_or_alt(&page, at) else { return };
            at = line;
            problem = if how == How::Alt { self.reset_dual(system, line) } else { self.turn_dual(system, line, how.turn()) }.err().unwrap_or_default();
        }
    }

    /// The game that is about to be played: what is set for it alone counts now.
    pub fn plays(&mut self, key: String) {
        let name = key.split('/').next().and_then(crate::dual::settings_name).unwrap_or_default();
        unsafe { rfq_screens(c(name).as_ptr()) };
        self.settings.game = Some(key);
    }

    /// The core that plays a game, if one is there
    pub(super) fn core_of(&self, dirs: &Dirs, game: &Entry) -> Option<&'static CoreInfo> {
        crate::cores::for_game(&self.settings, &game.system, &game_key(&game.system, &game.path), |c| dirs.core_path(c).exists())
    }

    pub(super) fn game_lines(&self, dirs: &Dirs, game: &Entry) -> Vec<(What, Line)> {
        let line = |what, name: &str, value: String, note: &str| (what, Line { name: name.into(), value, note: note.into(), ..Default::default() });
        // Of two cartridges as one, those of both count.
        let parts = if game.locked_on.is_some() { lockon::parts(game) } else { vec![game.path.clone()] };
        let old = parts.iter().any(|p| crate::updates::is_outdated(dirs, p));
        let starts = crate::cores::can_start(&game.system, &game.path);
        // For a host it leads to the lobby, with this game.
        let hosts = self.is_hosting();
        let (plain, updating) = match hosts {
            true => (t!("Launch (Netplay)"), t!("Update & Launch (Netplay)")),
            false if self.settings.stress_test().on => (t!("Launch (Stress Test)"), t!("Update & Launch (Stress Test)")),
            false => (t!("Launch"), t!("Update & Launch")),
        };
        let launch = if old { updating } else { plain };
        let (star, first) = match self.is_here(dirs, game) {
            true if old => ("*", t!("* Update available")),
            true => ("", ""),
            false => ("*", t!("* Download required")),
        };
        let waiting = parts.iter().any(|p| self.waits(dirs, p));
        let mut lines = vec![match self.fetching.iter().find(|f| parts.contains(&f.game) && f.end.is_none()) {
            Some(fetch) => line(What::Launch, &format!("{launch}{star}"), format!("{:.0}%", fetch.part() * 100.0), t!("* Downloading")),
            None if waiting => line(What::Launch, &format!("{launch}{star}"), t!("Queued").into(), t!("* Waiting for another download. Launch to download this first")),
            None => line(What::Launch, &format!("{launch}{star}"), String::new(), first),
        }];
        if old && game.locked_on.is_none() {
            lines.push(line(What::LaunchOld, plain, String::new(), t!("Current version, without updating")));
        }
        if is_remote(&game.path) {
            let on = self.keeps(dirs, &game.path);
            let note = match (on, star) {
                (true, _) if old => t!("* Update available"),
                (true, "") => t!("Stored permanently"),
                (true, _) => t!("Stored permanently once downloaded"),
                (false, "") if Warm::new(dirs, self.cache_limit()).is_too_large(&game.path) => t!("Exceeds the cache size: removed on exit"),
                (false, "") => t!("Cached: may be removed when the cache is full"),
                (false, _) => t!("* Downloads now"),
            };
            let mut keep = line(What::Keep, &format!("{}{}", t!("Keep"), if on && !old { "" } else { star }), if on { t!("On") } else { t!("Off") }.into(), note);
            keep.1.turns = true;
            lines.push(keep);
            if waiting || self.fetching.iter().any(|f| f.game == game.path && f.end.is_none()) || Warm::new(dirs, 0).has_any(&game.path) {
                lines.push(line(What::Remove, t!("Remove"), String::new(), t!("Delete the downloaded game. Saves are kept.")));
            }
        }
        if self.settings.achievements() && crate::achievements::covers(&game.system) {
            lines.push(line(What::Achievements, t!("Achievements..."), String::new(), t!("Progress and leaderboards")));
        }
        if let Err(e) = &starts {
            lines[0].1.note = e.clone();
        }
        let core = self.core_of(dirs, game);
        lines.extend(starts.is_ok().then(|| line(What::Core, if core.is_some() { t!("Core...") } else { t!("Set Core...") }, core.map_or(String::new(), |c| c.name.into()), t!("Emulator core for this game"))));
        lines.push(line(What::Settings, t!("Settings..."), String::new(), t!("Settings for this game only")));
        if let Some(name) = crate::dual::settings_name(&game.system) {
            lines.push(line(What::Dual, &format!("{name}..."), String::new(), t!("Where the console's screens are shown")));
        }
        if crate::hacks::has_any(&game.system) {
            let mut hacks = line(What::Hacks, t!("Cheats, Hacks, & Patches..."), String::new(), t!("Romhacks, Game Genie, Action Replay"));
            let all = crate::hacks::all(&self.settings, dirs, &game.system, &game.path, &[]);
            hacks.1.count = all.iter().filter(|h| h.on).count();
            hacks.1.value = crate::hacks::applied(hacks.1.count, all.len());
            lines.push(hacks);
        }
        if let Some(saved) = save_pages::summary(crate::saves::count(dirs, &game.path)) {
            lines.push(line(What::Saves, t!("Saved Data..."), saved, t!("Save data and save states of each patch set")));
        }
        lines.push(line(What::Manual, t!("Manual..."), manual::count(dirs, &game.system, &game.path), t!("PDF files and ScreenScraper")));
        lines.push(line(What::Edit, t!("Metadata..."), String::new(), t!("Title, series, publisher, release, header")));
        if crate::inspect::has_contents(&game.system, &game.path) {
            lines.push(line(What::Contents, t!("Inspect Contents..."), String::new(), t!("Tracks, files, system area")));
        }
        if game.chip.is_some() && game.locked_on.is_none() && self.home.is_some() {
            lines.insert(0, line(What::LockOn, t!("Lock On"), String::new(), t!("Attach another Genesis game")));
        }
        lines
    }

    pub(super) fn show_game_page(&mut self, dirs: &Dirs) {
        let Some(game) = self.home.as_ref().and_then(|h| h.selected()).cloned() else { return };
        let lines = self.copy_lines().unwrap_or_else(|| self.game_lines(dirs, &game).into_iter().map(|l| l.1).collect());
        let part = self.fetching.iter().find(|f| (f.game == game.path || lockon::parts(&game).contains(&f.game)) && f.end.is_none()).map(|f| f.part());
        if let Some(home) = &mut self.home {
            home.show_lines(lines, part);
        }
    }

    /// Can its core start before all of the game is here? None: it is not on a disc, nor on a cartridge that is as
    /// large. Ok: what that is called. Err: why not
    pub(super) fn can_stream(&self, dirs: &Dirs, game: &Entry) -> Option<Result<&'static str, String>> {
        let disc = crate::inspect::is_on_disc(&game.system, &game.path);
        if !disc && game.system != "3ds" {
            return None;
        }
        // No core can change that.
        if !crate::stream::is_kind(&game.path) {
            let kind = game.path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
            return Some(Err(t!("Can't launch early -- {kind} files cannot be streamed", kind)));
        }
        if game.locked {
            return Some(Err(t!("Can't launch early -- encrypted").into()));
        }
        if !crate::hacks::active(&self.settings, dirs, &game.system, &game.path).is_empty() {
            return Some(Err(t!("Can't launch early -- hacks enabled").into()));
        }
        Some(match self.core_of(dirs, game).map(|c| crate::cores::streams(c.id)) {
            None => Err(t!("Can't launch early -- no core installed").into()),
            Some(None) => Err(t!("Can't launch early -- core does not support VFS").into()),
            Some(_) => Ok(if disc { t!("launch now (disc streaming)") } else { t!("launch now (cartridge streaming)") }),
        })
    }

    /// Can it be played without a download?
    pub(super) fn is_here(&self, dirs: &Dirs, game: &Entry) -> bool {
        if game.locked_on.is_some() { lockon::here(dirs, game).is_some() } else { Warm::new(dirs, 0).is_here(&game.path) }
    }

    /// Before two cartridges are played as one: gets those parts that are not here.
    pub(super) fn download_parts(&mut self, dirs: &Dirs, game: &Entry) -> Result<Download, String> {
        for path in lockon::parts(game) {
            if !is_remote(&path) || Warm::new(dirs, 0).is_here(&path) && !crate::updates::is_outdated(dirs, &path) {
                continue;
            }
            match self.download(dirs, &Entry { path, system: game.system.clone(), ..Default::default() })? {
                Download::Done => {}
                other => return Ok(other),
            }
        }
        Ok(Download::Done)
    }

    /// Gets a game from its server, before it is played.
    pub(super) fn download(&mut self, dirs: &Dirs, entry: &Entry) -> Result<Download, String> {
        let game = entry.path.as_path();
        let can = self.can_stream(dirs, entry);
        let now = can.as_ref().and_then(|c| c.as_ref().ok().copied());
        let not_now = can.as_ref().and_then(|c| c.as_ref().err()).map(String::as_str);
        let address = Address::of(game).ok_or(t!("Not a remote game."))?;
        let mut fetch = match fetches::all(dirs).into_iter().find(|f| f.game == game && f.end.is_none()) {
            Some(fetch) => fetch,
            None => {
                if !self.may_download() {
                    return Ok(Download::Cancelled);
                }
                // This asks for a password and the like, which the other process could not.
                if self.connect(&address)?.is_none() {
                    return Ok(Download::Cancelled);
                }
                fetches::start(dirs, game, false)?
            }
        };
        let name = address.path.rsplit('/').next().unwrap_or_default().to_string();
        let server = self.server_name(game);
        self.answers.clear();
        if let Some(menu) = &mut self.menu {
            menu.show(&Page { title: &t!("Downloading {name} from {server}", name, server), progress: Some(fetch.part() * 100.0), background: Some(t!("download in background")), now, not_now, ..Default::default() });
        }
        loop {
            if self.poll().quit {
                fetch.cancel();
                return Ok(Download::Cancelled);
            }
            match self.answer() {
                Some(Answer::Line(_)) if now.is_some() => {
                    fetch.cancel();
                    self.how = format!("{}{}", crate::STREAM, entry.system);
                    return Ok(Download::Stream);
                }
                // The desktop window has a button to cancel.
                Some(Answer::Back) if self.menu.is_some() => return Ok(Download::GoesOn),
                Some(Answer::Alt | Answer::Back) => {
                    fetch.cancel();
                    return Ok(Download::Cancelled);
                }
                _ => {}
            }
            fetch.look();
            if let Some(end) = fetch.end.clone() {
                return finish(dirs, &self.settings, fetch, end).map(|()| Download::Done);
            }
            if let Some(menu) = self.menu.as_mut().filter(|_| fetch.total > 0) {
                menu.progress(&t!("Downloading {name} from {server}: {done} of {total} MiB", name, server, done = format!("{:.1}", fetch.done as f64 / crate::warm::MIB), total = format!("{:.1}", fetch.total as f64 / crate::warm::MIB)), fetch.part() * 100.0);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Its file's name if it is not among these
    pub(super) fn fetched_title(&self, games: &[Entry], fetch: &fetches::Fetch) -> String {
        games.iter().find(|g| g.path == fetch.game).map_or_else(|| fetch.game.file_name().unwrap_or_default().to_string_lossy().into_owned(), |g| self.title_of(g))
    }

    /// Looks after those in the background. What there is to say of any that are over
    pub(super) fn look_after_fetches(&mut self, dirs: &Dirs, games: &[Entry]) -> Vec<String> {
        let mut news = Vec::new();
        self.fetching = Vec::new();
        for fetch in fetches::all(dirs) {
            let Some(end) = fetch.end.clone() else {
                self.fetching.push(fetch);
                continue;
            };
            // Those that were only tried again say nothing.
            let quiet = end.is_err() && self.retried.contains(&fetch.game);
            let title = self.fetched_title(games, &fetch);
            let path = fetch.game.clone();
            let result = finish(dirs, &self.settings, fetch, end);
            if !quiet {
                news.push(match result {
                    // The server could not be reached, and the older one is still there.
                    Ok(()) if crate::updates::is_outdated(dirs, &path) => t!("{title}: update failed", title),
                    Ok(()) => t!("{title}: download complete", title),
                    Err(e) => t!("{title}: download failed: {e}", title, e),
                });
            }
        }
        news
    }

    /// How many games wait for the one that is downloaded now
    pub(super) fn count_waiting(&self, dirs: &Dirs) -> usize {
        let mut all: Vec<PathBuf> = fetches::queue(dirs).into_iter().map(|q| q.0).collect();
        // Those that were tried already are not tried again now.
        all.extend(self.settings.wanted().into_iter().filter(|w| !self.retried.contains(w)));
        all.retain(|g| !self.fetching.iter().any(|f| f.game == *g));
        all.sort();
        all.dedup();
        all.len()
    }

    /// Is this game to be downloaded, but not yet?
    fn waits(&self, dirs: &Dirs, game: &Path) -> bool {
        !self.fetching.iter().any(|f| f.game == game) && (fetches::queue(dirs).iter().any(|q| q.0 == game) || !self.fetching.is_empty() && !self.retried.contains(game) && self.settings.wanted().iter().any(|w| w == game))
    }

    /// Goes on with what was put aside, then downloads what is to be kept and is not here yet, one after another. Each of
    /// those is tried once, until `retried` is cleared.
    pub(super) fn fetch_wanted(&mut self, dirs: &Dirs) {
        if !self.fetching.is_empty() {
            return;
        }
        if let Some((game, fetch)) = fetches::go_on(dirs) {
            match fetch {
                Ok(fetch) => self.fetching.push(fetch),
                Err(e) => eprintln!("rfe: {}: {e}", game.display()),
            }
            return;
        }
        let Some(game) = self.settings.wanted().into_iter().find(|w| !self.retried.contains(w)) else {
            // Then those with a newer version. Their copies stay until all of that is here.
            if let Some(game) = crate::updates::outdated(dirs).into_iter().find(|g| !self.retried.contains(g)) {
                self.retried.insert(game.clone());
                match fetches::start(dirs, &game, false) {
                    Ok(fetch) => self.fetching.push(fetch),
                    Err(e) => eprintln!("rfe: {}: {e}", game.display()),
                }
            }
            return;
        };
        self.retried.insert(game.clone());
        let warm = Warm::new(dirs, self.cache_limit());
        let done = if warm.is_kept(&game) || warm.is_here(&game) && warm.keep(&game, true).is_ok() {
            self.settings.set_wanted(&game, false)
        } else {
            fetches::start(dirs, &game, true).map(|f| self.fetching.push(f))
        };
        if let Err(e) = done {
            eprintln!("rfe: {}: {e}", game.display());
        }
    }

    /// Is this game kept, or will it be?
    pub(super) fn keeps(&self, dirs: &Dirs, game: &Path) -> bool {
        self.fetching.iter().any(|f| f.game == game && f.end.is_none() && f.keep) || Warm::new(dirs, 0).is_kept(game) || self.settings.wanted().iter().any(|w| w == game)
    }

    /// `game`: as it was recognised, without the user's edits
    pub(super) fn do_with_game(&mut self, dirs: &Dirs, game: &Entry, what: What) -> Result<Done, String> {
        // One that waits goes first if the user does something with it. What the others do about downloads they see to.
        if !matches!(what, What::Launch | What::LaunchOld | What::Remove | What::Keep | What::Contents) && self.waits(dirs, &game.path) {
            let fetch = fetches::start(dirs, &game.path, self.keeps(dirs, &game.path))?;
            self.retried.insert(game.path.clone());
            self.fetching = vec![fetch];
        }
        lockon::end();
        let whole;
        let game = match &game.locked_on {
            Some(two) => {
                if let Some(files) = lockon::here(dirs, game) {
                    lockon::begin(&game.path, &files)?;
                }
                // Without the user's edits
                whole = lockon::joined(dirs, &two.0, &two.1);
                &whole
            }
            None => game,
        };
        let done = self.do_this(dirs, game, what);
        lockon::end();
        done
    }

    fn do_this(&mut self, dirs: &Dirs, game: &Entry, what: What) -> Result<Done, String> {
        match what {
            What::Launch | What::LockOn => Ok(Done::Nothing),
            What::LaunchOld => {
                // Its files must not be replaced while it is played.
                self.cancel_fetch(dirs, &game.path);
                self.how = crate::AS_IS.into();
                Ok(Done::Launch)
            }
            What::Remove => self.remove(dirs, &game.path).map(|()| Done::Nothing),
            What::Keep => self.keep(dirs, &game.path),
            What::Core => self.set_core(dirs, game).map(|()| Done::Nothing),
            What::Hacks => self.show_hacks(dirs, game).map(|()| Done::Nothing),
            What::Settings => self.set_up_game(dirs, game).map(|()| Done::Nothing),
            What::Dual => {
                self.show_dual(&game.system);
                Ok(Done::Nothing)
            }
            What::Manual => self.show_manual(dirs, &self.title_of(game), &game.system, &game.path).map(|()| Done::Nothing),
            What::Saves => self.show_saves(dirs, game),
            What::Edit => self.edit(dirs, game),
            What::Contents => self.show_contents(dirs, game).map(|()| Done::Nothing),
            What::Achievements => self.show_achievements_of(dirs, game).map(|()| Done::Nothing),
        }
    }

    pub(super) fn title_of(&self, game: &Entry) -> String {
        edited(vec![game.clone()], &self.settings).pop().map_or(String::new(), |g| g.tags.title)
    }

    fn cancel_fetch(&mut self, dirs: &Dirs, game: &Path) {
        fetches::unqueue(dirs, game);
        fetches::all(dirs).into_iter().filter(|f| f.game == game && f.end.is_none()).for_each(fetches::Fetch::cancel);
        self.fetching.retain(|f| f.game != game);
    }

    /// Deletes what is here of a game from a server. It is not to be kept then, either.
    fn remove(&mut self, dirs: &Dirs, game: &Path) -> Result<(), String> {
        self.cancel_fetch(dirs, game);
        self.settings.set_wanted(game, false)?;
        Warm::new(dirs, self.cache_limit()).forget(game)
    }

    /// In the desktop window, which shows a download until it is over
    fn keep(&mut self, dirs: &Dirs, game: &Path) -> Result<Done, String> {
        let warm = Warm::new(dirs, self.cache_limit());
        if self.keeps(dirs, game) {
            self.switch_keep(dirs, game)?;
            return Ok(Done::Nothing);
        }
        // It stays on, even if that does not work now.
        self.settings.set_wanted(game, true)?;
        self.retried.insert(game.into());
        if self.bring_all(dirs, game)?.is_some() {
            warm.keep(game, true)?;
            self.settings.set_wanted(game, false)?;
        }
        Ok(Done::Nothing)
    }

    /// Before a game that would be gone then is no longer kept: is the user sure?
    pub(super) fn agrees_to_lose(&mut self, title: &str) -> bool {
        self.agrees(title, t!("Keep: off"), t!("This game exceeds the available cache space, so its download will be deleted. Saves are kept."), t!("Delete"))
    }

    /// Would `switch_keep` delete what there is of this game?
    pub(super) fn loses(&self, dirs: &Dirs, game: &Path) -> bool {
        let warm = Warm::new(dirs, self.cache_limit());
        self.keeps(dirs, game) && (warm.needs_keeping(game) || self.fetching.iter().any(|f| f.game == game && f.total > 0 && warm.is_too_much(&[f.total])))
    }

    /// On a game's page, which shows how far a download is. Asks first if it would be deleted.
    pub(super) fn switch_keep(&mut self, dirs: &Dirs, game: &Path) -> Result<(), String> {
        let warm = Warm::new(dirs, self.cache_limit());
        let on = !self.keeps(dirs, game);
        if self.loses(dirs, game) {
            let name = game.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let title = crate::disk::state().and_then(|(_, games)| games.into_iter().find(|g| g.path == game)).map_or(name, |g| self.title_of(&g));
            return if self.agrees_to_lose(&title) { self.remove(dirs, game) } else { Ok(()) };
        }
        // It stays as it was set, even if the server cannot be reached now.
        self.settings.set_wanted(game, on)?;
        self.retried.remove(game);
        let fetching: Vec<_> = fetches::all(dirs).into_iter().filter(|f| f.game == game && f.end.is_none()).collect();
        if !fetching.is_empty() {
            fetching.into_iter().try_for_each(|f| f.set_keep(on))?;
        } else if !on {
            fetches::keep_queued(dirs, game, false);
            if warm.is_kept(game) {
                warm.keep(game, false)?;
            }
        } else if warm.is_here(game) && warm.keeps_at_once() {
            warm.keep(game, true)?;
            self.settings.set_wanted(game, false)?;
        } else {
            fetches::start(dirs, game, true)?;
        }
        self.fetching = fetches::all(dirs).into_iter().filter(|f| f.end.is_none()).collect();
        Ok(())
    }

    /// Before a game is played: one that has no core yet gets one here, not in the game's own process. False: the
    /// user went back. Err: there is none for such files.
    pub(super) fn has_core(&mut self, dirs: &Dirs, game: &Entry) -> Result<bool, String> {
        crate::cores::can_start(&game.system, &game.path)?;
        let known = for_system(&game.system);
        if known.is_empty() || self.core_of(dirs, game).is_some() {
            return Ok(true);
        }
        Ok(self.pick_core(dirs, &self.title_of(game), "", String::new(), &[], "", (&game.system, &game.path)).is_some())
    }

    fn set_core(&mut self, dirs: &Dirs, game: &Entry) -> Result<(), String> {
        let at = self.core_of(dirs, game).map_or("", |c| c.id);
        match self.pick_core(dirs, &self.title_of(game), "", String::new(), &[], at, (&game.system, &game.path)) {
            Some(core) => self.settings.set_of_game(&game_key(&game.system, &game.path), "core", Some(core.id)),
            None => Ok(()),
        }
    }

    /// Lets the user choose one of a system's cores, and downloads it if need be. `failed`: these come last. `at`: the id of the one that
    /// the hand is on at first. `of`: the system and the game
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pick_core(&mut self, dirs: &Dirs, name: &str, text: &str, mut problem: String, failed: &[&str], at: &str, of: (&str, &Path)) -> Option<&'static CoreInfo> {
        let there = |core: &CoreInfo| dirs.core_path(core).exists();
        let facts = |core: &CoreInfo| if core.version.is_empty() { String::new() } else { t!("Version: {version}", version = core.version) };
        let title = format!("{name}\n{}", t!("Select a core"));
        if crate::catalog::is_old(dirs) && self.has_internet() {
            let (progress, to) = (Arc::<Progress>::default(), dirs.clone());
            let shared = progress.clone();
            // What is known already does as well.
            if let Some(Err(e)) = self.wait(t!("Asking which cores there are..."), &progress, move || crate::catalog::refresh(&to, &shared)) {
                eprintln!("rfe: {e}");
            }
            if self.closing {
                return None;
            }
        }
        let mut known: Vec<&'static CoreInfo> = for_system(of.0).iter().collect();
        known.sort_by_key(|c| failed.contains(&c.id));
        let mut at = known.iter().position(|c| c.id == at).unwrap_or(0);
        loop {
            let lines: Vec<Line> = known.iter().map(|c| Line { name: if c.experimental { t!("{name} (experimental)", name = c.name) } else { c.name.into() }, value: if there(c) { t!("Installed") } else { t!("Download") }.into(), about: c.about, facts: facts(c), boxed: crate::bios::report(dirs, &self.settings, c.id, of.0, of.1), ..Default::default() }).collect();
            at = self.pick_at(&title, text, &problem, &lines, at, false)?.0;
            let core = *known.get(at)?;
            if there(core) {
                return Some(core);
            }
            problem = String::new();
            if !self.may_download() {
                if self.closing {
                    return None;
                }
                continue;
            }
            let (progress, dest) = (Arc::new(Progress::default()), dirs.core_path(core));
            let shared = progress.clone();
            problem = match self.wait(&t!("Downloading {name}", name = core.name), &progress, move || crate::cores::download(core, &dest, &shared)) {
                Some(Ok(())) => return Some(core),
                Some(Err(e)) => t!("Download failed: {e}", e),
                None if self.closing => return None,
                None => String::new(),
            };
        }
    }

    /// Like `pick`, from the line `at` on. Whether left or right was pressed is told too: up or down
    pub(super) fn pick_at(&mut self, title: &str, text: &str, problem: &str, lines: &[Line], at: usize, turns: bool) -> Option<(usize, How)> {
        self.pick_until(title, text, problem, lines, at, turns, &|| false).ok().flatten()
    }

    /// The same, but Err as soon as `other` says so: the page is to be another one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pick_until(&mut self, title: &str, text: &str, problem: &str, lines: &[Line], at: usize, turns: bool, other: &dyn Fn() -> bool) -> Result<Option<(usize, How)>, ()> {
        self.answers.clear();
        let (head, subtitle) = title.split_once('\n').unwrap_or((title, ""));
        if let Some(menu) = &mut self.menu {
            let items = lines.iter().map(|l| Item { name: &l.name, value: l.value.clone(), note: l.note.clone(), count: l.count, fixed: self.reading || l.grey, grey: l.grey, about: l.about, facts: l.facts.clone(), boxed: l.boxed.clone(), resets: l.resets, ..Default::default() }).collect();
            menu.show(&Page { title: head, subtitle, text, problem, items, turns, mono: self.mono, actions: self.apart, ..Default::default() });
            menu.point_at(at.min(lines.len().saturating_sub(1)));
        } else {
            // There the value is next to the name.
            let names: Vec<String> = lines.iter().map(|l| {
                let name = if l.value.is_empty() { l.name.clone() } else { format!("{}: {}", l.name, l.value) };
                if l.count > 0 { format!("{name} ({})", t!("{n} enabled", n = l.count)) } else { name }
            }).collect();
            let items = lines.iter().zip(&names).map(|(l, name)| Item { name, note: l.note.clone(), ..Default::default() }).collect();
            self.show(title, text, problem, items, Some(if self.mono { t!("OK") } else if turns { t!("Next Value") } else { t!("Choose") }));
            unsafe { rfq_turns(turns) };
            unsafe { rfq_mono(self.mono) };
            if lines.iter().any(|l| !l.about.is_empty()) {
                let (abouts, facts): (Vec<_>, Vec<_>) = lines.iter().map(|l| (c(l.about), c(&l.facts))).unzip();
                let boxes: Vec<_> = lines.iter().map(|l| c(l.boxed.as_ref().map_or("", |b| &b.0))).collect();
                let pointers = |v: &[CString]| v.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
                unsafe { rfq_describe(lines.len() as c_int, pointers(&abouts).as_ptr(), pointers(&facts).as_ptr(), pointers(&boxes).as_ptr()) };
            }
            unsafe { rfq_select(at.min(lines.len().saturating_sub(1)) as c_int) };
        }
        loop {
            let events = self.poll();
            self.opened = events.open.filter(|_| self.may_open);
            if events.quit || self.opened.is_some() {
                return Ok(None);
            }
            match self.answer() {
                Some(Answer::Line(n)) => return Ok(Some((n, How::Chosen))),
                Some(Answer::Turn(n, up)) => return Ok(Some((n, How::Turned(up)))),
                Some(Answer::Reset(n)) => return Ok(Some((n, How::Alt))),
                Some(Answer::Back) => return Ok(None),
                None if other() => return Err(()),
                _ => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    /// The shader and the core's options, for this game alone
    fn set_up_game(&mut self, dirs: &Dirs, game: &Entry) -> Result<(), String> {
        let key = game_key(&game.system, &game.path);
        let core = self.core_of(dirs, game);
        let (mut options, mut problem) = (Options::default(), String::new());
        if let Some(core) = core {
            let asked = self.wait(&t!("Loading {core} options...", core = core.name), &Arc::<Progress>::default(), move || options_of(core.id));
            match asked {
                None => return Ok(()),
                Some(Ok(o)) => options = o,
                Some(Err(e)) => problem = e,
            }
        }
        let title = self.title_of(game);
        let name = core.map_or("", |c| c.name);
        let id = core.map_or("", |c| c.id);
        options.categories.retain(|c| options.all.iter().any(|o| o.category == c.0));
        let categories = options.categories.clone();
        let in_page = |category: Option<&str>| -> Vec<CoreOption> {
            let belongs = |o: &&CoreOption| match category {
                Some(c) => o.category == c,
                None => !categories.iter().any(|k| k.0 == o.category),
            };
            options.all.iter().filter(belongs).cloned().collect()
        };
        let shaders = self.shaders.list(&game.system);
        // On which page, and where the hand was on the first
        let (mut page, mut at, mut first): (Option<String>, usize, usize) = (None, 0, 0);
        loop {
            let own = self.settings.own_options(&key, id);
            let usual = self.settings.options(id);
            let shown = in_page(page.as_deref());
            let mut lines: Vec<(String, String)> = Vec::new();
            if page.is_none() {
                let called = |id: Option<&str>| id.map_or(t!("None").into(), |id| shaders.iter().find(|s| s.id == id).map_or(id.to_string(), |s| s.name.clone()));
                let shader = match self.settings.own_shader(&key) {
                    Some(own) => called(own.as_deref()),
                    None => t!("Default ({value})", value = called(self.settings.shader(&game.system).as_deref())),
                };
                lines.push((t!("Shader...").into(), shader));
                lines.extend(categories.iter().map(|c| (format!("{}...", c.1), String::new())));
            }
            let before = lines.len();
            lines.extend(shown.iter().map(|o| {
                let label = |v: &str| o.values.iter().find(|x| x.0 == v).map_or(v.to_string(), |x| x.1.clone());
                let value = own.get(&o.key).map_or_else(|| t!("Default ({value})", value = label(usual.get(&o.key).unwrap_or(&o.usual))), |v| label(v));
                (o.name.clone(), value)
            }));
            if page.is_none() {
                lines.push((USUAL.into(), String::new()));
            }
            let subtitle = match &page {
                None => t!("Settings for this game only").to_string(),
                Some(c) => categories.iter().find(|k| k.0 == *c).map_or(String::new(), |k| k.1.clone()),
            };
            let text = if core.is_none() { t!("Core options require an installed core.") } else if page.is_none() { name } else { "" };
            let mut lines = plain(&lines);
            let options = before..before + shown.len();
            lines.iter_mut().enumerate().for_each(|(i, l)| l.resets = options.contains(&i) || page.is_none() && i == 0);
            let Some((n, how)) = self.pick_at(&format!("{title}\n{subtitle}"), text, &std::mem::take(&mut problem), &lines, at, true) else {
                if self.closing || page.is_none() {
                    return Ok(());
                }
                (page, at) = (None, first);
                continue;
            };
            at = n;
            let up = how.turn().unwrap_or(true);
            let resets = how == How::Alt;
            let result = if resets && page.is_none() && n == 0 {
                self.settings.set_own_shader(&key, None)
            } else if page.is_none() && n == 0 {
                // "" is no shader.
                let all: Vec<&str> = std::iter::once("").chain(shaders.iter().map(|s| s.id.as_str())).collect();
                let now = self.settings.own_shader(&key).map(|s| s.unwrap_or_default());
                let next = turned(&all, now.as_deref(), up);
                self.settings.set_own_shader(&key, next.map(|s| Some(s).filter(|s| !s.is_empty())))
            } else if n < before {
                if how == How::Chosen {
                    (page, first, at) = (Some(categories[n - 1].0.clone()), n, 0);
                }
                Ok(())
            } else if let Some(o) = shown.get(n - before) {
                let all: Vec<&str> = o.values.iter().map(|v| v.0.as_str()).collect();
                self.settings.set_own_option(&key, id, &o.key, if resets { None } else { turned(&all, own.get(&o.key).map(String::as_str), up) })
            } else if how == How::Chosen {
                own.keys().try_for_each(|o| self.settings.set_own_option(&key, id, o, None)).and_then(|()| self.settings.set_own_shader(&key, None))
            } else {
                Ok(())
            };
            problem = result.err().unwrap_or_default();
        }
    }

    fn edit(&mut self, dirs: &Dirs, game: &Entry) -> Result<Done, String> {
        let key = game_key(&game.system, &game.path);
        let mut at = 0;
        let mut changed = false;
        let mut problem = String::new();
        loop {
            let now = edited(vec![game.clone()], &self.settings).pop().unwrap_or_default();
            let mut lines: Vec<(String, String)> = EDITS.iter().map(|e| (crate::text::of(e.1).to_string(), now.shown(e.0))).collect();
            let header = crate::inspect::has_header(&game.system, &game.path);
            if header {
                lines.push((t!("Header...").into(), String::new()));
            }
            let own = EDITS.iter().any(|e| self.settings.of_game(&key, e.0).is_some());
            if own {
                lines.push((t!("Reset all").into(), String::new()));
            }
            let file = game.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let picked = self.pick_at(&format!("{}\n{}", now.tags.title, t!("Metadata")), &file, &std::mem::take(&mut problem), &plain(&lines), at, false);
            let Some((n, _)) = picked else { return Ok(if changed { Done::Edited } else { Done::Nothing }) };
            at = n;
            match EDITS.get(n) {
                Some((what, name, note)) => {
                    let Some(text) = self.type_in(name, note, "", Some(&now.shown(what))) else { continue };
                    let text = text.trim();
                    // A game without a title could not be told from others.
                    let same = text == game.shown(what) || *what == "title" && text.is_empty();
                    self.settings.set_of_game(&key, what, Some(text).filter(|_| !same))?;
                }
                None if header && n == EDITS.len() => {
                    problem = self.show_header(dirs, game).err().unwrap_or_default();
                    if self.closing {
                        return Ok(Done::Nothing);
                    }
                    continue;
                }
                None => EDITS.iter().try_for_each(|e| self.settings.set_of_game(&key, e.0, None))?,
            }
            changed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn turning() {
        let all = ["a", "b"];
        assert_eq!([None, Some("a"), Some("b"), Some("gone")].map(|n| super::turned(&all, n, true)), [Some("a"), Some("b"), None, Some("a")]);
        assert_eq!([None, Some("a")].map(|n| super::turned(&all, n, false)), [Some("b"), None]);
    }
}
