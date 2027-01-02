//! RetroAchievements in both interfaces: the account and the settings, and pages with a game's
//! achievements and leaderboards. What the desktop window's own settings need is here, too.
use crate::dual::{Arrangement, Layout, Ratio};
use crate::webpad::{self, Hostname};
use super::*;
use super::pause::ago;
use crate::achievements::{self, Account, Achievement, Kind, Listing, Session, Status};
use crate::library::{picture_now, picture_there, Entry};
use crate::mappings::Confirm;
use crate::settings::PauseBy;
use crate::warm::Warm;
use std::sync::{mpsc, Arc};

/// What can be set
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Ra {
    Enabled,
    Account,
    Hardcore,
    Indicators,
}

impl Ra {
    /// Does it have a value that left and right change?
    pub(super) fn turns(self) -> bool {
        matches!(self, Ra::Enabled | Ra::Hardcore | Ra::Indicators)
    }
}

pub(super) struct RaLine {
    pub what: Ra,
    pub name: &'static str,
    pub value: String,
    pub note: &'static str,
}

pub(super) fn on_off(on: bool) -> String {
    if on { t!("On") } else { t!("Off") }.into()
}

/// How an achievement is listed: its value, and its note
fn about(a: &Achievement) -> (String, String) {
    let value = match a {
        a if a.unlocked && a.unsent => t!("Not sent yet").into(),
        a if a.unlocked => t!("Unlocked").into(),
        a if a.unsupported => t!("Not supported").into(),
        a if a.active => t!("Active").into(),
        a if !a.progress.is_empty() => a.progress.clone(),
        _ => String::new(),
    };
    let mut note = vec![a.about.clone(), tn!("{n} point", "{n} points", a.points as usize)];
    match a.kind {
        Kind::Usual => {}
        Kind::Missable => note.push(t!("Missable").into()),
        Kind::Progression => note.push(t!("Progression").into()),
        Kind::Win => note.push(t!("Win condition").into()),
    }
    if a.unlocked && a.hardcore {
        note.push(t!("Hardcore").into());
    }
    match a.when {
        Some(when) => note.push(ago(when)),
        None if a.rarity > 0.0 => note.push(t!("{percent}% of players", percent = format!("{:.1}", a.rarity))),
        None => {}
    }
    note.retain(|n| !n.is_empty());
    (value, note.join(" · "))
}

/// For the pause menu
pub(super) fn short_status(session: &Session) -> String {
    match &session.status {
        Status::Ready => {
            let (done, all) = session.counts();
            format!("{done}/{all}")
        }
        Status::Connecting(Some(_)) | Status::Failed(_) => t!("Unavailable").into(),
        Status::Connecting(None) | Status::Loading => t!("Connecting...").into(),
        Status::Nothing => t!("None").into(),
    }
}

impl Qt {
    pub(super) fn ra_lines(&self) -> Vec<RaLine> {
        let line = |what, name, value: String, note| RaLine { what, name, value, note };
        let on = self.settings.achievements();
        let account = Account::load(&self.secrets);
        let mut lines = vec![line(Ra::Enabled, t!("Achievements"), on_off(on), if on && account.is_none() { t!("Sign-in required") } else { t!("Unlock achievements while playing") })];
        lines.push(match account {
            Some(account) => line(Ra::Account, t!("Account..."), account.user, t!("Signed in")),
            None => line(Ra::Account, t!("Sign in..."), String::new(), t!("RetroAchievements username and password")),
        });
        if on {
            lines.push(line(Ra::Hardcore, t!("Hardcore mode"), on_off(self.settings.hardcore()), t!("Disables Load State. Turning it on restarts the game")));
            lines.push(line(Ra::Indicators, t!("Indicators"), on_off(self.settings.achievement_indicators()), t!("Challenges, progress and leaderboard timers during play")));
        }
        lines
    }

    pub(super) fn change_ra(&mut self, what: Ra) -> Result<(), String> {
        match what {
            Ra::Enabled => {
                let on = !self.settings.achievements();
                self.settings.set_achievements(on)?;
                if on && Account::load(&self.secrets).is_none() { self.sign_in().map(|_| ()) } else { Ok(()) }
            }
            Ra::Account => match Account::load(&self.secrets) {
                None => self.sign_in().map(|_| ()),
                Some(account) => {
                    let lines = [t!("Cancel"), t!("Sign out")].map(|l| (l.to_string(), String::new()));
                    match self.pick("RetroAchievements", &t!("Signed in as {user}", user = account.user), "", &lines) {
                        Some(1) => Account::forget(&self.secrets),
                        _ => Ok(()),
                    }
                }
            },
            Ra::Hardcore => self.settings.set_hardcore(!self.settings.hardcore()),
            Ra::Indicators => self.settings.set_achievement_indicators(!self.settings.achievement_indicators()),
        }
    }

    /// Is there something on this line that the Alt button deletes?
    /// Back to what is usual
    pub(super) fn reset_ra(&mut self, what: Ra) -> Result<(), String> {
        let is = |s: &Settings| match what {
            Ra::Enabled => s.achievements(),
            Ra::Hardcore => s.hardcore(),
            Ra::Indicators => s.achievement_indicators(),
            Ra::Account => false,
        };
        if is(&self.settings) == is(&Settings::usual()) { Ok(()) } else { self.change_ra(what) }
    }

    pub(super) fn can_remove_ra(&self, line: usize) -> bool {
        match self.ra_lines().get(line).map(|l| l.what) {
            Some(Ra::Account) => Account::load(&self.secrets).is_some(),
            _ => false,
        }
    }

    pub(super) fn remove_ra(&mut self, line: usize) -> Result<(), String> {
        match self.ra_lines().get(line).map(|l| l.what) {
            Some(Ra::Account) => Account::forget(&self.secrets),
            _ => Ok(()),
        }
    }

    /// None: cancelled. The password goes to the server, and nowhere else.
    fn sign_in(&mut self) -> Result<Option<Account>, String> {
        let title = t!("Sign in to RetroAchievements");
        let (mut user, mut problem) = (String::new(), String::new());
        loop {
            let Some(typed) = self.type_in(title, t!("Username"), &problem, Some(&user)) else { return Ok(None) };
            user = typed.trim().to_string();
            if user.is_empty() {
                return Ok(None);
            }
            let Some(password) = self.type_in(title, &t!("Password for {user}", user), "", None).filter(|p| !p.is_empty()) else { return Ok(None) };
            let name = user.clone();
            match self.wait(t!("Signing in..."), &Arc::default(), move || achievements::sign_in(&name, &password)) {
                Some(Ok(account)) => {
                    account.save(&self.secrets)?;
                    self.menu.iter().for_each(Menu::saved);
                    return Ok(Some(account));
                }
                Some(Err(e)) => problem = e,
                None => return Ok(None),
            }
        }
    }

    /// Those of a game that is not being played
    pub(super) fn show_achievements_of(&mut self, dirs: &Dirs, game: &Entry) -> Result<(), String> {
        let account = match Account::load(&self.secrets) {
            Some(account) => account,
            None => match self.sign_in()? {
                Some(account) => account,
                None => return Ok(()),
            },
        };
        let warm = Warm::new(dirs, 0);
        let file = if game.locked_on.is_some() {
            crate::lockon::find(&game.path).ok_or(t!("Download required to identify the game."))?.path.clone()
        } else if crate::remote::is_remote(&game.path) {
            let copy = warm.places(&game.path).find(|p| warm.is_here(&game.path) && p.is_file());
            copy.ok_or(t!("Download required to identify the game."))?
        } else {
            game.path.clone()
        };
        let (system, who, hardcore) = (game.system.clone(), account.clone(), self.settings.hardcore());
        match self.wait(t!("Loading achievements..."), &Arc::default(), move || achievements::look_up(&who, &system, &file, hardcore)) {
            Some(listing) => {
                let name = self.title_of(game);
                self.show_listing(&name, &listing?, &account, &mut || {});
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Those of the game that is being played
    pub(super) fn show_achievements(&mut self, game: &mut dyn Game) {
        let Some(session) = game.achievements() else { return };
        let title = format!("{}\n{}", self.title, t!("Achievements"));
        let text = match &session.status {
            Status::Ready => {
                let (listing, account, name) = (session.listing(), session.account.clone(), self.title.clone());
                self.show_listing(&name, &listing, &account, &mut || if let Some(s) = game.achievements() { s.go_on(false) });
                return;
            }
            Status::Connecting(None) | Status::Loading => t!("Connecting to RetroAchievements...").to_string(),
            Status::Connecting(Some(problem)) => format!("{problem}\n{}", t!("Retrying every 30 seconds.")),
            Status::Nothing => t!("RetroAchievements has no achievements for this file.").into(),
            Status::Failed(problem) => problem.clone(),
        };
        self.pick(&title, &text, "", &[(t!("OK").into(), String::new())]);
    }

    /// Waits for something to be chosen. None: back, or something else is wanted, see `passed_on`.
    fn next_line(&mut self, pictures: &mpsc::Receiver<(usize, PathBuf)>, idle: &mut dyn FnMut()) -> Option<usize> {
        loop {
            let events = self.poll();
            if events.quit || events.open.is_some() || events.reset || events.gamepads || self.menu.is_none() && events.menu.is_some() {
                self.passed_on = Some(events);
                return None;
            }
            idle();
            for (line, file) in pictures.try_iter() {
                match &mut self.menu {
                    Some(menu) => menu.set_picture(line, &file),
                    None => unsafe { rfq_item_picture(line as c_int, c_path(&file).as_ptr()) },
                }
            }
            match self.answer() {
                Some(Answer::Line(n)) => return Some(n),
                Some(Answer::Back) => return None,
                _ => std::thread::sleep(Duration::from_millis(8)),
            }
        }
    }

    /// `pictures`: their addresses, or none. `fixed`: from this line on they are only to be read.
    fn show_items(&mut self, title: (&str, &str), text: &str, problem: &str, lines: &[(String, String, String)], pictures: &[String], at: usize, fixed: usize) -> mpsc::Receiver<(usize, PathBuf)> {
        let (found, come) = mpsc::channel();
        let here: Vec<Option<PathBuf>> = pictures.iter().map(|p| picture_there(&self.pictures, p)).collect();
        self.answers.clear();
        if let Some(menu) = &mut self.menu {
            let items = lines.iter().enumerate().map(|(i, (name, value, note))| Item { name, value: value.clone(), note: note.clone(), picture: here.get(i).cloned().flatten(), fixed: i >= fixed, ..Default::default() }).collect();
            menu.show(&Page { title: title.0, subtitle: title.1, text, problem, items, pictures: !pictures.is_empty(), ..Default::default() });
            menu.point_at(at);
        } else {
            let names: Vec<String> = lines.iter().map(|l| if l.1.is_empty() { l.0.clone() } else { format!("{}: {}", l.0, l.1) }).collect();
            let items = lines.iter().zip(&names).map(|(l, name)| Item { name, note: l.2.clone(), ..Default::default() }).collect();
            self.show(&format!("{}\n{}", title.0, title.1), text, problem, items, Some(t!("OK")));
            for (i, file) in here.iter().enumerate() {
                file.iter().for_each(|f| unsafe { rfq_item_picture(i as c_int, c_path(f).as_ptr()) });
            }
            unsafe { rfq_select(at as c_int) };
        }
        let missing: Vec<(usize, String)> = pictures.iter().enumerate().filter(|(i, p)| here[*i].is_none() && !p.is_empty()).map(|(i, p)| (i, p.clone())).collect();
        let folder = self.pictures.clone();
        // Ends with the page: nobody receives them then.
        std::thread::spawn(move || {
            for (i, url) in missing {
                match picture_now(&folder, &url) {
                    Some(file) => if found.send((i, file)).is_err() { return },
                    _ => {}
                }
            }
        });
        come
    }

    fn show_listing(&mut self, name: &str, listing: &Listing, account: &Account, idle: &mut dyn FnMut()) {
        let title = if listing.title.is_empty() { name } else { &listing.title };
        let ((done, all), (points, of)) = (listing.counts(), listing.points());
        let mut subtitle = t!("{done} of {all} achievements, {points} of {of} points", done, all, points, of);
        if listing.hardcore {
            subtitle += &format!(" · {}", t!("Hardcore"));
        }
        let boards = !listing.leaderboards.is_empty() as usize;
        let (mut lines, mut pictures) = (Vec::new(), Vec::new());
        if boards > 0 {
            lines.push((t!("Leaderboards...").to_string(), listing.leaderboards.len().to_string(), String::new()));
            pictures.push(String::new());
        }
        for a in &listing.achievements {
            let (value, note) = about(a);
            lines.push((a.title.clone(), value, note));
            pictures.push(a.badge.clone());
        }
        let mut at = 0;
        loop {
            let come = self.show_items((title, &subtitle), &listing.presence, "", &lines, &pictures, at, boards);
            let Some(n) = self.next_line(&come, idle) else { return };
            at = n;
            if n < boards {
                self.show_leaderboards(title, listing, account, idle);
                if self.passed_on.is_some() || self.closing {
                    return;
                }
            }
        }
    }

    fn show_leaderboards(&mut self, title: &str, listing: &Listing, account: &Account, idle: &mut dyn FnMut()) {
        let lines: Vec<_> = listing.leaderboards.iter().map(|b| (b.title.clone(), String::new(), b.about.clone())).collect();
        let (mut at, mut problem) = (0, String::new());
        loop {
            let come = self.show_items((title, t!("Leaderboards")), "", &problem, &lines, &[], at, lines.len());
            let Some(n) = self.next_line(&come, idle) else { return };
            at = n;
            let Some(board) = listing.leaderboards.get(n) else { continue };
            let (who, id) = (account.clone(), board.id);
            let scores = match self.wait(t!("Loading leaderboard..."), &Arc::default(), move || achievements::scores(&who, id)) {
                Some(Ok(scores)) => scores,
                Some(Err(e)) => {
                    problem = e;
                    continue;
                }
                None if self.closing => return,
                None => continue,
            };
            problem.clear();
            let mut entries: Vec<_> = scores.iter().map(|s| (format!("{}. {}", s.rank, s.user), s.score.clone(), s.when.map_or(String::new(), ago))).collect();
            if entries.is_empty() {
                entries.push((t!("No entries").into(), String::new(), String::new()));
            }
            let mine = scores.iter().position(|s| s.user.eq_ignore_ascii_case(&account.user)).unwrap_or(0);
            let come = self.show_items((&board.title, &board.about), "", "", &entries, &[], mine, 0);
            self.next_line(&come, idle);
            if self.passed_on.is_some() || self.closing {
                return;
            }
        }
    }
}

// What follows is called by qt.cpp's settings, which are open while nothing else goes on.

fn stored() -> Result<(Settings, Secrets), String> {
    let dirs = Dirs::from_env()?;
    Ok((Settings::new(dirs.settings), Secrets { path: dirs.secrets }))
}

/// For `rfe_free`; null if there is nothing to tell
fn problem(result: Result<(), String>) -> *mut c_char {
    result.err().map_or(std::ptr::null_mut(), |e| c(&e).into_raw())
}

/// As JSON. The caller has to give it back to `rfe_free`.
#[no_mangle]
extern "C" fn rfe_options() -> *mut c_char {
    let Ok((settings, secrets)) = stored() else { return c("{}").into_raw() };
    let by = settings.pause_by();
    let all = serde_json::json!({
        "achievements": settings.achievements(), "hardcore": settings.hardcore(), "indicators": settings.achievement_indicators(),
        "check updates": settings.checks_updates(), "no updates": crate::releases::may_replace().err(), "version": crate::releases::VERSION,
        "dual screens": crate::dual::systems().into_iter().map(|s| (s, settings.dual_screen(s))).map(|(s, how)| [s.into(), crate::detect::named(s).name, how.layout.id().into(), how.ratio.to_string()]).collect::<Vec<_>>(), "layouts": Layout::all().map(|l| [l.id(), l.name(), l.about()]).collect::<Vec<_>>(), "with ratio": Layout::all().filter(|l| l.has_ratio()).map(Layout::id).collect::<Vec<_>>(),
        "ratios": Ratio::all().map(|r| r.to_string()).collect::<Vec<_>>(), "dead zone": settings.dead_zone(),
        "fps": settings.shows_fps(), "popping": settings.masks_popping(), "confirm": settings.confirm().id(), "account": Account::load(&secrets).map(|a| a.user), "hold": by.hold, "guide": by.guide, "grips": by.grips, "focus": by.focus, "unplug": by.unplug.id(),
        "retroachievements key": secrets.get(RETROACHIEVEMENTS), "plaza key": secrets.get(ROMHACK_PLAZA), "scraper key": secrets.get(SCREENSCRAPER),
        "web": web_json(&settings.web()),
        "web displays": webpad::Display::all().map(|d| [d.id(), d.name()]).collect::<Vec<_>>(), "web scales": webpad::SCALES.map(|s| serde_json::json!([s, webpad::scale_name(s)])),
        "web rates": webpad::RATES.map(|r| [r.id(), r.name()]), "web hosts": webpad::hosts().iter().map(|(host, name, note)| serde_json::json!([host_json(host), name, note])).collect::<Vec<_>>(),
    });
    c(&all.to_string()).into_raw()
}

/// "interface" or "typed" and which, or empty
fn host_json(host: &Hostname) -> [String; 2] {
    match host {
        Hostname::Automatic => Default::default(),
        Hostname::Interface(name) => ["interface".into(), name.clone()],
        Hostname::Typed(host) => ["typed".into(), host.clone()],
    }
}

fn web_json(web: &webpad::Config) -> serde_json::Value {
    serde_json::json!({ "on": web.on, "port": web.port, "host": host_json(&web.host), "display": web.display.id(), "scale": web.scale, "rate": web.rate.id() })
}

/// What "Check now" has to say, once it is done
static UPDATE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Looks for a newer rfe, and downloads it for the next start. `rfe_update_state` has the result.
#[no_mangle]
#[cfg(not(target_os = "android"))]
extern "C" fn rfe_update_check() {
    std::thread::spawn(|| {
        let result = crate::cores::Dirs::from_env().and_then(|dirs| crate::releases::fetch_and_say(&dirs, &Default::default()));
        *UPDATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.unwrap_or_else(|e| e));
    });
}

/// The version that was downloaded for the next start. Null: none is. For `rfe_free`
#[no_mangle]
#[cfg(not(target_os = "android"))]
extern "C" fn rfe_update_waiting() -> *mut c_char {
    let version = crate::cores::Dirs::from_env().ok().and_then(|dirs| crate::releases::waiting(&dirs));
    version.map_or(std::ptr::null_mut(), |v| c(&v).into_raw())
}

#[no_mangle]
#[cfg(not(target_os = "android"))]
extern "C" fn rfe_update_discard() {
    if let Ok(dirs) = crate::cores::Dirs::from_env() {
        crate::releases::discard(&dirs);
    }
}

/// Null: not yet. It is said once.
#[no_mangle]
#[cfg(not(target_os = "android"))]
extern "C" fn rfe_update_state() -> *mut c_char {
    UPDATE.lock().unwrap_or_else(|e| e.into_inner()).take().map_or(std::ptr::null_mut(), |text| c(&text).into_raw())
}

/// How the HTTP gamepad is doing with the stored settings: "works" (null: not known) and "problem"
#[no_mangle]
extern "C" fn rfe_web_state() -> *mut c_char {
    let works = stored().ok().map(|s| s.0.web()).filter(|w| w.on).and_then(|w| webpad::is_reached(&w.url()));
    c(&serde_json::json!({ "works": works, "problem": webpad::problem().unwrap_or_default() }).to_string()).into_raw()
}

/// Takes the same again, without the account. Returns what went wrong, or null.
#[no_mangle]
unsafe extern "C" fn rfe_set_options(json: *const c_char) -> *mut c_char {
    let all: serde_json::Value = serde_json::from_slice(CStr::from_ptr(json).to_bytes()).unwrap_or_default();
    let is = |name: &str| all[name].as_bool().unwrap_or(false);
    problem(stored().and_then(|(settings, secrets)| {
        for (field, name) in [("retroachievements key", RETROACHIEVEMENTS), ("plaza key", ROMHACK_PLAZA), ("scraper key", SCREENSCRAPER)] {
            if let Some(key) = all[field].as_str().filter(|k| k.trim() != secrets.get(name)) {
                secrets.set(name, key)?;
            }
        }
        // Only what is new: the game that is running takes notice.
        if is("achievements") != settings.achievements() {
            settings.set_achievements(is("achievements"))?;
        }
        if is("hardcore") != settings.hardcore() {
            settings.set_hardcore(is("hardcore"))?;
        }
        if is("indicators") != settings.achievement_indicators() {
            settings.set_achievement_indicators(is("indicators"))?;
        }
        if is("fps") != settings.shows_fps() {
            settings.set_shows_fps(is("fps"))?;
        }
        if is("popping") != settings.masks_popping() {
            settings.set_masks_popping(is("popping"))?;
        }
        let confirm = Confirm::from_id(all["confirm"].as_str().unwrap_or_default());
        if confirm != settings.confirm() {
            settings.set_confirm(confirm)?;
        }
        if is("check updates") != settings.checks_updates() {
            settings.set_checks_updates(is("check updates"))?;
        }
        for system in crate::dual::systems() {
            // Its layout and its ratio
            let Some([layout, ratio]) = all["dual screens"][system].as_array().map(|s| [0, 1].map(|i| s.get(i).and_then(|v| v.as_str()).unwrap_or_default())) else { continue };
            let how = Arrangement { layout: Layout::from_id(layout), ratio: Ratio::read(ratio) };
            if how != settings.dual_screen(system) {
                settings.set_dual_screen(system, how)?;
            }
        }
        let far = all["dead zone"].as_u64().map_or(settings.dead_zone(), |n| n as u32);
        if far != settings.dead_zone() {
            settings.set_dead_zone(far)?;
            crate::input::set_dead_zone(far);
        }
        let web = &all["web"];
        if *web != web_json(&settings.web()) {
            let word = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
            settings.set_web(&webpad::Config {
                on: web["on"] == true, port: web["port"].as_u64().and_then(|p| p.try_into().ok()).unwrap_or(webpad::PORT),
                host: if web["host"][0] == "interface" { Hostname::Interface(word(&web["host"][1])) } else { webpad::Config::host_from(&word(&web["host"][1]))? },
                display: webpad::Display::from_id(&word(&web["display"])), scale: web["scale"].as_u64().unwrap_or(1) as u32, rate: webpad::Rate::from_id(&word(&web["rate"])),
            })?;
        }
        let by = PauseBy { hold: all["hold"].as_u64().unwrap_or(0) as u32, guide: is("guide"), grips: is("grips"), focus: is("focus"), unplug: crate::settings::Unplug::from_id(all["unplug"].as_str().unwrap_or_default()) };
        if by != settings.pause_by() { settings.set_pause_by(by, true) } else { Ok(()) }
    }))
}

/// Takes as long as the server does. Returns what went wrong, or null.
#[no_mangle]
unsafe extern "C" fn rfe_sign_in(user: *const c_char, password: *const c_char) -> *mut c_char {
    let (user, password) = (CStr::from_ptr(user).to_string_lossy(), CStr::from_ptr(password).to_string_lossy());
    problem(stored().and_then(|(_, secrets)| achievements::sign_in(&user, &password)?.save(&secrets)))
}

#[no_mangle]
extern "C" fn rfe_sign_out() -> *mut c_char {
    problem(stored().and_then(|(_, secrets)| Account::forget(&secrets)))
}
