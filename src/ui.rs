//! What the emulation needs from a user interface; `qt` has it.
use crate::achievements::Session;
use crate::core::{HwRender, Input};
use crate::cores::{CoreInfo, Dirs};
use crate::lobby::Plugged;
use crate::netplay::play::Tuning;
use crate::setup::Setup;
use crate::video::Video;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Since the last look.
#[derive(Default)]
pub struct Events {
    pub quit: bool,
    /// The display may have changed, or be visible again.
    pub retime: bool,
    pub reset: bool,
    pub open: Option<PathBuf>,
    /// The gamepad setup is wanted again.
    pub gamepads: bool,
    /// A page of the pause menu is wanted.
    pub menu: Option<Place>,
    /// These two are the current state.
    pub paused: bool,
    pub input: Input,
    /// What the players should know: what happened, and to whom
    pub news: Vec<(String, String)>,
}

/// A page about shaders, in the pause menu
#[derive(Clone, Debug, PartialEq)]
pub enum Shading {
    Main,
    Presets(Preset),
    Parameters,
    Passes,
    /// By its number
    Pass(usize),
    /// Which file a pass is to be. None: a new pass
    Files(Option<usize>),
    /// For which games it is
    Apply,
    /// What is between the console and its TV
    Cable,
}

/// What a preset is chosen for
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preset {
    Use,
    Append,
    Prepend,
}

/// Where a shader is used
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scope {
    Game,
    System,
    All,
}

/// A page of the pause menu
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Main,
    Save,
    Load,
    /// Whether to save in this slot after all, whose state is old
    Overwrite(usize),
    /// Whether to load this slot's state after all, though more was played since
    LoadAnyway(usize),
    /// Of a category, by its key. None: those outside of any, and the categories
    Options(Option<String>),
    Shaders(Shading),
    Settings,
    /// Rollback and delay
    Lockstep,
    /// How the two screens of a console are placed
    DualScreen,
    /// Whether it is on, and what it streams
    HttpGamepad,
    Achievements,
    Manual,
    /// Whether to do these after all
    Reset,
    Exit,
    /// The others all left a game that was played over netplay.
    Alone,
}

/// What to do after the pause menu
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum After {
    Resume,
    Reset,
    Gamepads,
}

/// What the pause menu needs from the game. The core's OpenGL context must be current for all that
/// changes something.
pub trait Game {
    fn system(&self) -> &str;
    fn rom(&self) -> &Path;
    fn dirs(&self) -> &Dirs;
    /// The core's id
    fn core(&self) -> &str;
    /// When each slot was saved, if it was
    fn states(&self) -> Vec<Option<SystemTime>>;
    /// `picture`: what is seen, as a PNG
    fn save_state(&mut self, slot: usize, picture: Option<Vec<u8>>) -> Result<(), String>;
    fn load_state(&mut self, slot: usize) -> Result<(), String>;
    /// Would loading a state lose more than a little of what was played?
    fn has_progress(&self) -> bool;
    /// In a stress test: which one is shown, and how many there are
    fn consoles(&self) -> Option<(usize, usize)>;
    /// Shows the next one, or the one before.
    fn turn_console(&mut self, up: bool);
    /// Are the frames per second seen? A stress test begins with them, whatever the settings say.
    fn shows_fps(&self) -> bool;
    /// During a stress test only until it ends, otherwise in the settings
    fn show_fps(&mut self, on: bool) -> Result<(), String>;
    /// Rollback and delay, in netplay that keeps all devices in step, or in a stress test
    fn tuning(&self) -> Option<Tuning>;
    /// What is not as in the settings now, and not to be saved
    fn overrides(&self) -> &crate::overrides::Overrides;
    /// For everybody, until the game ends. `delay`: None for "Auto"
    fn tune(&mut self, rollback: u64, delay: Option<u64>);
    /// Lets the core say which options are visible.
    fn refresh_options(&mut self);
    /// None: RetroAchievements are off, or there is no account.
    fn achievements(&mut self) -> Option<&mut Session>;
}

pub struct Question {
    pub title: String,
    pub text: String,
    /// Shown in another colour, e.g. why a core failed.
    pub problem: String,
    /// Cores that did not work. They stay, at the end: the cause may be mended by now.
    pub failed: Vec<&'static str>,
    /// What is to be played
    pub system: String,
    pub rom: PathBuf,
}

pub enum Choice<T> {
    Picked(T),
    Open(PathBuf),
    Quit,
}

pub trait Ui {
    /// For sound; the Qt interface has no SDL window.
    fn sdl(&self) -> &crate::sdl::Sdl;
    /// Lets the user choose a core, and downloads it if it is not there yet.
    fn choose_core(&mut self, dirs: &Dirs, question: Question) -> Choice<&'static CoreInfo>;
    /// Puts what the core needs into the BIOS folder, as far as the library has it. That may have to be
    /// downloaded, which the user can cancel.
    fn bring_bios(&mut self, dirs: &Dirs, core: &CoreInfo, system: &str, rom: &Path) -> Result<(), String>;
    /// Downloads the files that the core needs besides itself. False: the user does not want to wait.
    fn bring_support(&mut self, dirs: &Dirs, core: &CoreInfo) -> Result<bool, String>;
    /// Lets the user choose one of `lines` for getting on without a BIOS file. The first is also
    /// taken as soon as `there` says that the file has come.
    fn ask_for_bios(&mut self, title: &str, text: &str, lines: &[&str], there: &dyn Fn() -> bool) -> Choice<usize>;
    /// Shows that this game is still loading; called again and again. True: the user does not want to wait.
    fn loading(&mut self, name: &str) -> bool;
    /// The same while it is unpacked. `part`: how far that is, 0 to 1
    fn unpacking(&mut self, name: &str, part: f64) -> bool;
    /// Lets players take their gamepads. Returns what is plugged in where.
    fn set_up_pads(&mut self, setup: &Setup) -> Choice<Plugged>;
    /// Shows the pause menu until the user is done with it.
    fn pause(&mut self, game: &mut dyn Game, place: Place) -> Choice<After>;
    /// Prepares for a game with a picture of this shape.
    fn open_screen(&mut self, title: &str, system: &str, aspect: f32, hw: Option<&HwRender>) -> Result<(), String>;
    fn close_screen(&mut self);
    /// Only between `open_screen` and `close_screen`.
    fn screen(&mut self) -> &mut Video;
    fn poll(&mut self) -> Events;
    /// Called instead of showing a frame while paused.
    fn show_paused(&mut self) -> Result<(), String>;
}

/// Was this started from Steam's Big Picture mode (or a Steam Deck in gaming mode)? Steam sets
/// these for the games it launches; SDL documents the last. "SteamDeck" says nothing, as it is
/// also set in desktop mode.
pub fn steam_big_picture(var: impl Fn(&str) -> Option<String>) -> bool {
    ["SteamTenfoot", "SteamGamepadUI", "SDL_ENABLE_STEAM_SCREEN_KEYBOARD"].iter()
        .any(|name| var(name).is_some_and(|v| !matches!(v.trim(), "" | "0")))
}

/// Was this started from Steam at all? Its overlay takes the Guide button then.
pub fn from_steam(var: impl Fn(&str) -> Option<String>) -> bool {
    let set = |name: &&str| var(name).is_some_and(|v| !matches!(v.trim(), "" | "0"));
    ["SteamAppId", "SteamGameId", "SteamOverlayGameId", "SteamEnv"].iter().any(set) || steam_big_picture(&var)
}

#[cfg(test)]
mod tests {
    use super::{from_steam, steam_big_picture};

    #[test]
    fn steam_detection() {
        let env = |set: &'static [(&str, &str)]| move |name: &str| set.iter().find(|s| s.0 == name).map(|s| s.1.to_string());
        assert!(from_steam(env(&[("SteamGameId", "123")])) && from_steam(env(&[("SteamTenfoot", "1")])));
        assert!(!from_steam(env(&[("SteamDeck", "1"), ("SteamAppId", "0")])));
    }

    #[test]
    fn big_picture_detection() {
        let env = |set: &'static [(&str, &str)]| move |name: &str| set.iter().find(|s| s.0 == name).map(|s| s.1.to_string());
        assert!(!steam_big_picture(env(&[])));
        assert!(!steam_big_picture(env(&[("SteamDeck", "1"), ("SteamAppId", "480")])));
        assert!(!steam_big_picture(env(&[("SteamTenfoot", "0"), ("SteamGamepadUI", "")])));
        assert!(steam_big_picture(env(&[("SteamTenfoot", "1")])));
        assert!(steam_big_picture(env(&[("SteamGamepadUI", "1")])));
    }
}
