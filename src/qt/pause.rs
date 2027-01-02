//! The pause menu, the same in both modes: as pages of `menu`, over the game's picture, or as
//! lists in the desktop window.
use super::*;
use super::achievements::{self, Ra, RaLine};
use super::home_screen::{web_line, Web};
use crate::dual::Arrangement;
use crate::netplay::rules::next_delay;
use crate::overrides::SHOW_FPS;
use crate::achievements::Account;
use crate::core::{state, CoreOption};
use crate::ui::Shading;
use std::time::SystemTime;

/// A game that is not paused moves behind the menu this often. It takes time that the game needs too.
const GOING: Duration = Duration::from_millis(500);

const MAIN: [(&str, &str); 13] = [
    (mark!("Resume"), ""),
    (mark!("Console"), mark!("The one with input, picture and sound")),
    (mark!("Save State"), mark!("Save to a slot")),
    (mark!("Load State"), mark!("Load from a slot")),
    (mark!("Achievements"), mark!("RetroAchievements")),
    (mark!("Manual..."), ""),
    (mark!("Gamepads"), mark!("Players and button mappings")),
    (mark!("Core Options"), mark!("Emulator settings")),
    (mark!("Visual Effects"), mark!("Display filters")),
    (mark!("Cable"), mark!("How the console is connected to the TV")),
    (mark!("Settings..."), ""),
    (mark!("Reset"), mark!("Restart the console")),
    (mark!("Exit Game"), ""),
];

/// A state that is older is only overwritten if the user is sure.
const OLD: Duration = Duration::from_secs(20 * 60);

fn is_old(state: Option<SystemTime>) -> bool {
    state.and_then(|t| t.elapsed().ok()).is_some_and(|age| age > OLD)
}

/// "5 minutes ago"
pub(super) fn ago(then: SystemTime) -> String {
    let seconds = then.elapsed().unwrap_or_default().as_secs();
    match seconds {
        0..=59 => t!("Just now").into(),
        60..=3599 => tn!("{n} minute ago", "{n} minutes ago", seconds / 60),
        3600..=86399 => tn!("{n} hour ago", "{n} hours ago", seconds / 3600),
        _ => tn!("{n} day ago", "{n} days ago", seconds / 86400),
    }
}

/// The value after or before the one that is set, round the ends
fn turned(option: &CoreOption, now: &str, up: bool) -> String {
    let count = option.values.len();
    let at = option.values.iter().position(|v| v.0 == now).unwrap_or(0);
    option.values[(at + if up { 1 } else { count - 1 }) % count].0.clone()
}

/// One more or less, up to the ends. `turn`: None goes up, and round the end
fn stepped(now: u64, most: u64, turn: Option<bool>) -> u64 {
    match turn {
        None => (now + 1) % (most + 1),
        Some(true) => (now + 1).min(most),
        Some(false) => now.saturating_sub(1),
    }
}

/// A line of a page, before it is shown
#[derive(Default)]
pub(super) struct Line {
    pub name: String,
    pub value: String,
    pub note: String,
    /// Seen, but not to be changed
    pub fixed: bool,
    /// Alt sets it back to what is usual.
    pub resets: bool,
}

impl Line {
    pub fn new(name: impl Into<String>, value: impl Into<String>, note: impl Into<String>) -> Line {
        Line { name: name.into(), value: value.into(), note: note.into(), ..Default::default() }
    }

    pub fn that_resets(self) -> Line {
        Line { resets: true, ..self }
    }
}

/// What comes of an answer
pub(super) enum Step {
    /// Show this page, with the hand at this line.
    Show(Place, usize),
    Leave(After),
    Quit,
}

const USUAL: &str = mark!("Restore defaults");

/// What the page about the HTTP gamepad has during a game
const WEB: [Web; 4] = [Web::On, Web::Display, Web::Scale, Web::Rate];

/// Those that the settings lead to, after the first line. `tunes`: with netplay's rollback and delay
fn further(system: &str, tunes: bool) -> Vec<Place> {
    let all = [(crate::dual::console(system).is_some(), Place::DualScreen), (!cfg!(target_os = "android"), Place::HttpGamepad), (tunes, Place::Lockstep)];
    all.into_iter().filter(|p| p.0).map(|p| p.1).collect()
}

/// The settings for consoles with two screens
pub(super) fn dual_lines(how: Arrangement) -> [Line; 2] {
    let ratio = if how.layout.has_ratio() { t!("Size of the console's upper screen to its lower one") } else { t!("Only with a layout that has both screens") };
    [Line::new(t!("Layout"), how.layout.name(), how.layout.about()).that_resets(), Line { fixed: !how.layout.has_ratio(), resets: true, ..Line::new(t!("Size ratio"), how.ratio.to_string(), ratio) }]
}

fn categories() -> Vec<(String, String)> {
    let s = state();
    s.categories.iter().filter(|c| s.option_list.iter().any(|o| o.visible && o.category == c.0)).cloned().collect()
}

/// Those of a page: of a category, or if there are categories, those outside of them
fn options(category: Option<&str>) -> Vec<CoreOption> {
    let known = categories();
    let s = state();
    let belongs = |o: &&CoreOption| match category {
        Some(c) => o.category == c,
        None => !known.iter().any(|k| k.0 == o.category),
    };
    s.option_list.iter().filter(|o| o.visible && o.values.len() > 1).filter(belongs).cloned().collect()
}

impl Qt {
    /// What a shader is called
    pub(super) fn shader_name(&self, id: &str, system: &str) -> String {
        self.shaders.list(system).into_iter().find(|e| e.id == id).map_or(id.into(), |e| e.name)
    }

    /// Puts a shader to use, as the user has adjusted it.
    pub(super) fn use_shader(&mut self, system: &str, id: Option<&str>) -> Result<(), String> {
        let preset = id.map(|id| {
            let mut preset = self.shaders.load(id)?;
            let mine = self.settings.parameters(system, id);
            preset.parameters.iter_mut().for_each(|p| p.value = mine.get(&p.id).map_or(p.value, |v| v.clamp(p.least, p.most)));
            Ok::<_, String>(preset)
        }).transpose();
        let cable = self.cable(system);
        // 50 pictures a second: then the game has the PAL console's clocks too.
        let pal = state().av.timing.fps.round() as u32 <= 51;
        let preset = preset.map(|p| match cable {
            Some(cable) => Some(p.unwrap_or_default().with_cable(cable, system, pal)),
            None => p,
        });
        let Some(video) = &mut self.video else { return Ok(()) };
        match preset {
            Ok(preset) => video.set_shader(preset),
            Err(e) => {
                let _ = video.set_shader(None);
                Err(e)
            }
        }
    }

    /// What is between the console and its TV: what the user chose, or the default
    pub(super) fn cable(&self, system: &str) -> Option<crate::cable::Cable> {
        let console = crate::cable::console(system)?;
        self.settings.cable(system).unwrap_or(console.default())
    }

    pub(super) fn start_with_shader(&mut self, system: &str) {
        let id = self.settings.shader(system);
        if let Err(e) = self.use_shader(system, id.as_deref()) {
            eprintln!("cannot use the shader {}: {e}", id.unwrap_or_default());
        }
    }

    /// `line`: of `dual_lines`. `up`: None if it was chosen
    pub(super) fn turn_dual(&mut self, system: &str, line: usize, up: Option<bool>) -> Result<(), String> {
        let mut how = self.settings.dual_screen(system);
        match line {
            0 => how.layout = how.layout.next(up != Some(false)),
            _ if how.layout.has_ratio() => how.ratio = how.ratio.turned(up),
            _ => return Ok(()),
        }
        self.set_dual(system, how)
    }

    pub(super) fn reset_dual(&mut self, system: &str, line: usize) -> Result<(), String> {
        let (now, usual) = (self.settings.dual_screen(system), Arrangement::default());
        self.set_dual(system, if line == 0 { Arrangement { layout: usual.layout, ..now } } else { Arrangement { ratio: usual.ratio, ..now } })
    }

    /// During a game, the system is the one that is played.
    fn set_dual(&mut self, system: &str, how: Arrangement) -> Result<(), String> {
        self.settings.set_dual_screen(system, how)?;
        self.video.iter_mut().for_each(|v| v.arrangement = how);
        Ok(())
    }

    /// The game as it is, small, as a PNG
    fn thumbnail(&mut self) -> Result<Vec<u8>, String> {
        const HEIGHT: u32 = 240;
        let video = self.video.as_mut().ok_or("no picture")?;
        let s = state();
        let picture = Picture::of(&s, &s.frame, false);
        let square = picture.width as f32 / picture.height.max(1) as f32;
        let aspect = if picture.aspect > 0.0 { picture.aspect } else { square }.clamp(0.25, 4.0);
        let aspect = if picture.rotation % 2 == 1 { 1.0 / aspect } else { aspect };
        let size = ((HEIGHT as f32 * aspect).round() as u32, HEIGHT);
        // Without the shader, if the game's own picture is here
        let own = image::RgbaImage::from_raw(picture.width, picture.height, s.frame.rgba.clone()).filter(|_| !s.frame.hw && picture.width > 0 && picture.height > 0);
        let whole = match own {
            Some(own) => match picture.rotation % 4 {
                0 => own,
                1 => image::imageops::rotate270(&own),
                2 => image::imageops::rotate180(&own),
                _ => image::imageops::rotate90(&own),
            },
            None => {
                let large = (size.0 * 2, size.1 * 2);
                image::RgbaImage::from_raw(large.0, large.1, video.snapshot(&picture, large, true, false)?).ok_or("no picture")?
            }
        };
        let small = image::imageops::resize(&whole, size.0, size.1, image::imageops::FilterType::Triangle);
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::from(small).to_rgb8().write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        Ok(png.into_inner())
    }

    /// The game as it is, for behind the menu
    fn backdrop(&mut self, moving: bool) {
        let (Some(menu), Some(video)) = (&mut self.menu, &mut self.video) else { return };
        let mut size = (1, 1);
        unsafe { rfq_menu_size(&mut size.0, &mut size.1) };
        let mut s = state();
        // There is a new one if the game goes on.
        let fresh = std::mem::take(&mut s.frame.fresh);
        match video.snapshot(&Picture::of(&s, &s.frame, fresh), size, !moving, true) {
            Ok(rgba) => menu.set_game_backdrop(rgba, size),
            Err(e) => eprintln!("{e}"),
        }
    }

    /// The page that is open, over the game, which moves on as shaders have it, or if it is not paused
    pub(super) fn draw_beside(&mut self) {
        let (Some(menu), Some(video)) = (&mut self.menu, &mut self.video) else { return };
        #[cfg(target_os = "android")]
        {
            // Nothing can be drawn then.
            if crate::android::is_away() {
                return;
            }
            match crate::android::touchpad_beside() {
                Some((room, layers)) => video.set_touchpad(Some(room), layers),
                None => video.set_touchpad(None, Vec::new()),
            }
        }
        let page = menu.draw_over(video.size());
        let is_new = page.is_some();
        if is_new {
            video.set_page(page);
            self.pads.begin_quiet();
        }
        let now = Instant::now();
        let next = self.beside.unwrap_or_else(|| {
            unsafe { rfq_menu_over() };
            now
        });
        let mut s = state();
        let period = Duration::from_secs_f64(1.0 / if s.av.timing.fps > 1.0 { s.av.timing.fps } else { 60.0 });
        let moves = if crate::netplay::play::goes_on() { s.frame.fresh } else { now >= next };
        // Not to catch up on more than one
        self.beside = Some(if moves { (next + period).max(now) } else { next });
        if !moves && !is_new {
            return;
        }
        let fresh = std::mem::take(&mut s.frame.fresh);
        if let Err(e) = video.show(&Picture::of(&s, &s.frame, fresh), !moves) {
            eprintln!("{e}");
        }
    }

    /// The page is not over the game any more. True: it was.
    pub(super) fn end_beside(&mut self) -> bool {
        if let Some(video) = self.video.as_mut().filter(|_| self.beside.is_some()) {
            video.set_page(None);
        }
        self.beside.take().is_some()
    }

    /// Another page is there now, with a picture of the game behind it, which may look different meanwhile.
    pub(super) fn leave_beside(&mut self) {
        if self.end_beside() {
            self.backdrop(false);
        }
    }

    /// How long the pause menu has nothing to do
    fn rest(&self) -> Duration {
        let usual = Duration::from_millis(8);
        match self.beside {
            Some(_) if crate::netplay::play::goes_on() => Duration::from_millis(2),
            Some(next) => next.saturating_duration_since(Instant::now()).min(usual),
            None => usual,
        }
    }

    fn show_place(&mut self, game: &mut dyn Game, place: &Place, line: usize, problem: &str) {
        let system = game.system().to_string();
        let problem = if problem.is_empty() && crate::stream::is_cut_off() { t!("Disc streaming: server connection lost") } else { problem };
        let mut subtitle: String;
        let mut text = "";
        let (mut turns, mut beside) = (false, false);
        let lines: Vec<Line> = match place {
            Place::Main => {
                subtitle = if crate::netplay::play::goes_on() { t!("The game goes on.") } else { t!("Paused") }.into();
                let shader = self.settings.shader(&system).map_or(t!("None").into(), |id| self.shader_name(&id, &system));
                let cable = self.cable(&system).map_or(t!("None"), crate::cable::Cable::name);
                let cable = if self.settings.cable(&system).is_none() { t!("Default ({value})", value = cable) } else { cable.into() };
                let status = game.achievements().map(|s| achievements::short_status(s)).unwrap_or_default();
                let manual = manual::count(game.dirs(), game.system(), game.rom());
                let console = game.consoles().map_or(String::new(), |(shown, count)| t!("{n} of {count}", n = shown + 1, count));
                turns = self.several.is_some();
                let value = |name| match name {
                    "Console" => &console,
                    "Visual Effects" => shader.as_str(),
                    "Cable" => &cable,
                    "Achievements" => &status,
                    "Manual..." => &manual,
                    _ => "",
                };
                self.main_lines(&system).map(|(name, note)| Line::new(crate::text::of(name), value(name), match self.several {
                    Some(1) if name == "Console" => t!("The stress test has only one. Add more in its settings, in the library"),
                    _ => crate::text::of(note),
                })).collect()
            }
            Place::Save | Place::Load => {
                subtitle = if *place == Place::Save { t!("Save State") } else { t!("Load State") }.into();
                game.states().iter().enumerate().map(|(i, t)| Line::new(t!("Slot {n}", n = i + 1), t.map_or(t!("Empty").into(), ago), "")).collect()
            }
            Place::Options(category) => {
                subtitle = t!("Core Options").into();
                turns = true;
                let mut lines = Vec::new();
                if let Some(c) = category {
                    subtitle.push_str(&categories().iter().find(|k| k.0 == *c).map(|k| format!(": {}", k.1)).unwrap_or_default());
                } else {
                    text = t!("Some options require restarting the game.");
                    lines.extend(categories().into_iter().map(|c| Line::new(format!("{}...", c.1), "", "")));
                }
                let s = options(category.as_deref());
                lines.extend(s.into_iter().map(|o| {
                    let now = state().option_value(&o.key);
                    let label = o.values.iter().find(|v| v.0 == now).map_or(now.clone(), |v| v.1.clone());
                    let about = game.overrides().option(&o.key).map_or_else(|| o.about.lines().next().unwrap_or("").into(), |o| o.about());
                    Line::new(o.name, label, about).that_resets()
                }));
                if lines.is_empty() {
                    lines.push(Line::new(t!("No options"), "", ""));
                } else if category.is_some() || categories().is_empty() {
                    lines.push(Line::new(crate::text::of(USUAL), "", ""));
                }
                lines
            }
            Place::Shaders(page) => {
                let lines;
                ((subtitle, turns, lines), beside) = (self.shading_lines(&system, page), true);
                lines
            }
            Place::DualScreen => {
                ((subtitle, turns), beside) = ((crate::dual::settings_name(&system).unwrap_or_default().into(), true), true);
                dual_lines(self.settings.dual_screen(&system)).into()
            }
            Place::HttpGamepad => {
                (subtitle, turns) = (t!("HTTP Gamepad").into(), true);
                let now = self.settings.web();
                WEB.iter().map(|what| web_line(&now, *what)).map(|(name, value, note)| Line::new(name, value, note).that_resets()).collect()
            }
            Place::Settings => {
                (subtitle, turns) = (t!("Settings").into(), true);
                let note = game.overrides().setting(SHOW_FPS).map_or_else(|| t!("Frames per second during play").into(), |o| o.about());
                let fps = Line::new(t!("Show FPS"), achievements::on_off(game.shows_fps()), note).that_resets();
                let more = further(&system, game.tuning().is_some()).into_iter().map(|page| match page {
                    Place::DualScreen => Line::new(format!("{}...", crate::dual::settings_name(&system).unwrap_or_default()), "", t!("Where the console's screens are shown")),
                    Place::HttpGamepad => Line::new(t!("HTTP Gamepad..."), "", t!("Streaming quality, connection display")),
                    _ => Line::new(t!("Netplay Lockstep..."), "", t!("Rollback and delay")),
                });
                [fps].into_iter().chain(more).chain(self.ra_settings().into_iter().map(|l| Line { resets: l.what.turns(), ..Line::new(l.name, l.value, l.note) })).collect()
            }
            Place::Lockstep => {
                (subtitle, turns) = (t!("Netplay Lockstep").into(), true);
                text = if game.consoles().is_some() { t!("During this stress test. Not saved") } else { t!("For all clients, until this game ends.") };
                game.tuning().map_or(Vec::new(), |now| {
                    let rolls = now.most > 0;
                    let host = t!("Only the host can change this");
                    let rollback = if now.each { t!("Only with one console") } else if !rolls { t!("Not supported by this core") } else if !now.own { host } else { t!("Hides delay by predicting input. Needs a fast device.") };
                    vec![
                        Line { fixed: !rolls || !now.own, resets: true, ..Line::new(t!("Rollback frames"), now.rollback.to_string(), rollback) },
                        Line { fixed: !now.own, resets: true, ..Line::new(t!("Delay frames"), if now.auto == Some(true) { t!("Auto ({n})", n = now.delay) } else { now.delay.to_string() }, if now.own { t!("Input delay for all clients") } else { host }) },
                    ]
                })
            }
            Place::Overwrite(slot) => {
                let time = game.states().get(*slot).copied().flatten().map_or_else(String::new, |t| ago(t).to_lowercase());
                subtitle = t!("Really overwrite save state from {time}?", time);
                vec![Line::new(t!("Cancel"), "", ""), Line::new(t!("Overwrite"), "", "")]
            }
            Place::LoadAnyway(_) => {
                (subtitle, text) = (t!("Really load state?").into(), t!("Unsaved progress will be lost."));
                vec![Line::new(t!("Cancel"), "", ""), Line::new(t!("Load State"), "", "")]
            }
            Place::Reset | Place::Exit => {
                let (question, name) = if *place == Place::Reset { (t!("Reset the game?"), t!("Reset")) } else { (t!("Exit the game?"), t!("Exit Game")) };
                (subtitle, text) = (question.into(), t!("Unsaved progress will be lost."));
                vec![Line::new(t!("Cancel"), "", ""), Line::new(name, "", "")]
            }
            Place::Alone => {
                (subtitle, text) = (t!("Netplay").into(), t!("All other clients left."));
                vec![Line::new(t!("OK"), "", "")]
            }
            // Has pages of its own
            Place::Achievements | Place::Manual => return,
        };
        self.answers.clear();
        if self.menu.is_none() {
            // The desktop window has the value next to the name.
            let names: Vec<String> = lines.iter().map(|l| if l.value.is_empty() { l.name.clone() } else { format!("{}: {}", l.name, l.value) }).collect();
            let items = lines.iter().zip(&names).map(|(l, name)| Item { name, note: l.note.clone(), ..Default::default() }).collect();
            let button = if matches!(place, Place::Shaders(Shading::Presets(_) | Shading::Files(_))) { t!("Use") } else if turns && *place != Place::Main { t!("Next Value") } else { t!("Choose") };
            self.show(&format!("{}\n{subtitle}", self.title), text, problem, items, Some(button));
            unsafe { rfq_turns(turns) };
            unsafe { rfq_select(line.min(lines.len().saturating_sub(1)) as c_int) };
        } else if let Some(menu) = &mut self.menu {
            let items = lines.iter().map(|l| Item { name: &l.name, note: l.note.clone(), value: l.value.clone(), fixed: l.fixed, resets: l.resets, grey: l.fixed && *place == Place::DualScreen, still: *place == Place::Main && (l.name != t!("Console") || self.several == Some(1)), ..Default::default() }).collect();
            menu.show(&Page { title: &self.title, subtitle: &subtitle, text, problem, items, turns, beside, ..Default::default() });
            menu.point_at(line.min(lines.len().saturating_sub(1)));
        }
    }

    /// Signing in is for the main screen only, and without an account there is nothing to set.
    fn ra_settings(&self) -> Vec<RaLine> {
        if Account::load(&self.secrets).is_none() {
            return Vec::new();
        }
        self.ra_lines().into_iter().filter(|l| l.what != Ra::Account).collect()
    }

    fn main_lines(&self, system: &str) -> impl Iterator<Item = (&'static str, &'static str)> {
        let (achieving, several) = (self.achieving, self.several);
        // Who has which gamepad is settled before a netplay game begins.
        let netplay = crate::netplay::play::is_on();
        let wired = crate::cable::console(system).is_some();
        MAIN.into_iter().filter(move |l| !(!wired && l.0 == "Cable" || !achieving && l.0 == "Achievements" || several.is_none() && l.0 == "Console" || netplay && l.0 == "Gamepads"))
    }

    /// `name`: as in `secrets`
    pub(super) fn save_key(&mut self, name: &str, key: &str) -> Result<(), String> {
        self.secrets.set(name, key)?;
        if let Some(menu) = &self.menu {
            menu.saved();
        }
        Ok(())
    }

    /// `turn`: left or right instead of choosing
    fn choose(&mut self, game: &mut dyn Game, place: &Place, line: usize, turn: Option<bool>) -> Result<Step, String> {
        let system = game.system().to_string();
        Ok(match place {
            Place::Main => match self.main_lines(&system).nth(line).map_or("", |l| l.0) {
                "Console" => {
                    game.turn_console(turn.unwrap_or(true));
                    self.backdrop(false);
                    Step::Show(Place::Main, line)
                }
                // Only that one has a value.
                _ if turn.is_some() => Step::Show(Place::Main, line),
                "Save State" => Step::Show(Place::Save, 0),
                // Where the newest is
                "Load State" => {
                    let states = game.states();
                    Step::Show(Place::Load, (0..states.len()).max_by_key(|i| (states[*i], std::cmp::Reverse(*i))).unwrap_or(0))
                }
                "Achievements" => Step::Show(Place::Achievements, line),
                "Manual..." => Step::Show(Place::Manual, line),
                "Gamepads" => Step::Leave(After::Gamepads),
                "Core Options" => Step::Show(Place::Options(None), 0),
                "Visual Effects" => Step::Show(Place::Shaders(Shading::Main), 0),
                "Cable" => Step::Show(Place::Shaders(Shading::Cable), self.shading_at(&system, &Shading::Cable)),
                "Settings..." => Step::Show(Place::Settings, 0),
                "Reset" => Step::Show(Place::Reset, 0),
                "Exit Game" => Step::Show(Place::Exit, 0),
                _ => Step::Leave(After::Resume),
            },
            Place::Save if is_old(game.states().get(line).copied().flatten()) => Step::Show(Place::Overwrite(line), 0),
            Place::Overwrite(_) | Place::LoadAnyway(_) if line == 0 => self.back(&system, place, &Place::Main),
            Place::Save | Place::Overwrite(_) => {
                let line = if let Place::Overwrite(slot) = place { *slot } else { line };
                let picture = self.thumbnail().map_err(|e| eprintln!("{e}")).ok();
                self.screen().enter_core()?;
                game.save_state(line, picture)?;
                if let Some(menu) = &self.menu {
                    menu.saved();
                }
                Step::Show(Place::Save, line)
            }
            Place::Load | Place::LoadAnyway(_) => {
                let line = if let Place::LoadAnyway(slot) = place { *slot } else { line };
                if game.states()[line].is_none() {
                    return Err(t!("Slot {n} is empty.", n = line + 1));
                }
                if *place == Place::Load && game.has_progress() {
                    return Ok(Step::Show(Place::LoadAnyway(line), 0));
                }
                self.screen().enter_core()?;
                game.load_state(line)?;
                Step::Leave(After::Resume)
            }
            Place::Options(category) => {
                let categories = if category.is_none() { categories() } else { Vec::new() };
                if let Some(c) = categories.get(line) {
                    return Ok(if turn.is_none() { Step::Show(Place::Options(Some(c.0.clone())), 0) } else { Step::Show(place.clone(), line) });
                }
                let shown = options(category.as_deref());
                match shown.get(line - categories.len()) {
                    Some(option) => {
                        let new = turned(option, &state().option_value(&option.key), turn.unwrap_or(true));
                        if game.achievements().is_some_and(|s| !s.allows(&option.key, &new)) {
                            return Err(t!("Not allowed in hardcore mode.").into());
                        }
                        state().choose_option(&option.key, Some(&new));
                        if game.overrides().option(&option.key).is_none() {
                            self.settings.set_option(game.core(), &option.key, Some(&new))?;
                        }
                    }
                    None if turn.is_none() => {
                        for option in &shown {
                            match game.overrides().option(&option.key) {
                                Some(o) => state().choose_option(&option.key, Some(&o.value)),
                                None => {
                                    state().choose_option(&option.key, None);
                                    self.settings.set_option(game.core(), &option.key, None)?;
                                }
                            }
                        }
                    }
                    None => {}
                }
                self.screen().enter_core()?;
                game.refresh_options();
                Step::Show(place.clone(), line)
            }
            Place::Shaders(page) => {
                let name = game.rom().file_stem().unwrap_or_default().to_string_lossy().into_owned();
                self.choose_shading(&name, &system, page, line, turn)?
            }
            Place::Settings => {
                let pages = further(&system, game.tuning().is_some());
                match line.checked_sub(1 + pages.len()) {
                    None if line == 0 => game.show_fps(!game.shows_fps())?,
                    None => return Ok(if turn.is_none() { Step::Show(pages[line - 1].clone(), 0) } else { Step::Show(Place::Settings, line) }),
                    Some(n) => self.ra_settings().get(n).map(|l| l.what).map_or(Ok(()), |what| self.change_ra(what))?,
                }
                Step::Show(Place::Settings, line)
            }
            Place::HttpGamepad => {
                WEB.get(line).map_or(Ok(()), |what| self.change_web(*what, turn))?;
                Step::Show(Place::HttpGamepad, line)
            }
            Place::DualScreen => {
                self.turn_dual(&system, line, turn)?;
                self.backdrop(false);
                Step::Show(Place::DualScreen, line)
            }
            Place::Lockstep => {
                if let Some(now) = game.tuning().filter(|n| n.own) {
                    let delay = now.chosen_delay();
                    let (rollback, delay) = match now.auto {
                        _ if line == 0 => (stepped(now.rollback, now.most, turn), delay),
                        None => (now.rollback, Some(stepped(now.delay, now.most_delay, turn))),
                        Some(_) => (now.rollback, next_delay(delay, now.most_delay, turn)),
                    };
                    game.tune(rollback, delay);
                }
                Step::Show(Place::Lockstep, line)
            }
            Place::Achievements | Place::Manual | Place::Alone => Step::Show(Place::Main, 0),
            Place::Reset if line == 1 => Step::Leave(After::Reset),
            Place::Exit if line == 1 => Step::Quit,
            Place::Reset | Place::Exit => self.back(&system, place, &Place::Main),
        })
    }

    /// Where the button for going back leads. `start`: where the menu was opened
    /// The line's value is as usual again.
    fn reset(&mut self, game: &mut dyn Game, place: &Place, line: usize) -> Result<(), String> {
        let system = game.system().to_string();
        match place {
            Place::Options(category) => {
                let above = if category.is_none() { categories().len() } else { 0 };
                let shown = options(category.as_deref());
                let Some(option) = line.checked_sub(above).and_then(|n| shown.get(n)) else { return Ok(()) };
                let set = game.overrides().option(&option.key).map(|o| o.value.clone());
                if game.achievements().is_some_and(|s| !s.allows(&option.key, set.as_ref().unwrap_or(&option.usual))) {
                    return Err(t!("Not allowed in hardcore mode.").into());
                }
                state().choose_option(&option.key, set.as_deref());
                if set.is_none() {
                    self.settings.set_option(game.core(), &option.key, None)?;
                }
                self.screen().enter_core()?;
                game.refresh_options();
            }
            Place::Shaders(page) => {
                let name = game.rom().file_stem().unwrap_or_default().to_string_lossy().into_owned();
                self.reset_shading(&name, &system, page, line)?;
            }
            Place::HttpGamepad => WEB.get(line).map_or(Ok(()), |what| self.reset_web(*what))?,
            Place::DualScreen => {
                self.reset_dual(&system, line)?;
                self.backdrop(false);
            }
            Place::Settings if line == 0 => {
                let on = game.overrides().setting(SHOW_FPS).map_or(Settings::usual().shows_fps(), |o| o.first);
                game.show_fps(on)?;
            }
            Place::Settings => {
                let pages = further(&system, game.tuning().is_some()).len();
                let what = line.checked_sub(1 + pages).and_then(|n| self.ra_settings().get(n).map(|l| l.what));
                what.map_or(Ok(()), |what| self.reset_ra(what))?;
            }
            Place::Lockstep => {
                if let Some(now) = game.tuning().filter(|n| n.own) {
                    let (rollback, delay) = if line == 0 { (now.usual.0, now.chosen_delay()) } else { (now.rollback, now.usual.1) };
                    game.tune(rollback, delay);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn back(&mut self, system: &str, place: &Place, start: &Place) -> Step {
        if let Place::Shaders(page) = place {
            if let Some((page, at)) = self.shading_back(system, page) {
                return Step::Show(Place::Shaders(page), at);
            }
        }
        let at = |name: &str| self.main_lines(system).position(|l| l.0 == name).unwrap_or(0);
        match place {
            Place::Options(Some(c)) => Step::Show(Place::Options(None), categories().iter().position(|k| k.0 == *c).unwrap_or(0)),
            Place::Alone => Step::Show(Place::Main, 0),
            place if place == start || *place == Place::Main => Step::Leave(After::Resume),
            Place::Save => Step::Show(Place::Main, at("Save State")),
            Place::Overwrite(slot) => Step::Show(Place::Save, *slot),
            Place::LoadAnyway(slot) => Step::Show(Place::Load, *slot),
            Place::Load => Step::Show(Place::Main, at("Load State")),
            Place::Options(None) => Step::Show(Place::Main, at("Core Options")),
            Place::Shaders(Shading::Cable) => Step::Show(Place::Main, at("Cable")),
            Place::Shaders(_) => Step::Show(Place::Main, at("Visual Effects")),
            Place::Achievements => Step::Show(Place::Main, at("Achievements")),
            Place::Manual => Step::Show(Place::Main, at("Manual...")),
            Place::Reset => Step::Show(Place::Main, at("Reset")),
            Place::Exit => Step::Show(Place::Main, at("Exit Game")),
            Place::DualScreen | Place::HttpGamepad | Place::Lockstep => Step::Show(Place::Settings, 1 + further(system, true).iter().position(|p| p == place).unwrap_or(0)),
            Place::Settings | Place::Main => Step::Show(Place::Main, at("Settings...")),
        }
    }

    pub(super) fn run_pause(&mut self, game: &mut dyn Game, mut start: Place) -> Choice<After> {
        let mut place = start.clone();
        (self.achieving, self.several) = (game.achievements().is_some(), game.consoles().map(|c| c.1));
        self.passed_on = None;
        self.backdrop(false);
        self.show_place(game, &place, 0, "");
        let mut previewed = Instant::now();
        let mut tuning = game.tuning();
        loop {
            if place == Place::Achievements {
                self.show_achievements(game);
                if self.passed_on.is_none() && !self.closing {
                    if start == Place::Achievements {
                        return Choice::Picked(After::Resume);
                    }
                    place = Place::Main;
                    let line = self.main_lines(game.system()).position(|l| l.0 == "Achievements").unwrap_or(0);
                    self.show_place(game, &place, line, "");
                }
            }
            if place == Place::Manual {
                let (dirs, system, rom, title) = (game.dirs().clone(), game.system().to_string(), game.rom().to_path_buf(), self.title.clone());
                let result = self.show_manual(&dirs, &title, &system, &rom);
                if start == Place::Manual && result.is_ok() && !self.closing {
                    return Choice::Picked(After::Resume);
                }
                (place, start) = (Place::Main, if start == Place::Manual { Place::Main } else { start });
                let line = self.main_lines(&system).position(|l| l.0 == "Manual...").unwrap_or(0);
                self.show_place(game, &place, line, &result.err().unwrap_or_default());
            }
            let events = self.passed_on.take().unwrap_or_else(|| self.poll());
            if let Some(session) = game.achievements() {
                session.go_on(false);
            }
            if events.quit {
                return Choice::Quit;
            }
            if let Some(path) = events.open {
                return Choice::Open(path);
            }
            // The desktop window's menu bar still works.
            if events.reset || events.gamepads {
                return Choice::Picked(if events.reset { After::Reset } else { After::Gamepads });
            }
            if let Some(other) = events.menu.filter(|_| self.menu.is_none()) {
                (place, start) = (other.clone(), other);
                self.show_place(game, &place, 0, "");
            }
            if std::mem::take(&mut self.guide) {
                return Choice::Picked(After::Resume);
            }
            // The host has changed it, or is gone.
            let now = game.tuning();
            if tuning != now && place == Place::Lockstep {
                let line = self.menu.as_ref().map_or(0, Menu::selected);
                place = if now.is_some() { place } else { Place::Settings };
                self.show_place(game, &place, line, "");
            }
            tuning = now;
            // Turned round
            if self.beside.is_none() && self.menu.as_ref().is_some_and(Menu::has_old_backdrop) {
                self.backdrop(false);
            }
            // Also of a game that others go on with
            if self.beside.is_none() && self.menu.is_some() && crate::netplay::play::goes_on() && previewed.elapsed() > GOING {
                self.backdrop(true);
                previewed = Instant::now();
            }
            let (step, line) = match self.answer() {
                None | Some(Answer::Clear(_) | Answer::Add(_) | Answer::Alt | Answer::Remove(_) | Answer::Moved(..) | Answer::Text(_)) => {
                    std::thread::sleep(self.rest());
                    continue;
                }
                Some(Answer::Back) => (Ok(self.back(&game.system().to_string(), &place, &start)), 0),
                Some(Answer::Line(n)) => (self.choose(game, &place, n, None), n),
                Some(Answer::Turn(n, up)) => (self.choose(game, &place, n, Some(up)), n),
                Some(Answer::Reset(n)) => (self.reset(game, &place, n).map(|()| Step::Show(place.clone(), n)), n),
            };
            match step {
                Ok(Step::Show(next, line)) => {
                    place = next;
                    self.show_place(game, &place, line, "");
                }
                Ok(Step::Leave(after)) => return Choice::Picked(after),
                Ok(Step::Quit) => return Choice::Quit,
                Err(e) => self.show_place(game, &place, line, &e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        let before = |s| ago(SystemTime::now() - Duration::from_secs(s));
        assert_eq!([before(3), before(70), before(7300), before(200_000)], ["Just now", "1 minute ago", "2 hours ago", "2 days ago"]);
    }

    #[test]
    fn turning_options() {
        let values = ["a", "b", "c"].map(|v| (v.to_string(), v.to_string())).to_vec();
        let o = CoreOption { key: "k".into(), name: "K".into(), about: String::new(), category: String::new(), values, usual: "a".into(), visible: true };
        assert_eq!([turned(&o, "a", true), turned(&o, "a", false), turned(&o, "c", true)], ["b", "c", "a"]);
    }
}
