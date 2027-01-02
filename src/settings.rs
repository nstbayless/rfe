//! settings.json: what is set while playing. The options of each core, and the shader of each system.
use crate::cable::Cable;
use crate::dns::Rule;
use crate::dual::{Arrangement, Layout, Ratio};
use crate::look::{self, Look};
use crate::mappings::Confirm;
use crate::stress::{Test, MOST_CONSOLES, MOST_FRAMES};
use crate::warm::{Limits, GIB, MIB};
use crate::cores::write_atomic;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// How often settings or secrets were changed
static CHANGES: AtomicU32 = AtomicU32::new(0);

pub fn changed() {
    CHANGES.fetch_add(1, Relaxed);
}

/// Another number than before: something was set since.
pub fn changes() -> u32 {
    CHANGES.load(Relaxed)
}

/// What opens the pause menu, besides Escape
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PauseBy {
    /// How many seconds Select and Start are held; 0: not at all
    pub hold: u32,
    pub guide: bool,
    /// L4 and R4 (or what is there instead) together
    pub grips: bool,
    /// Big picture mode's window, or Steam took the input
    pub focus: bool,
    pub unplug: Unplug,
}

/// Whether the game pauses when a player's gamepad is gone
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unplug {
    Off,
    /// Only if no player's is left
    Single,
    Always,
}

impl Unplug {
    const ALL: [(Unplug, &'static str); 3] = [(Unplug::Off, "off"), (Unplug::Single, "single"), (Unplug::Always, "always")];

    pub fn id(self) -> &'static str {
        Unplug::ALL[self as usize].1
    }

    pub fn from_id(id: &str) -> Unplug {
        Unplug::ALL.iter().find(|u| u.1 == id).map_or(Unplug::Single, |u| u.0)
    }

    pub fn name(self) -> &'static str {
        match self {
            Unplug::Off => t!("Off"),
            Unplug::Single => t!("Single Player"),
            Unplug::Always => t!("Always"),
        }
    }

    pub fn next(self, up: bool) -> Unplug {
        Unplug::ALL[(self as usize + if up { 1 } else { 2 }) % 3].0
    }

    /// `left`: how many of the players' gamepads are still there, `gone`: how many are not
    pub fn pauses(self, left: usize, gone: usize) -> bool {
        gone > 0 && (self == Unplug::Always || self == Unplug::Single && left == 0)
    }
}

#[derive(Clone)]
pub struct Settings {
    pub path: PathBuf,
    /// The game that is played (see `game_key`). What was set only for it goes before what is usual,
    /// and is what gets changed then.
    pub game: Option<String>,
}

/// What a game is called in the settings. Its folder is not in it, as that can change; nor is it in
/// the names of saves.
pub fn game_key(system: &str, path: &Path) -> String {
    format!("{system}/{}", path.file_name().unwrap_or_default().to_string_lossy())
}

const OPTIONS: &str = "core options";
const SHADERS: &str = "shaders";
const LAST_CORES: &str = "last cores";
/// Of each shader, for the systems that have none of their own for it
const PARAMETERS: &str = "shader parameters";
/// Of "SYSTEM/SHADER"
const SYSTEM_PARAMETERS: &str = "system shader parameters";
/// For single games that have a shader of their own: "SHADER/PARAMETER"
const GAME_PARAMETERS: &str = "game shader parameters";
/// In `SHADERS`, for the systems without one of their own
const ALL_SYSTEMS: &str = "*";
const MULTITAPS: &str = "multitaps";
const LIBRARY: &str = "library";
const MANUALS: &str = "manuals";
const INTERFACE: &str = "interface";
const DUAL_SCREENS: &str = "dual screens";
const ACHIEVEMENTS: &str = "achievements";
const NETPLAY: &str = "netplay";
/// What was set or edited for single games, and the options of cores for them
const GAMES: &str = "games";
const GAME_OPTIONS: &str = "game core options";

impl Settings {
    pub fn new(path: PathBuf) -> Settings {
        Settings { path, game: None }
    }

    /// What is so as long as nobody changes it: there is no such file.
    pub fn usual() -> Settings {
        Settings::new(PathBuf::new())
    }

    fn load(&self) -> Result<Map<String, Value>, String> {
        match std::fs::read(&self.path) {
            Ok(text) => serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(e) => Err(format!("{}: {e}", self.path.display())),
        }
    }

    fn section(&self, kind: &str, of: &str) -> Map<String, Value> {
        let all = self.load().map_err(|e| eprintln!("{e}")).unwrap_or_default();
        all.get(kind).and_then(|k| k.get(of)).and_then(Value::as_object).cloned().unwrap_or_default()
    }

    /// Null: no longer set
    fn set(&self, kind: &str, of: &str, key: &str, value: Value) -> Result<(), String> {
        let mut all = self.load()?;
        let mut inside = &mut all;
        for name in [kind, of] {
            let next = inside.entry(name).or_insert_with(|| Map::new().into());
            if !next.is_object() {
                *next = Map::new().into();
            }
            inside = next.as_object_mut().expect("just made one");
        }
        if value.is_null() {
            inside.remove(key);
        } else {
            inside.insert(key.into(), value);
        }
        let text = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        write_atomic(&self.path, &text).map_err(|e| format!("{}: {e}", self.path.display()))?;
        changed();
        Ok(())
    }

    pub fn options(&self, core: &str) -> HashMap<String, String> {
        let mut all: HashMap<_, _> = self.section(OPTIONS, core).into_iter().filter_map(|(k, v)| Some((k, v.as_str()?.to_string()))).collect();
        if let Some(game) = &self.game {
            all.extend(self.own_options(game, core));
        }
        all
    }

    /// None: back to the core's own
    pub fn set_option(&self, core: &str, key: &str, value: Option<&str>) -> Result<(), String> {
        if let Some(game) = self.game.as_ref().filter(|g| self.own_options(g, core).contains_key(key)) {
            self.set_own_option(game, core, key, value)?;
            if value.is_some() {
                return Ok(());
            }
        }
        self.set(OPTIONS, core, key, value.into())
    }

    /// Those that are only for this game
    pub fn own_options(&self, game: &str, core: &str) -> HashMap<String, String> {
        let start = format!("{core}/");
        self.section(GAME_OPTIONS, game).into_iter().filter_map(|(k, v)| Some((k.strip_prefix(&start)?.to_string(), v.as_str()?.to_string()))).collect()
    }

    /// None: as usual
    pub fn set_own_option(&self, game: &str, core: &str, key: &str, value: Option<&str>) -> Result<(), String> {
        self.set(GAME_OPTIONS, game, &format!("{core}/{key}"), value.into())
    }

    pub fn shader(&self, system: &str) -> Option<String> {
        let usual = || self.system_shader(Some(system)).or_else(|| self.system_shader(None)).flatten();
        self.game.as_ref().and_then(|g| self.own_shader(g)).unwrap_or_else(usual)
    }

    pub fn set_shader(&self, system: &str, shader: Option<&str>) -> Result<(), String> {
        match self.game.as_ref().filter(|g| self.own_shader(g).is_some()) {
            Some(game) => self.set_own_shader(game, Some(shader)),
            None => self.set_system_shader(Some(system), Some(shader)),
        }
    }

    /// What is between this console and its TV, whatever shader is used. The outer None: the default, whichever that is in
    /// this version. So that is never written down by its name.
    pub fn cable(&self, system: &str) -> Option<Option<Cable>> {
        let id = self.section(SHADERS, system).get("cable")?.as_str().map(String::from)?;
        Some(Cable::of(&id))
    }

    pub fn set_cable(&self, system: &str, cable: Option<Option<Cable>>) -> Result<(), String> {
        self.set(SHADERS, system, "cable", cable.map_or(Value::Null, |c| c.map_or("none", Cable::id).into()))
    }

    /// Like `own_shader`. `system`: None for all that have none of their own
    pub fn system_shader(&self, system: Option<&str>) -> Option<Option<String>> {
        let id = self.section(SHADERS, system.unwrap_or(ALL_SYSTEMS)).get("shader")?.as_str().map(String::from)?;
        Some(Some(id).filter(|i| !i.is_empty()))
    }

    pub fn set_system_shader(&self, system: Option<&str>, shader: Option<Option<&str>>) -> Result<(), String> {
        self.set(SHADERS, system.unwrap_or(ALL_SYSTEMS), "shader", shader.map(|s| s.unwrap_or_default()).into())
    }

    /// The outer None: as usual. The inner: no shader
    pub fn own_shader(&self, game: &str) -> Option<Option<String>> {
        let id = self.of_game(game, "shader")?;
        Some(Some(id).filter(|i| !i.is_empty()))
    }

    pub fn set_own_shader(&self, game: &str, shader: Option<Option<&str>>) -> Result<(), String> {
        self.set_of_game(game, "shader", shader.map(|s| s.unwrap_or_default()))
    }

    /// Something set or edited for a game: "core", "shader", "title", "series", ...
    pub fn of_game(&self, game: &str, what: &str) -> Option<String> {
        self.section(GAMES, game).get(what)?.as_str().map(String::from)
    }

    pub fn set_of_game(&self, game: &str, what: &str, value: Option<&str>) -> Result<(), String> {
        self.set(GAMES, game, what, value.into())
    }

    /// Several things set for a game in their order: "hacks", "cheats"
    pub fn list_of_game(&self, game: &str, what: &str) -> Vec<Value> {
        self.section(GAMES, game).get(what).and_then(Value::as_array).cloned().unwrap_or_default()
    }

    pub fn set_list_of_game(&self, game: &str, what: &str, list: Vec<Value>) -> Result<(), String> {
        self.set(GAMES, game, what, if list.is_empty() { Value::Null } else { list.into() })
    }

    /// The core last used with any game of a system
    pub fn last_core(&self, system: &str) -> Option<String> {
        self.section(LAST_CORES, system).get("core")?.as_str().map(String::from)
    }

    /// A game has started with this core, which stays its core from now on.
    pub fn started_with(&self, system: &str, game: &str, core: &str) -> Result<(), String> {
        if self.of_game(game, "core").as_deref() != Some(core) {
            self.set_of_game(game, "core", Some(core))?;
        }
        if self.last_core(system).as_deref() != Some(core) {
            self.set(LAST_CORES, system, "core", core.into())?;
        }
        Ok(())
    }

    /// All of that at once
    pub fn games(&self) -> Map<String, Value> {
        self.load().ok().and_then(|mut all| Some(all.get_mut(GAMES)?.as_object_mut()?.clone())).unwrap_or_default()
    }

    /// The one last used with a game
    pub fn multitap(&self, system: &str, game: &str) -> Option<String> {
        self.section(MULTITAPS, system).get(game)?.as_str().map(String::from)
    }

    pub fn set_multitap(&self, system: &str, game: &str, id: &str) -> Result<(), String> {
        self.set(MULTITAPS, system, game, id.into())
    }

    /// Where the user's games are
    pub fn folders(&self) -> Vec<PathBuf> {
        self.section(LIBRARY, "folders").into_iter().filter(|f| f.1 == true).map(|f| f.0.into()).collect()
    }

    pub fn set_folder(&self, folder: &str, used: bool) -> Result<(), String> {
        self.set(LIBRARY, "folders", folder, if used { true.into() } else { Value::Null })
    }

    /// Download pictures of the games' boxes? Yes, unless the user has turned it off.
    pub fn boxes(&self) -> bool {
        self.section(LIBRARY, "boxes").get("download").is_none_or(|v| *v == true)
    }

    pub fn set_boxes(&self, on: bool) -> Result<(), String> {
        self.set(LIBRARY, "boxes", "download", on.into())
    }

    /// How much room copies of games from servers may take, in GiB
    pub fn cache(&self) -> f64 {
        self.of_cache("gigabytes", 4.0)
    }

    pub fn set_cache(&self, gigabytes: f64) -> Result<(), String> {
        self.set(LIBRARY, "cache", "gigabytes", gigabytes.into())
    }

    fn of_cache(&self, key: &str, usual: f64) -> f64 {
        self.section(LIBRARY, "cache").get(key).and_then(Value::as_f64).filter(|n| *n >= 0.0).unwrap_or(usual)
    }

    /// What small games have of it for themselves, and up to where a game is small: both in MiB
    pub fn small_games(&self) -> (f64, f64) {
        (self.of_cache("reserve_megabytes", 128.0), self.of_cache("small_megabytes", 4.0))
    }

    pub fn set_small_games(&self, reserve: f64, small: f64) -> Result<(), String> {
        self.set(LIBRARY, "cache", "reserve_megabytes", reserve.into())?;
        self.set(LIBRARY, "cache", "small_megabytes", small.into())
    }

    pub fn cache_limits(&self) -> Limits {
        let (reserve, small) = self.small_games();
        Limits { all: (self.cache() * GIB) as u64, reserve: (reserve * MIB) as u64, small: (small * MIB) as u64 }
    }

    /// Games from servers that are to be kept, but could not be downloaded yet
    pub fn wanted(&self) -> Vec<PathBuf> {
        self.section(LIBRARY, "keep").into_iter().filter(|w| w.1 == true).map(|w| w.0.into()).collect()
    }

    pub fn set_wanted(&self, game: &Path, on: bool) -> Result<(), String> {
        if self.wanted().iter().any(|w| w == game) == on {
            return Ok(());
        }
        self.set(LIBRARY, "keep", &game.to_string_lossy(), if on { true.into() } else { Value::Null })
    }

    /// Are the games looked for whenever rfe starts?
    pub fn scans_at_start(&self) -> bool {
        self.section(LIBRARY, "scan").get("at_start").is_none_or(|v| *v == true)
    }

    pub fn set_scans_at_start(&self, on: bool) -> Result<(), String> {
        self.set(LIBRARY, "scan", "at_start", on.into())
    }

    /// Is it seen on the main screen how far that is?
    pub fn shows_scan(&self) -> bool {
        self.section(LIBRARY, "scan").get("progress").is_none_or(|v| *v == true)
    }

    pub fn set_shows_scan(&self, on: bool) -> Result<(), String> {
        self.set(LIBRARY, "scan", "progress", on.into())
    }

    fn of_achievements(&self, key: &str, usual: bool) -> bool {
        self.section(ACHIEVEMENTS, "retroachievements").get(key).and_then(Value::as_bool).unwrap_or(usual)
    }

    fn set_of_achievements(&self, key: &str, on: bool) -> Result<(), String> {
        self.set(ACHIEVEMENTS, "retroachievements", key, on.into())
    }

    /// See `dns`. Until something is changed there is the usual one.
    pub fn dns_rules(&self) -> Vec<Rule> {
        match self.section(NETPLAY, "dns").get("rules").and_then(Value::as_array) {
            Some(rules) => rules.iter().filter_map(Rule::from_json).collect(),
            None => vec![Rule::kaeru()],
        }
    }

    pub fn set_dns_rules(&self, rules: &[Rule]) -> Result<(), String> {
        self.set(NETPLAY, "dns", "rules", rules.iter().map(Rule::to_json).collect())
    }

    pub fn stress_test(&self) -> Test {
        let all = self.section(NETPLAY, "stress test");
        let number = |key: &str, least, most| all.get(key).and_then(Value::as_u64).unwrap_or(least).clamp(least, most);
        Test { on: all.get("enabled").is_some_and(|v| v == true), consoles: number("consoles", 1, MOST_CONSOLES as u64), rollback: number("rollback", 0, MOST_FRAMES), delay: number("delay", 0, MOST_FRAMES) }
    }

    pub fn set_stress_test(&self, test: Test) -> Result<(), String> {
        for (key, value) in [("enabled", test.on.into()), ("consoles", test.consoles.into()), ("rollback", test.rollback.into()), ("delay", test.delay.into())] {
            self.set(NETPLAY, "stress test", key, value)?;
        }
        Ok(())
    }

    /// Are RetroAchievements used at all? That takes an account, too.
    pub fn achievements(&self) -> bool {
        self.of_achievements("enabled", false)
    }

    pub fn set_achievements(&self, on: bool) -> Result<(), String> {
        self.set_of_achievements("enabled", on)
    }

    /// No loading of states then, but unlocks count for more, and so do leaderboards.
    pub fn hardcore(&self) -> bool {
        self.of_achievements("hardcore", false)
    }

    pub fn set_hardcore(&self, on: bool) -> Result<(), String> {
        self.set_of_achievements("hardcore", on)
    }

    /// Of challenges, progress and leaderboard attempts, while playing
    pub fn achievement_indicators(&self) -> bool {
        self.of_achievements("indicators", true)
    }

    pub fn set_achievement_indicators(&self, on: bool) -> Result<(), String> {
        self.set_of_achievements("indicators", on)
    }

    /// Are the frames per second seen during play?
    pub fn shows_fps(&self) -> bool {
        self.section(INTERFACE, "play").get("fps").is_some_and(|v| *v == true)
    }

    pub fn set_shows_fps(&self, on: bool) -> Result<(), String> {
        self.set(INTERFACE, "play", "fps", on.into())
    }

    /// Does rfe look for newer versions of itself when it starts?
    pub fn checks_updates(&self) -> bool {
        self.section(INTERFACE, "updates").get("check").is_none_or(|v| *v != false)
    }

    pub fn set_checks_updates(&self, on: bool) -> Result<(), String> {
        self.set(INTERFACE, "updates", "check", on.into())
    }

    /// Are they installed without a question, on the next start?
    #[cfg(target_os = "android")]
    pub fn installs_updates(&self) -> bool {
        self.section(INTERFACE, "updates").get("install").is_some_and(|v| *v == true)
    }

    #[cfg(target_os = "android")]
    pub fn set_installs_updates(&self, on: bool) -> Result<(), String> {
        self.set(INTERFACE, "updates", "install", on.into())
    }

    /// The version that the user does not want to hear of
    #[cfg(target_os = "android")]
    pub fn skipped_update(&self) -> Option<String> {
        self.section(INTERFACE, "updates").get("skip").and_then(Value::as_str).map(String::from)
    }

    #[cfg(target_os = "android")]
    pub fn skip_update(&self, version: &str) -> Result<(), String> {
        self.set(INTERFACE, "updates", "skip", version.into())
    }

    /// Is it to be hidden from the sound when a game is too slow?
    pub fn masks_popping(&self) -> bool {
        self.section(INTERFACE, "play").get("mask popping").is_none_or(|v| *v != false)
    }

    pub fn set_masks_popping(&self, on: bool) -> Result<(), String> {
        self.set(INTERFACE, "play", "mask popping", on.into())
    }

    /// How the two screens of a system such as the DS are placed
    pub fn dual_screen(&self, system: &str) -> Arrangement {
        // It was once one for all of them. That still counts for those that have none of their own.
        let (set, all) = (self.section(DUAL_SCREENS, system), self.section(INTERFACE, "dual screen"));
        let text = |key: &str| set.get(key).or(all.get(key)).and_then(Value::as_str).unwrap_or_default().to_string();
        Arrangement { layout: Layout::from_id(&text("layout")), ratio: Ratio::read(&text("ratio")) }
    }

    pub fn set_dual_screen(&self, system: &str, how: Arrangement) -> Result<(), String> {
        self.set(DUAL_SCREENS, system, "layout", how.layout.id().into())?;
        self.set(DUAL_SCREENS, system, "ratio", how.ratio.to_string().into())
    }

    /// The HTTP gamepad
    pub fn web(&self) -> crate::webpad::Config {
        use crate::webpad::{Config, Display, Hostname, Rate, PORT, SCALES};
        let set = self.section(INTERFACE, "http gamepad");
        let text = |key: &str| set.get(key).and_then(Value::as_str).unwrap_or_default();
        let number = |key: &str| set.get(key).and_then(Value::as_u64);
        Config {
            on: set.get("on").is_some_and(|v| *v == true), port: number("port").and_then(|p| p.try_into().ok()).filter(|p| *p > 0).unwrap_or(PORT), 
            host: if text("interface").is_empty() { Config::host_from(text("host")).unwrap_or_default() } else { Hostname::Interface(text("interface").into()) },
            display: Display::from_id(text("display")), scale: number("scale").map(|s| s as u32).filter(|s| SCALES.contains(s)).unwrap_or(1), rate: Rate::from_id(text("rate")),
        }
    }

    pub fn set_web(&self, new: &crate::webpad::Config) -> Result<(), String> {
        use crate::webpad::Hostname;
        let now = self.web();
        // One of the two, or neither. Which interface it is stays, not the address that it has now.
        let (host, interface) = match &new.host {
            Hostname::Automatic => ("", ""),
            Hostname::Interface(name) => ("", name.as_str()),
            Hostname::Typed(host) => (host.as_str(), ""),
        };
        let all: [(&str, bool, Value); 7] = [
            ("port", new.port != now.port, new.port.into()), ("host", new.host != now.host, host.into()), ("interface", new.host != now.host, interface.into()), ("display", new.display != now.display, new.display.id().into()),
            ("scale", new.scale != now.scale, new.scale.into()), ("rate", new.rate != now.rate, new.rate.id().into()), ("on", new.on != now.on, new.on.into()),
        ];
        all.into_iter().filter(|a| a.1).try_for_each(|(key, _, value)| self.set(INTERFACE, "http gamepad", key, value))
    }

    /// How far a stick has to go to press a button, in percent
    pub fn dead_zone(&self) -> u32 {
        self.section(INTERFACE, "play").get("stick_as_button").and_then(Value::as_u64).map_or(crate::input::DEAD_ZONE_AT_FIRST, |n| n.min(99) as u32)
    }

    pub fn set_dead_zone(&self, percent: u32) -> Result<(), String> {
        self.set(INTERFACE, "play", "stick_as_button", percent.into())
    }

    /// What says yes in the menus on a PlayStation gamepad
    pub fn confirm(&self) -> Confirm {
        Confirm::from_id(self.section(INTERFACE, "play").get("playstation confirm").and_then(Value::as_str).unwrap_or_default())
    }

    pub fn set_confirm(&self, how: Confirm) -> Result<(), String> {
        self.set(INTERFACE, "play", "playstation confirm", how.id().into())?;
        crate::mappings::set_confirm(how);
        Ok(())
    }

    pub fn pause_by(&self) -> PauseBy {
        let set = self.section(INTERFACE, "pause");
        let is = |key: &str| set.get(key).and_then(Value::as_bool).unwrap_or(true);
        PauseBy { hold: set.get("hold").and_then(Value::as_u64).map_or(5, |h| h.min(60) as u32), guide: is("guide"), grips: is("grips"), focus: is("focus"), unplug: Unplug::from_id(set.get("unplug").and_then(Value::as_str).unwrap_or_default()) }
    }

    /// `guide_works`: it does not if Steam has it. Few gamepads have L4 and R4, so they are not enough.
    pub fn set_pause_by(&self, by: PauseBy, guide_works: bool) -> Result<(), String> {
        if by.hold == 0 && !by.focus && !(by.guide && guide_works) {
            return Err(t!("At least one way to open the suspend menu must stay on.").into());
        }
        self.set(INTERFACE, "pause", "hold", by.hold.into())?;
        self.set(INTERFACE, "pause", "guide", by.guide.into())?;
        self.set(INTERFACE, "pause", "grips", by.grips.into())?;
        self.set(INTERFACE, "pause", "unplug", by.unplug.id().into())?;
        self.set(INTERFACE, "pause", "focus", by.focus.into())
    }

    pub fn look(&self) -> Look {
        let mut look = look::DEFAULT;
        let (colours, sounds) = (self.section(INTERFACE, "colours"), self.section(INTERFACE, "sounds"));
        for (part, now) in look::PARTS.iter().zip(&mut look.colours) {
            let name = colours.get(*part).and_then(Value::as_str).unwrap_or_default();
            // What it was called before
            let name = if name.eq_ignore_ascii_case("orange") { "Fire" } else { name };
            *now = look::COLOURS.iter().position(|c| c.0.eq_ignore_ascii_case(name)).unwrap_or(*now);
        }
        // Settings from before the background had its own
        if !colours.contains_key(look::PARTS[look::BACKGROUND]) {
            look.colours[look::BACKGROUND] = look.colours[0];
        }
        for (sound, now) in look::SOUNDS.iter().zip(&mut look.sounds) {
            *now = sounds.get(*sound).and_then(Value::as_u64).map_or(*now, |v| v.min(100) as u32);
        }
        look
    }

    /// `part`: a number in `look::PARTS`, `colour`: one in `look::COLOURS`
    pub fn set_colour(&self, part: usize, colour: usize) -> Result<(), String> {
        let background = look::PARTS[look::BACKGROUND];
        if part == 0 && !self.section(INTERFACE, "colours").contains_key(background) {
            // Or it would change along with the windows.
            let now = self.look().colours[look::BACKGROUND];
            self.set(INTERFACE, "colours", background, look::COLOURS[now].0.to_lowercase().into())?;
        }
        self.set(INTERFACE, "colours", look::PARTS[part], look::COLOURS[colour].0.to_lowercase().into())
    }

    /// `sound`: a number in `look::SOUNDS`
    pub fn set_sound(&self, sound: usize, percent: u32) -> Result<(), String> {
        self.set(INTERFACE, "sounds", look::SOUNDS[sound], percent.into())
    }

    /// The key of an FTPS server's certificate that the user has vouched for
    pub fn certificate(&self, server: &str) -> Option<String> {
        self.section(LIBRARY, "certificates").get(server)?.as_str().map(String::from)
    }

    pub fn set_certificate(&self, server: &str, key: Option<&str>) -> Result<(), String> {
        self.set(LIBRARY, "certificates", server, key.into())
    }

    /// How a manual's pages lie, if not as the file has it. `pdf`: its checksum
    pub fn manual_layout(&self, pdf: &str) -> Option<String> {
        self.section(MANUALS, "layouts").get(pdf)?.as_str().map(String::from)
    }

    pub fn set_manual_layout(&self, pdf: &str, layout: Option<&str>) -> Result<(), String> {
        self.set(MANUALS, "layouts", pdf, layout.into())
    }

    /// What is set of a shader's parameters for a system: None if nothing ever was, not even back to what is usual
    fn system_parameters(&self, system: &str, shader: &str) -> Option<Map<String, Value>> {
        self.load().ok()?.get(SYSTEM_PARAMETERS)?.get(format!("{system}/{shader}"))?.as_object().cloned()
    }

    pub fn parameters(&self, system: &str, shader: &str) -> HashMap<String, f32> {
        let usual = self.system_parameters(system, shader).unwrap_or_else(|| self.section(PARAMETERS, shader));
        let mut all: HashMap<_, _> = usual.into_iter().filter_map(|(k, v)| Some((k, v.as_f64()? as f32))).collect();
        if let Some(game) = self.game_with_shader() {
            let start = format!("{shader}/");
            all.extend(self.section(GAME_PARAMETERS, game).into_iter().filter_map(|(k, v)| Some((k.strip_prefix(&start)?.to_string(), v.as_f64()? as f32))));
        }
        all
    }

    /// The game, if it has a shader of its own: then so are the parameters.
    pub fn game_with_shader(&self) -> Option<&String> {
        self.game.as_ref().filter(|g| self.own_shader(g).is_some())
    }

    pub fn set_parameter(&self, system: &str, shader: &str, key: &str, value: Option<f32>) -> Result<(), String> {
        if let Some(game) = self.game_with_shader() {
            return self.set(GAME_PARAMETERS, game, &format!("{shader}/{key}"), value.into());
        }
        let of = format!("{system}/{shader}");
        if self.system_parameters(system, shader).is_none() {
            // From now on they are the system's own, and start as they were.
            self.section(PARAMETERS, shader).into_iter().try_for_each(|(k, v)| self.set(SYSTEM_PARAMETERS, &of, &k, v))?;
        }
        self.set(SYSTEM_PARAMETERS, &of, key, value.into())
    }

    /// For the systems that have none of their own for this shader
    pub fn set_general_parameters(&self, shader: &str, new: &HashMap<String, f32>) -> Result<(), String> {
        self.section(PARAMETERS, shader).keys().filter(|k| !new.contains_key(*k)).try_for_each(|k| self.set(PARAMETERS, shader, k, Value::Null))?;
        new.iter().try_for_each(|(k, v)| self.set(PARAMETERS, shader, k, (*v).into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeping() {
        let s = Settings::new(std::env::temp_dir().join(format!("rfe-settings-{}", std::process::id())));
        assert_eq!((s.shader("nes"), s.options("x").len()), (None, 0));
        s.set_shader("nes", Some("crt/crt-geom")).unwrap();
        assert_eq!(s.cable("nes"), None);
        s.set_cable("nes", Some(Some(Cable::Rf))).unwrap();
        s.set_cable("snes", Some(None)).unwrap();
        assert_eq!((s.cable("nes"), s.cable("snes")), (Some(Some(Cable::Rf)), Some(None)));
        s.set_cable("snes", None).unwrap();
        assert_eq!(s.cable("snes"), None);
        s.set_parameter("nes", "crt/crt-geom", "d", Some(1.5)).unwrap();
        s.set_multitap("nes", "Spot (USA)", "fourscore").unwrap();
        assert_eq!((s.multitap("nes", "Spot (USA)").as_deref(), s.multitap("nes", "x")), (Some("fourscore"), None));
        s.set_option("mesen", "region", Some("PAL")).unwrap();
        s.set_option("mesen", "speed", Some("1")).unwrap();
        s.set_option("mesen", "speed", None).unwrap();
        assert_eq!((s.shader("nes").as_deref(), s.shader("gb")), (Some("crt/crt-geom"), None));
        assert_eq!((s.parameters("nes", "crt/crt-geom")["d"], s.options("mesen")), (1.5, HashMap::from([("region".into(), "PAL".into())])));
        assert!(s.folders().is_empty() && s.boxes());
        s.set_folder("/a", true).unwrap();
        s.set_folder("/b", true).unwrap();
        s.set_folder("/a", false).unwrap();
        s.set_boxes(false).unwrap();
        assert_eq!((s.cache_limits().all, s.certificate("ftps://nas")), (4 << 30, None));
        s.set_cache(0.5).unwrap();
        s.set_certificate("ftps://nas", Some("sha256//x")).unwrap();
        assert_eq!((s.cache_limits().all, s.certificate("ftps://nas").as_deref()), (512 << 20, Some("sha256//x")));
        assert_eq!((s.small_games(), s.cache_limits()), ((128.0, 4.0), Limits { all: 512 << 20, reserve: 128 << 20, small: 4 << 20 }));
        s.set_small_games(50.0, 8.0).unwrap();
        assert_eq!((s.cache_limits().reserve, s.cache_limits().small), (50 << 20, 8 << 20));
        assert!(s.scans_at_start() && s.set_scans_at_start(false).is_ok() && !s.scans_at_start());
        assert!(s.dead_zone() == 75 && s.set_dead_zone(60).is_ok() && s.dead_zone() == 60);
        assert!(!s.shows_fps() && s.set_shows_fps(true).is_ok() && s.shows_fps());
        assert!(s.masks_popping() && s.set_masks_popping(false).is_ok() && !s.masks_popping());
        assert!(s.confirm() == Confirm::Auto && s.set_confirm(Confirm::Auto).is_ok());
        s.set(INTERFACE, "play", "playstation confirm", "circle".into()).unwrap();
        assert_eq!(s.confirm(), Confirm::Circle);
        let how = Arrangement { layout: Layout::LeftRight, ratio: Ratio(7, 5) };
        assert!(s.dual_screen("nds") == Arrangement::default() && s.set_dual_screen("nds", how).is_ok() && s.dual_screen("nds") == how);
        let by = s.pause_by();
        assert!(by.grips && s.set_pause_by(PauseBy { grips: false, ..by }, true).is_ok() && !s.pause_by().grips);
        assert_eq!(s.dns_rules(), [Rule::kaeru()]);
        assert!(s.set_dns_rules(&[]).is_ok() && s.dns_rules().is_empty());
        let test = Test { on: false, consoles: 1, rollback: 0, delay: 0 };
        assert_eq!(s.stress_test(), test);
        s.set_stress_test(Test { on: true, consoles: 99, rollback: 32, ..test }).unwrap();
        assert_eq!(s.stress_test(), Test { on: true, consoles: MOST_CONSOLES as u64, rollback: 32, delay: 0 });
        assert_eq!(s.look(), look::DEFAULT);
        s.set_colour(2, 8).unwrap();
        s.set_sound(1, 0).unwrap();
        // A background without a colour of its own has that of the windows, but does not follow it.
        s.set(INTERFACE, "colours", "base", "red".into()).unwrap();
        assert_eq!(s.look().colours[..2], [8, 8]);
        s.set_colour(0, 1).unwrap();
        assert_eq!(s.look().colours[..2], [1, 8]);
        s.set(INTERFACE, "colours", "player1", "orange".into()).unwrap();
        assert_eq!(look::COLOURS[s.look().colours[2]].0, "Fire");
        s.set_colour(2, 8).unwrap();
        s.set_colour(look::BACKGROUND, 0).unwrap();
        s.set_colour(0, 0).unwrap();
        assert_eq!((s.look().colours[..3].to_vec(), s.look().sounds[..3].to_vec()), (vec![0, 0, 8], vec![100, 0, 100]));
        assert_eq!((s.folders(), s.boxes()), (vec![PathBuf::from("/b")], false));
        // For one game: what is not set for it is as usual, and changes go where the value is from.
        let game = game_key("nes", Path::new("/b/Spot (USA).nes"));
        s.set_option("mesen", "speed", Some("1")).unwrap();
        s.set_own_option(&game, "mesen", "region", Some("NTSC")).unwrap();
        // Parameters are the game's own if its shader is, and one for all systems is for those without one.
        let own = Settings { game: Some(game.clone()), ..s.clone() };
        own.set_parameter("nes", "x", "p", Some(1.0)).unwrap();
        s.set_own_shader(&game, Some(Some("x"))).unwrap();
        own.set_parameter("nes", "x", "p", Some(2.0)).unwrap();
        assert_eq!((s.parameters("nes", "x")["p"], own.parameters("nes", "x")["p"]), (1.0, 2.0));
        s.set_system_shader(None, Some(Some("all"))).unwrap();
        assert_eq!((s.shader("gb").as_deref(), s.shader("nes").as_deref()), (Some("all"), Some("crt/crt-geom")));
        s.set_shader("gb", None).unwrap();
        assert_eq!(s.shader("gb"), None);
        s.set_system_shader(Some("gb"), None).unwrap();
        s.set_system_shader(None, None).unwrap();
        s.set_own_shader(&game, Some(None)).unwrap();
        let own = Settings { game: Some(game.clone()), ..s.clone() };
        assert_eq!((own.shader("nes"), own.options("mesen")["region"].as_str(), own.options("mesen")["speed"].as_str()), (None, "NTSC", "1"));
        own.set_option("mesen", "region", Some("Dendy")).unwrap();
        own.set_option("mesen", "speed", Some("2")).unwrap();
        own.set_shader("nes", Some("x")).unwrap();
        assert_eq!((s.options("mesen")["region"].as_str(), s.options("mesen")["speed"].as_str(), s.shader("nes").as_deref()), ("PAL", "2", Some("crt/crt-geom")));
        assert_eq!((own.shader("nes").as_deref(), own.options("mesen")["region"].as_str(), s.games().len()), (Some("x"), "Dendy", 1));
        std::fs::write(&s.path, "broken").unwrap();
        // Better an error than losing what may be mended
        assert!(s.set_shader("nes", None).is_err() && s.shader("nes").is_none());
        std::fs::remove_file(&s.path).unwrap();
    }

    #[test]
    fn each_system_has_its_own() {
        let path = std::env::temp_dir().join(format!("rfe-settings-systems-{}", std::process::id()));
        // As older versions wrote it: the same for all
        std::fs::write(&path, r#"{"interface": {"dual screen": {"layout": "left/right", "ratio": "7:5"}}, "shader parameters": {"x": {"p": 1.0, "q": 2.0}}}"#).unwrap();
        let s = Settings::new(path.clone());
        let (old, new) = (Arrangement { layout: Layout::LeftRight, ratio: Ratio(7, 5) }, Arrangement { layout: Layout::TopOnly, ratio: Ratio(1, 1) });
        assert_eq!((s.dual_screen("nds"), s.dual_screen("3ds")), (old, old));
        s.set_dual_screen("nds", new).unwrap();
        assert_eq!((s.dual_screen("nds"), s.dual_screen("3ds")), (new, old));
        // Back to what is usual, not to what it was for all
        s.set_dual_screen("nds", Arrangement::default()).unwrap();
        assert_eq!((s.dual_screen("nds"), s.dual_screen("3ds")), (Arrangement::default(), old));

        let is = |system: &str, all: &[(&str, f32)]| assert_eq!(s.parameters(system, "x"), all.iter().map(|(k, v)| (k.to_string(), *v)).collect(), "{system}");
        s.set_parameter("nes", "x", "p", Some(3.0)).unwrap();
        is("nes", &[("p", 3.0), ("q", 2.0)]);
        is("gb", &[("p", 1.0), ("q", 2.0)]);
        s.set_parameter("nes", "x", "p", None).unwrap();
        s.set_parameter("nes", "x", "q", None).unwrap();
        is("nes", &[]);
        is("gb", &[("p", 1.0), ("q", 2.0)]);
        s.set_general_parameters("x", &HashMap::from([("p".into(), 5.0)])).unwrap();
        is("nes", &[]);
        is("gb", &[("p", 5.0)]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn http_gamepad() {
        use crate::webpad::{Config, Display, Hostname, Rate};
        let path = std::env::temp_dir().join(format!("rfe-settings-web-{}", std::process::id()));
        let s = Settings::new(path.clone());
        assert_eq!(s.web(), Config::default());
        let new = Config { on: true, port: 80, host: Hostname::Typed("pc.lan:81".into()), display: Display::Both, scale: 3, rate: Rate::Every(500) };
        s.set_web(&new).unwrap();
        assert_eq!(s.web(), new);
        let new = Config { host: Hostname::Interface("wlan0".into()), ..new };
        s.set_web(&new).unwrap();
        assert_eq!(s.web(), new);
        s.set_web(&Config::default()).unwrap();
        assert_eq!(s.web(), Config::default());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn unplugging() {
        use Unplug::*;
        // One of two players' gamepads, the only one, and none (such as a spare)
        let of = |u: Unplug| [(1, 1), (0, 1), (1, 0)].map(|(left, gone)| u.pauses(left, gone));
        assert_eq!((of(Off), of(Single), of(Always)), ([false; 3], [false, true, false], [true, true, false]));
        assert_eq!([Off, Single, Always].map(|u| (Unplug::from_id(u.id()), u.next(true), u.next(false))), [(Off, Single, Always), (Single, Always, Off), (Always, Off, Single)]);
        assert_eq!(Unplug::from_id(""), Single);
    }
}
