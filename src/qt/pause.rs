//! The pause menu, the same in both modes: as pages of `menu`, over the game's picture, or as
//! lists in the desktop window.
use super::*;
use crate::core::{state, CoreOption};
use crate::shader::Entry;
use std::time::SystemTime;

/// While a shader is chosen or adjusted, it moves in the background this often.
const PREVIEW: Duration = Duration::from_millis(180);

const MAIN: [(&str, &str); 11] = [
    (mark!("Resume"), ""),
    (mark!("Save State"), mark!("Save to a slot")),
    (mark!("Load State"), mark!("Load from a slot")),
    (mark!("Achievements"), mark!("RetroAchievements")),
    (mark!("Manual..."), ""),
    (mark!("Gamepads"), mark!("Players and button mappings")),
    (mark!("Core Options"), mark!("Emulator settings")),
    (mark!("Shader"), mark!("Display filters")),
    (mark!("Settings..."), ""),
    (mark!("Reset"), mark!("Restart the console")),
    (mark!("Exit Game"), ""),
];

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

/// A line of a page, before it is shown
#[derive(Default)]
struct Line {
    name: String,
    value: String,
    note: String,
}

impl Line {
    fn new(name: impl Into<String>, value: impl Into<String>, note: impl Into<String>) -> Line {
        Line { name: name.into(), value: value.into(), note: note.into() }
    }
}

/// What comes of an answer
enum Step {
    /// Show this page, with the hand at this line.
    Show(Place, usize),
    Leave(After),
    Quit,
}

const USUAL: &str = mark!("Restore defaults");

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
    fn shader_name(&self, id: &str, system: &str) -> String {
        self.shaders.list(system).into_iter().find(|e| e.id == id).map_or(id.into(), |e| e.name)
    }

    /// Puts a shader to use, as the user has adjusted it.
    fn use_shader(&mut self, id: Option<&str>) -> Result<(), String> {
        let preset = id.map(|id| {
            let mut preset = self.shaders.load(id)?;
            let mine = self.settings.parameters(id);
            preset.parameters.iter_mut().for_each(|p| p.value = mine.get(&p.id).map_or(p.value, |v| v.clamp(p.least, p.most)));
            Ok::<_, String>(preset)
        }).transpose();
        let Some(video) = &mut self.video else { return Ok(()) };
        match preset {
            Ok(preset) => video.set_shader(preset),
            Err(e) => {
                let _ = video.set_shader(None);
                Err(e)
            }
        }
    }

    pub(super) fn start_with_shader(&mut self, system: &str) {
        let id = self.settings.shader(system);
        if let Err(e) = self.use_shader(id.as_deref()) {
            eprintln!("cannot use the shader {}: {e}", id.unwrap_or_default());
        }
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
                image::RgbaImage::from_raw(large.0, large.1, video.snapshot(&picture, large, true)?).ok_or("no picture")?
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
        let s = state();
        match video.snapshot(&Picture::of(&s, &s.frame, false), size, !moving) {
            Ok(rgba) => menu.set_game_backdrop(rgba, size),
            Err(e) => eprintln!("{e}"),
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
                subtitle = t!("Paused").into();
                let shader = self.settings.shader(&system).map_or(t!("None").into(), |id| self.shader_name(&id, &system));
                let status = game.achievements().map(|s| achievements::short_status(s)).unwrap_or_default();
                let manual = manual::count(game.dirs(), game.rom());
                let value = |name| match name {
                    "Shader" => shader.as_str(),
                    "Achievements" => &status,
                    "Manual..." => &manual,
                    _ => "",
                };
                self.main_lines().map(|(name, note)| Line::new(crate::text::of(name), value(name), crate::text::of(note))).collect()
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
                    Line::new(o.name, label, o.about.lines().next().unwrap_or(""))
                }));
                if lines.is_empty() {
                    lines.push(Line::new(t!("No options"), "", ""));
                } else if category.is_some() || categories().is_empty() {
                    lines.push(Line::new(crate::text::of(USUAL), "", ""));
                }
                lines
            }
            Place::Shaders => {
                (subtitle, beside) = (t!("Shader").into(), true);
                let now = self.settings.shader(&system);
                let used = |yes: bool| if yes { t!("Active") } else { "" };
                let can_adjust = now.is_some() && self.video.as_mut().is_some_and(|v| !v.parameters().is_empty());
                let mut lines = vec![Line::new(t!("None"), used(now.is_none()), t!("Unfiltered"))];
                lines.extend(self.shaders.list(&system).into_iter().map(|e: Entry| Line::new(e.name, used(now.as_deref() == Some(&e.id)), e.about)));
                if can_adjust {
                    lines.push(Line::new(t!("Adjust..."), "", t!("Parameters of the active shader")));
                }
                lines
            }
            Place::Shader => {
                (subtitle, turns, beside) = (self.settings.shader(&system).map_or(String::new(), |id| self.shader_name(&id, &system)), true, true);
                let mut lines: Vec<Line> = self.video.as_mut().map(|v| v.parameters().iter().filter(|p| !p.is_label()).map(|p| Line::new(&p.name, p.shown(), "")).collect()).unwrap_or_default();
                lines.push(Line::new(crate::text::of(USUAL), "", ""));
                lines
            }
            Place::Settings => {
                (subtitle, turns) = ("RetroAchievements".into(), true);
                self.ra_lines().into_iter().map(|l| Line::new(l.name, l.value, l.note)).collect()
            }
            Place::Reset | Place::Exit => {
                let (question, name) = if *place == Place::Reset { (t!("Reset the game?"), t!("Reset")) } else { (t!("Exit the game?"), t!("Exit Game")) };
                (subtitle, text) = (question.into(), t!("Unsaved progress will be lost."));
                vec![Line::new(t!("Cancel"), "", ""), Line::new(name, "", "")]
            }
            // Has pages of its own
            Place::Achievements | Place::Manual => return,
        };
        self.answers.clear();
        if self.menu.is_none() {
            // The desktop window has the value next to the name.
            let names: Vec<String> = lines.iter().map(|l| if l.value.is_empty() { l.name.clone() } else { format!("{}: {}", l.name, l.value) }).collect();
            let items = lines.iter().zip(&names).map(|(l, name)| Item { name, note: l.note.clone(), ..Default::default() }).collect();
            let button = if *place == Place::Shaders { t!("Use") } else if turns { t!("Next Value") } else { t!("Choose") };
            self.show(&format!("{}\n{subtitle}", self.title), text, problem, items, Some(button));
            unsafe { rfq_turns(turns) };
            unsafe { rfq_select(line.min(lines.len().saturating_sub(1)) as c_int) };
        } else if let Some(menu) = &mut self.menu {
            let items = lines.iter().map(|l| Item { name: &l.name, note: l.note.clone(), value: l.value.clone(), ..Default::default() }).collect();
            menu.show(&Page { title: &self.title, subtitle: &subtitle, text, problem, items, turns, beside, ..Default::default() });
            menu.point_at(line.min(lines.len().saturating_sub(1)));
        }
    }

    /// The desktop window has its settings in a window of their own.
    fn main_lines(&self) -> impl Iterator<Item = (&'static str, &'static str)> {
        let (desktop, achieving) = (self.menu.is_none(), self.achieving);
        MAIN.into_iter().filter(move |l| !(desktop && l.0 == "Settings..." || !achieving && l.0 == "Achievements"))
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
            Place::Main => match self.main_lines().nth(line).map_or("", |l| l.0) {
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
                "Shader" => {
                    let now = self.settings.shader(&system);
                    Step::Show(Place::Shaders, self.shaders.list(&system).iter().position(|e| now.as_ref() == Some(&e.id)).map_or(0, |i| i + 1))
                }
                "Settings..." => Step::Show(Place::Settings, 0),
                "Reset" => Step::Show(Place::Reset, 0),
                "Exit Game" => Step::Show(Place::Exit, 0),
                _ => Step::Leave(After::Resume),
            },
            Place::Save => {
                let picture = self.thumbnail().map_err(|e| eprintln!("{e}")).ok();
                self.screen().enter_core()?;
                game.save_state(line, picture)?;
                if let Some(menu) = &self.menu {
                    menu.saved();
                }
                Step::Show(Place::Save, line)
            }
            Place::Load => {
                if game.states()[line].is_none() {
                    return Err(t!("Slot {n} is empty.", n = line + 1));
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
                        self.settings.set_option(game.core(), &option.key, Some(&new))?;
                    }
                    None if turn.is_none() => {
                        for option in &shown {
                            state().choose_option(&option.key, None);
                            self.settings.set_option(game.core(), &option.key, None)?;
                        }
                    }
                    None => {}
                }
                self.screen().enter_core()?;
                game.refresh_options();
                Step::Show(place.clone(), line)
            }
            Place::Shaders => {
                let all = self.shaders.list(&system);
                if line > all.len() {
                    return Ok(Step::Show(Place::Shader, 0));
                }
                let id = line.checked_sub(1).map(|i| all[i].id.clone());
                if let Err(e) = self.use_shader(id.as_deref()) {
                    // A driver's log can be very long.
                    let short: String = e.lines().take(4).collect::<Vec<_>>().join("\n");
                    eprintln!("{}: {e}", id.unwrap_or_default());
                    self.start_with_shader(&system);
                    return Err(short);
                }
                self.settings.set_shader(&system, id.as_deref())?;
                Step::Show(Place::Shaders, line)
            }
            Place::Shader => {
                let Some(id) = self.settings.shader(&system) else { return Ok(Step::Show(Place::Shaders, 0)) };
                let settings = self.settings.clone();
                let parameters = self.screen().parameters();
                match parameters.iter_mut().filter(|p| !p.is_label()).nth(line) {
                    Some(p) => {
                        // Choosing goes round the end; turning stops there.
                        if turn.is_none() && p.value >= p.most { p.value = p.least } else { p.turn(turn.unwrap_or(true)) }
                        settings.set_parameter(&id, &p.id, Some(p.value))?;
                    }
                    None if turn.is_none() => {
                        for p in parameters {
                            p.value = p.usual;
                            settings.set_parameter(&id, &p.id, None)?;
                        }
                    }
                    None => {}
                }
                Step::Show(Place::Shader, line)
            }
            Place::Settings => {
                if let Some(what) = self.ra_lines().get(line).map(|l| l.what).filter(|w| turn.is_none() || w.turns()) {
                    self.change_ra(what)?;
                }
                Step::Show(Place::Settings, line)
            }
            Place::Achievements | Place::Manual => Step::Show(Place::Main, 0),
            Place::Reset if line == 1 => Step::Leave(After::Reset),
            Place::Exit if line == 1 => Step::Quit,
            Place::Reset | Place::Exit => self.back(place, &Place::Main),
        })
    }

    /// Where the button for going back leads. `start`: where the menu was opened
    fn back(&self, place: &Place, start: &Place) -> Step {
        let at = |name: &str| self.main_lines().position(|l| l.0 == name).unwrap_or(0);
        match place {
            Place::Options(Some(c)) => Step::Show(Place::Options(None), categories().iter().position(|k| k.0 == *c).unwrap_or(0)),
            Place::Shader => Step::Show(Place::Shaders, usize::MAX),
            place if place == start || *place == Place::Main => Step::Leave(After::Resume),
            Place::Save => Step::Show(Place::Main, at("Save State")),
            Place::Load => Step::Show(Place::Main, at("Load State")),
            Place::Options(None) => Step::Show(Place::Main, at("Core Options")),
            Place::Shaders => Step::Show(Place::Main, at("Shader")),
            Place::Achievements => Step::Show(Place::Main, at("Achievements")),
            Place::Manual => Step::Show(Place::Main, at("Manual...")),
            Place::Reset => Step::Show(Place::Main, at("Reset")),
            Place::Exit => Step::Show(Place::Main, at("Exit Game")),
            Place::Settings | Place::Main => Step::Show(Place::Main, at("Settings...")),
        }
    }

    pub(super) fn run_pause(&mut self, game: &mut dyn Game, mut start: Place) -> Choice<After> {
        let mut place = start.clone();
        self.achieving = game.achievements().is_some();
        self.passed_on = None;
        self.backdrop(false);
        self.show_place(game, &place, 0, "");
        let mut previewed = Instant::now();
        loop {
            if place == Place::Achievements {
                self.show_achievements(game);
                if self.passed_on.is_none() && !self.closing {
                    if start == Place::Achievements {
                        return Choice::Picked(After::Resume);
                    }
                    place = Place::Main;
                    let line = self.main_lines().position(|l| l.0 == "Achievements").unwrap_or(0);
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
                let line = self.main_lines().position(|l| l.0 == "Manual...").unwrap_or(0);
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
            if matches!(place, Place::Shaders | Place::Shader) && self.menu.is_some() && previewed.elapsed() > PREVIEW {
                self.backdrop(true);
                previewed = Instant::now();
            }
            let (step, line) = match self.answer() {
                None | Some(Answer::Clear(_) | Answer::Add(_) | Answer::Alt | Answer::Remove(_) | Answer::Moved(..) | Answer::Text(_)) => {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                }
                Some(Answer::Back) => (Ok(self.back(&place, &start)), 0),
                Some(Answer::Line(n)) => (self.choose(game, &place, n, None), n),
                Some(Answer::Turn(n, up)) => (self.choose(game, &place, n, Some(up)), n),
            };
            match step {
                Ok(Step::Show(next, line)) => {
                    let was_beside = matches!(place, Place::Shaders | Place::Shader);
                    place = next;
                    if was_beside && place == Place::Main {
                        self.backdrop(false);
                    }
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
