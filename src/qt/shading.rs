//! The shader pages of the pause menu: which preset is used, its parameters and its passes, and for which games.
use super::pause::{Line, Step};
use super::*;
use crate::cable::{self, Cable};
use crate::shader::{Recipe, CUSTOM, MOST_SCALE};
use crate::ui::{Preset, Scope, Shading};

/// What a line does
#[derive(Clone)]
enum Do {
    Show(Shading),
    Use(Option<String>),
    /// Puts a preset's passes after those that are there, or before.
    Combine(String, bool),
    Save,
    /// By its number
    Parameter(usize),
    Defaults,
    Linear(usize),
    Scale(usize),
    Remove(usize),
    /// None: a new one
    File(Option<usize>, String),
    Apply(Scope),
    Forget(Scope),
    Connect(Option<Cable>),
}

/// A driver's log can be very long.
fn short(e: String) -> String {
    eprintln!("{e}");
    e.lines().take(4).collect::<Vec<_>>().join("\n")
}

/// The one after or before `now`
fn next<T: Copy + PartialEq>(all: &[T], now: T, up: bool) -> T {
    let at = all.iter().position(|a| *a == now);
    all[at.map_or(0, |at| (at + if up { 1 } else { all.len() - 1 }) % all.len())]
}

fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

impl Qt {
    fn recipe(&self, system: &str) -> Recipe {
        self.settings.shader(system).and_then(|id| self.shaders.recipe(&id).ok()).unwrap_or_default()
    }

    /// In what way one is set for a scope, as in `Settings::own_shader`
    fn shader_for(&self, system: &str, scope: Scope) -> Option<Option<String>> {
        match scope {
            Scope::Game => self.settings.own_shader(self.settings.game.as_ref()?),
            Scope::System => self.settings.system_shader(Some(system)),
            Scope::All => self.settings.system_shader(None),
        }
    }

    fn set_shader_for(&self, system: &str, scope: Scope, shader: Option<Option<&str>>) -> Result<(), String> {
        match (scope, &self.settings.game) {
            (Scope::Game, Some(game)) => self.settings.set_own_shader(game, shader),
            (Scope::Game, None) => Ok(()),
            (Scope::System, _) => self.settings.set_system_shader(Some(system), shader),
            (Scope::All, _) => self.settings.set_system_shader(None, shader),
        }
    }

    /// Subtitle, whether left and right change values, and the lines
    fn shading(&mut self, system: &str, page: &Shading) -> (String, bool, Vec<(Do, Line)>) {
        let now = self.settings.shader(system);
        let name = |id: Option<&str>| id.map_or(t!("None").into(), |id| self.shader_name(id, system));
        let recipe = self.recipe(system);
        let head = |what: &str| format!("{}: {what}", t!("Visual Effects"));
        match page {
            Shading::Main => {
                let mut lines = vec![(Do::Show(Shading::Presets(Preset::Use)), Line::new(t!("Preset..."), name(now.as_deref()), t!("Predefined shader combinations")))];
                if self.video.as_mut().is_some_and(|v| v.parameters().iter().any(|p| !p.is_label())) {
                    lines.push((Do::Show(Shading::Parameters), Line::new(t!("Parameters..."), "", t!("Parameters of the active shader"))));
                }
                if cable::console(system).is_some() {
                    let cable = self.cable(system, now.as_deref()).map_or(t!("None"), Cable::name);
                    lines.push((Do::Show(Shading::Cable), Line::new(t!("Cable..."), cable, t!("How the console is connected to the TV"))));
                }
                let count = if recipe.len() > 0 { recipe.len().to_string() } else { String::new() };
                lines.push((Do::Show(Shading::Passes), Line::new(t!("Passes..."), count, t!("Shader files, filtering, scale"))));
                if now.is_some() {
                    lines.push((Do::Save, Line::new(t!("Save Preset As..."), "", t!("Passes and parameters, to the shaders folder"))));
                }
                lines.push((Do::Show(Shading::Apply), Line::new(t!("Apply To..."), "", t!("Game, system, or all systems"))));
                (t!("Visual Effects").into(), false, lines)
            }
            Shading::Cable => {
                let now = self.cable(system, now.as_deref());
                let active = |this| if now == this { t!("Active") } else { "" };
                let mut lines = vec![(Do::Connect(None), Line::new(t!("None"), active(None), t!("The game's picture as it is")))];
                if let Some(console) = cable::console(system) {
                    lines.extend(console.cables.iter().map(|c| {
                        let mut about = c.about().to_string();
                        if *c == console.usual {
                            about = format!("{about} ({})", t!("recommended"));
                        } else if cable::is_added(system, *c) {
                            about = format!("{about} ({})", t!("modified console"));
                        }
                        (Do::Connect(Some(*c)), Line::new(c.name(), active(Some(*c)), about))
                    }));
                }
                (head(t!("Cable")), false, lines)
            }
            Shading::Presets(what) => {
                let mut lines = Vec::new();
                if *what == Preset::Use {
                    lines.push((Do::Use(None), Line::new(t!("None"), if now.is_none() { t!("Active") } else { "" }, t!("Unfiltered"))));
                }
                lines.extend(self.shaders.list(system).into_iter().map(|e| {
                    let active = *what == Preset::Use && now.as_ref() == Some(&e.id);
                    let what = match what {
                        Preset::Use => Do::Use(Some(e.id)),
                        Preset::Append => Do::Combine(e.id, true),
                        Preset::Prepend => Do::Combine(e.id, false),
                    };
                    (what, Line::new(e.name, if active { t!("Active") } else { "" }, e.about))
                }));
                let title = match what {
                    Preset::Use => t!("Preset"),
                    Preset::Append => t!("Append Preset"),
                    Preset::Prepend => t!("Prepend Preset"),
                };
                (head(title), false, lines)
            }
            Shading::Parameters => {
                let title = name(now.as_deref());
                let all = self.video.as_mut().map(|v| v.parameters().to_vec()).unwrap_or_default();
                let mut lines: Vec<_> = all.iter().enumerate().filter(|(_, p)| !p.is_label()).map(|(i, p)| {
                    let mut usual = p.clone();
                    usual.value = usual.usual;
                    (Do::Parameter(i), Line::new(&p.name, p.shown(), t!("Default: {value}", value = usual.shown())))
                }).collect();
                lines.push((Do::Defaults, Line::new(t!("Restore defaults"), "", "")));
                (title, true, lines)
            }
            Shading::Passes => {
                let mut lines: Vec<_> = (0..recipe.len()).map(|i| (Do::Show(Shading::Pass(i)), Line::new(t!("Pass {n}...", n = i + 1), last(recipe.shader(i)), recipe.shader(i)))).collect();
                lines.push((Do::Show(Shading::Files(None)), Line::new(t!("Add Pass..."), "", "")));
                lines.push((Do::Show(Shading::Presets(Preset::Append)), Line::new(t!("Append Preset..."), "", t!("Insert its passes after these"))));
                lines.push((Do::Show(Shading::Presets(Preset::Prepend)), Line::new(t!("Prepend Preset..."), "", t!("Insert its passes before these"))));
                (head(t!("Passes")), false, lines)
            }
            Shading::Pass(i) => {
                let linear = match recipe.linear(*i) {
                    None => t!("Unspecified"),
                    Some(true) => t!("Linear"),
                    Some(false) => t!("Nearest"),
                };
                let scale = match recipe.scale(*i) {
                    None => t!("Unspecified").to_string(),
                    Some(Ok(by)) => format!("{by}x"),
                    Some(Err(other)) => other,
                };
                (head(&t!("Pass {n}", n = i + 1)), true, vec![
                    (Do::Show(Shading::Files(Some(*i))), Line::new(t!("Shader File..."), last(recipe.shader(*i)), recipe.shader(*i))),
                    (Do::Linear(*i), Line::new(t!("Filter"), linear, t!("Filtering of the input"))),
                    (Do::Scale(*i), Line::new(t!("Scale"), scale, t!("Output size relative to the input"))),
                    (Do::Remove(*i), Line::new(t!("Remove Pass"), "", "")),
                ])
            }
            Shading::Files(at) => {
                let now = at.map(|i| recipe.shader(i));
                let lines = self.shaders.files().into_iter().map(|f| {
                    let line = Line::new(last(&f), if now == Some(&f) { t!("Active") } else { "" }, &f);
                    (Do::File(*at, f), line)
                }).collect();
                (head(t!("Shader File")), false, lines)
            }
            Shading::Apply => {
                let all = [(Scope::Game, t!("This Game").to_string()), (Scope::System, crate::detect::named(system).name), (Scope::All, t!("All Systems").into())];
                let set: Vec<_> = all.iter().map(|(scope, _)| self.shader_for(system, *scope)).collect();
                let note = t!("Use the active shader here. Games take precedence over systems.");
                let mut lines: Vec<_> = all.iter().zip(&set).map(|((scope, what), set)| (Do::Apply(*scope), Line::new(what, set.as_ref().map_or(t!("Not set").into(), |s| name(s.as_deref())), note))).collect();
                lines.extend(all.iter().zip(&set).filter(|(_, set)| set.is_some()).map(|((scope, what), _)| (Do::Forget(*scope), Line::new(t!("Reset: {what}", what), "", ""))));
                (head(t!("Apply To")), false, lines)
            }
        }
    }

    pub(super) fn shading_lines(&mut self, system: &str, page: &Shading) -> (String, bool, Vec<Line>) {
        let (title, turns, lines) = self.shading(system, page);
        let resets = |what: &Do, line: &Line| matches!(what, Do::Parameter(_) | Do::Linear(_) | Do::Scale(_)) || matches!(what, Do::Apply(_)) && line.value != t!("Not set");
        (title, turns, lines.into_iter().map(|(what, line)| Line { resets: resets(&what, &line), ..line }).collect())
    }

    /// Where the hand is at first
    fn shading_at(&mut self, system: &str, page: &Shading) -> usize {
        self.shading(system, page).2.iter().position(|(_, l)| l.value == t!("Active")).unwrap_or(0)
    }

    /// The page that this one was opened from
    pub(super) fn shading_back(&mut self, system: &str, page: &Shading) -> Option<(Shading, usize)> {
        let to = match page {
            Shading::Main => return None,
            Shading::Presets(Preset::Use) | Shading::Parameters | Shading::Passes | Shading::Apply | Shading::Cable => Shading::Main,
            Shading::Presets(_) | Shading::Pass(_) | Shading::Files(None) => Shading::Passes,
            Shading::Files(Some(i)) => Shading::Pass(*i),
        };
        let at = self.shading(system, &to).2.iter().position(|(what, _)| matches!(what, Do::Show(s) if s == page)).unwrap_or(0);
        Some((to, at))
    }

    /// Makes a change to the passes. What is edited gets a preset of its own, so that others stay as they are.
    fn change_passes(&mut self, game: &str, system: &str, change: impl FnOnce(&mut Recipe)) -> Result<(), String> {
        let old = self.settings.shader(system);
        let mut recipe = self.recipe(system);
        change(&mut recipe);
        if recipe.len() == 0 {
            self.use_shader(system, None)?;
            return self.settings.set_shader(system, None);
        }
        let id = format!("{CUSTOM}{}", if self.settings.game_with_shader().is_some() { game } else { system });
        let file = self.shaders.file(&id);
        let before = std::fs::read(&file).ok();
        self.shaders.save(&id, &recipe)?;
        if let Err(e) = self.use_shader(system, Some(&id)) {
            match before {
                Some(before) => crate::cores::write_atomic(&file, &before).map_err(|e| e.to_string())?,
                None => drop(std::fs::remove_file(&file)),
            }
            self.start_with_shader(system);
            return Err(short(e));
        }
        if old.as_ref() != Some(&id) {
            let new = old.map(|o| self.settings.parameters(system, &o)).unwrap_or_default();
            self.replace_parameters(system, &id, &new)?;
        }
        self.settings.set_shader(system, Some(&id))?;
        self.use_shader(system, Some(&id)).map_err(short)
    }

    fn replace_parameters(&self, system: &str, id: &str, new: &HashMap<String, f32>) -> Result<(), String> {
        self.settings.parameters(system, id).keys().filter(|k| !new.contains_key(*k)).try_for_each(|k| self.settings.set_parameter(system, id, k, None))?;
        new.iter().try_for_each(|(k, v)| self.settings.set_parameter(system, id, k, Some(*v)))
    }

    /// Asks for a name. None: the user gave up.
    fn save_preset(&mut self, system: &str) -> Result<Option<String>, String> {
        let mut problem = "";
        let mut typed: Option<String> = None;
        loop {
            let Some(name) = self.type_in(t!("Save Preset As"), t!("Name"), problem, typed.as_deref()) else { return Ok(None) };
            let name = name.trim().to_string();
            if name.is_empty() {
                return Ok(None);
            }
            problem = if name.starts_with('.') || name.contains(['/', '\\', '\0']) || name.len() > 100 {
                t!("Invalid name.")
            } else if self.shaders.file(&name).exists() {
                t!("A preset with this name already exists.")
            } else {
                let mut recipe = self.recipe(system);
                recipe.bake(self.screen().parameters());
                self.shaders.save(&name, &recipe)?;
                self.replace_parameters(system, &name, &HashMap::new())?;
                self.settings.set_shader(system, Some(&name))?;
                self.use_shader(system, Some(&name)).map_err(short)?;
                return Ok(Some(name));
            };
            typed = Some(name);
        }
    }

    /// Back to what is usual. `game`: its file's name
    pub(super) fn reset_shading(&mut self, game: &str, system: &str, page: &Shading, line: usize) -> Result<(), String> {
        match self.shading(system, page).2.into_iter().nth(line).map(|l| l.0) {
            Some(Do::Parameter(i)) => {
                let Some(id) = self.settings.shader(system) else { return Ok(()) };
                let settings = self.settings.clone();
                let Some(p) = self.screen().parameters().get_mut(i) else { return Ok(()) };
                p.value = p.usual;
                // As with all of them, below
                settings.set_parameter(system, &id, &p.id, settings.game_with_shader().is_some().then_some(p.usual))
            }
            Some(Do::Linear(i)) => self.change_passes(game, system, |r| r.set_linear(i, None)),
            Some(Do::Scale(i)) => self.change_passes(game, system, |r| r.set_scale(i, None)),
            Some(Do::Apply(scope)) => {
                self.set_shader_for(system, scope, None)?;
                self.start_with_shader(system);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// `turn`: left or right instead of choosing. `game`: its file's name
    pub(super) fn choose_shading(&mut self, game: &str, system: &str, page: &Shading, line: usize, turn: Option<bool>) -> Result<Step, String> {
        let stay = |at| Ok(Step::Show(Place::Shaders(page.clone()), at));
        let Some(what) = self.shading(system, page).2.into_iter().nth(line).map(|l| l.0) else { return stay(line) };
        if turn.is_some() && !matches!(what, Do::Parameter(_) | Do::Linear(_) | Do::Scale(_)) {
            return stay(line);
        }
        let up = turn.unwrap_or(true);
        match what {
            Do::Show(next) => {
                let at = self.shading_at(system, &next);
                return Ok(Step::Show(Place::Shaders(next), at));
            }
            Do::Use(id) => {
                if let Err(e) = self.use_shader(system, id.as_deref()) {
                    self.start_with_shader(system);
                    return Err(short(e));
                }
                self.settings.set_shader(system, id.as_deref())?;
            }
            Do::Connect(cable) => {
                let (shader, before) = (self.settings.shader(system), self.cable(system, self.settings.shader(system).as_deref()));
                self.settings.set_cable(system, cable)?;
                if let Err(e) = self.use_shader(system, shader.as_deref()) {
                    self.settings.set_cable(system, before)?;
                    self.start_with_shader(system);
                    return Err(short(e));
                }
            }
            Do::Combine(id, after) => {
                let other = self.shaders.recipe(&id)?;
                self.change_passes(game, system, |r| {
                    let (first, second) = if after { (std::mem::take(r), other) } else { (other, std::mem::take(r)) };
                    *r = first;
                    r.append(second);
                })?;
                return Ok(Step::Show(Place::Shaders(Shading::Passes), 0));
            }
            Do::Save => {
                self.save_preset(system)?;
                if self.closing {
                    return Ok(Step::Quit);
                }
            }
            Do::Parameter(i) => {
                let Some(id) = self.settings.shader(system) else { return stay(line) };
                let settings = self.settings.clone();
                if let Some(p) = self.screen().parameters().get_mut(i) {
                    // Choosing goes round the end; turning stops there.
                    if turn.is_none() && p.value >= p.most { p.value = p.least } else { p.turn(up) }
                    settings.set_parameter(system, &id, &p.id, Some(p.value))?;
                }
            }
            Do::Defaults => {
                let Some(id) = self.settings.shader(system) else { return stay(line) };
                let settings = self.settings.clone();
                // Those of the game would otherwise be what is set for the shader in general.
                let own = settings.game_with_shader().is_some();
                for p in self.screen().parameters() {
                    p.value = p.usual;
                    settings.set_parameter(system, &id, &p.id, own.then_some(p.usual))?;
                }
            }
            Do::Linear(i) => self.change_passes(game, system, |r| r.set_linear(i, next(&[None, Some(true), Some(false)], r.linear(i), up)))?,
            Do::Scale(i) => self.change_passes(game, system, |r| {
                let all: Vec<Option<u32>> = std::iter::once(None).chain((1..=MOST_SCALE).map(Some)).collect();
                let to = match r.scale(i) {
                    Some(Err(_)) => None,
                    now => next(&all, now.and_then(Result::ok), up),
                };
                r.set_scale(i, to);
            })?,
            Do::Remove(i) => {
                self.change_passes(game, system, |r| r.remove(i))?;
                return Ok(Step::Show(Place::Shaders(Shading::Passes), i));
            }
            Do::File(at, file) => {
                let at = at.unwrap_or_else(|| self.recipe(system).len());
                self.change_passes(game, system, |r| r.set_shader(at, &file))?;
                return Ok(Step::Show(Place::Shaders(Shading::Pass(at)), 0));
            }
            Do::Apply(scope) => {
                let now = self.settings.shader(system);
                // The values that are seen stay with it.
                let values = now.as_ref().map(|id| self.settings.parameters(system, id)).unwrap_or_default();
                self.set_shader_for(system, scope, Some(now.as_deref()))?;
                match (now, scope) {
                    (Some(id), Scope::Game) => self.replace_parameters(system, &id, &values)?,
                    (Some(id), Scope::All) => self.settings.set_general_parameters(&id, &values)?,
                    _ => {}
                }
            }
            Do::Forget(scope) => {
                self.set_shader_for(system, scope, None)?;
                self.start_with_shader(system);
            }
        }
        stay(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_round() {
        let all = [None, Some(true), Some(false)];
        assert_eq!([next(&all, None, true), next(&all, None, false), next(&all, Some(false), true)], [Some(true), Some(false), None]);
        assert_eq!((next(&[1, 2], 9, true), last("a/b/c"), last("c")), (1, "c", "c"));
    }
}
