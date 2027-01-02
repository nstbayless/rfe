//! The interface, made with Qt (`qt.cpp`): a desktop window with menus, or in big picture mode a
//! full screen one, worked with a gamepad, whose menus are drawn by `menu`.
use crate::core::{HwRender, Input};
use crate::cores::{CoreInfo, Dirs};
use crate::glyphs::{self, Glyph};
use crate::input::{Host, Kind, Model, Pads, Source, KEYBOARD};
use crate::netplay::seats;
use crate::lobby::{Lobby, Outcome, Plugged, Press, Seat, Step};
use crate::menu::{Action, Answer, EditPart, Item, Menu, PadsPage, Page, PlayerPart, Prompts};
use crate::sdl::{Axis, Button, Event, Sdl};
use crate::secrets::{Secrets, RETROACHIEVEMENTS, ROMHACK_PLAZA, SCREENSCRAPER};
use crate::settings::Settings;
use crate::mappings::{self, mappings, shortcomings};
use crate::setup::{lines, Layouts, Setup};
use crate::stage::{How, Pressed, DIAL, Cell, Far, Stage};
use crate::ui::{self, After, Choice, Events, Game, Place, Question, Ui};
use crate::video::{Api, Context, GlRequest, Picture, ProcAddress, Surface, Video};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{c_char, c_int, c_void, CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[path = "qt/pause.rs"]
mod pause;
#[path = "qt/guest.rs"]
mod guest_pages;
mod shading;
#[path = "qt/dns.rs"]
mod dns_pages;
#[cfg(target_os = "android")]
#[path = "qt/releases.rs"]
mod releases;
#[path = "qt/home.rs"]
mod home_screen;
#[path = "qt/netplay.rs"]
mod netplay_pages;
#[path = "qt/game_page.rs"]
mod game_page;
#[path = "qt/inspect.rs"]
mod inspect;
#[path = "qt/servers.rs"]
mod servers;
#[path = "qt/achievements.rs"]
mod achievements;
#[path = "qt/hacks.rs"]
mod hack_pages;
#[path = "qt/manual.rs"]
mod manual;
#[path = "qt/saves.rs"]
mod save_pages;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ZqEvents {
    pub(crate) keys: u32,
    pub(crate) mouse_x: i32,
    pub(crate) mouse_y: i32,
    pub(crate) moved_x: i32,
    pub(crate) moved_y: i32,
    pub(crate) mouse_inside: bool,
    pub(crate) mouse_left: bool,
    pub(crate) mouse_right: bool,
    pub(crate) quit: bool,
    pub(crate) retime: bool,
    pub(crate) reset: bool,
    pub(crate) paused: bool,
    pub(crate) gamepads: bool,
    pub(crate) captured: i32,
    pub(crate) page: i32,
    pub(crate) open: *const c_char,
    pub(crate) add_folder: *const c_char,
    pub(crate) remove_folder: *const c_char,
    /// One on a server is to be added.
    pub(crate) add_server: bool,
    pub(crate) netplay: bool,
    /// In GiB; below 0: not changed
    pub(crate) cache: f64,
    /// Where games from servers are to be kept
    /// What to do with which game: see `game_page::What`. 0: nothing
    pub(crate) game_action: c_int,
    pub(crate) game: *const c_char,
    /// In MiB; these count if `cache` does.
    pub(crate) reserve: f64,
    pub(crate) small: f64,
    /// Below 0: not changed
    pub(crate) scan_at_start: i32,
    pub(crate) rescan: bool,
    /// Instead of the desktop window
    pub(crate) big_picture: bool,
}

extern "C" {
    fn rfq_init(bios_folder: *const c_char, game_folder: *const c_char, big_picture: bool);
    fn rfq_menu_size(width: *mut u32, height: *mut u32);
    fn rfq_menu_show(rgba: *const u8, width: u32, height: u32);
    fn rfq_menu_over();
    fn rfq_menu_held() -> c_int;
    fn rfq_menu_arrows() -> c_int;
    fn rfq_menu_alt() -> bool;
    fn rfq_menu_types(types: bool) -> bool;
    fn rfq_menu_input(what: *mut c_int, x: *mut c_int, y: *mut c_int) -> bool;
    fn rfq_menu_close(title: *const c_char);
    fn rfq_select(line: c_int);
    fn rfq_selected() -> c_int;
    fn rfq_turns(on: bool);
    fn rfq_screens(name: *const c_char);
    fn rfq_checks(on: *const c_char, movable: bool, add: *const c_char);
    fn rfq_places(folders: *const c_char);
    fn rfq_check(line: c_int, on: bool);
    fn rfq_about(line: c_int, tip: *const c_char, grey: bool);
    fn rfq_integrations(on: bool);
    fn rfq_open_settings();
    fn rfq_edits(on: bool);
    fn rfq_waiting(text: *const c_char);
    fn rfq_capture_key(on: bool);
    fn rfq_watch_keys(on: bool);
    fn rfq_set_keys(codes: *const i32, targets: *const i32, n: c_int);
    fn rfq_key_name(code: i32) -> *const c_char;
    fn rfq_glyph_font(ttf: *const u8, size: c_int);
    fn rfq_pads_show(title: *const c_char, system: *const c_char, in_game: bool);
    fn rfq_pads_rows(n: c_int);
    #[allow(clippy::too_many_arguments)]
    fn rfq_pads_row(
        row: c_int, name: *const c_char, detail: *const c_char, png: *const u8, size: c_int, ports: *const c_char, port: c_int,
        types: *const c_char, chosen: c_int, mappings: *const c_char, mapping: c_int, warning: *const c_char,
    );
    fn rfq_pads_taps(lines: *const c_char, chosen: c_int);
    fn rfq_pads_web(png: *const u8, size: c_int, url: *const c_char);
    fn rfq_pads_light(row: c_int);
    fn rfq_pads_others(lines: *const c_char, waiting: *const c_char, done: bool);
    fn rfq_pads_input(what: *mut c_int, row: *mut c_int, value: *mut c_int) -> bool;
    fn rfq_item_picture(line: c_int, file: *const c_char);
    fn rfq_set_pause_on_blur(on: bool);
    fn rfq_warn(text: *const c_char);
    fn rfq_library_show(problem: *const c_char);
    fn rfq_library_begin();
    fn rfq_library_add(
        depth: c_int, name: *const c_char, id: *const c_char, path: *const c_char, system: *const c_char, release: *const c_char, publisher: *const c_char,
        place: c_int, can: c_int,
    );
    fn rfq_library_end();
    fn rfq_library_say(status: *const c_char, nothing: *const c_char);
    fn rfq_set_folders(folders: *const c_char);
    /// In GiB, and the other two in MiB
    fn rfq_set_cache(gigabytes: f64, reserve: f64, small: f64, scan_at_start: bool);
    /// How large each game in the cache is, in MiB
    fn rfq_set_cached(sizes: *const f64, count: c_int);
    /// RGBA, `side` wide and high
    fn rfq_set_place_icon(place: c_int, side: c_int, pixels: *const u8);
    fn rfq_ask_text(title: *const c_char, note: *const c_char, typed: *const c_char) -> *const c_char;
    #[allow(clippy::too_many_arguments)]
    fn rfq_ask(
        title: *const c_char, system: *const c_char, text: *const c_char, problem: *const c_char, n: c_int,
        names: *const *const c_char, notes: *const *const c_char, glyphs: *const *const c_char, button: *const c_char,
    );
    fn rfq_open_file(path: *const c_char);
    fn rfq_text(title: *const c_char, text: *const c_char);
    fn rfq_open_bios_folder();
    fn rfq_mono(on: bool);
    fn rfq_describe(n: c_int, abouts: *const *const c_char, facts: *const *const c_char, boxes: *const *const c_char);
    fn rfq_rename(line: *const c_char);
    fn rfq_answer() -> c_int;
    fn rfq_offer(what: *const c_char);
    fn rfq_progress(text: *const c_char, part: f64);
    fn rfq_view_open(title: *const c_char, aspect: f32, api: c_int, major: c_int, minor: c_int, debug: bool, for_core: bool) -> bool;
    fn rfq_view_close();
    fn rfq_hold_back();
    fn rfq_reveal();
    fn rfq_hide();
    fn rfq_make_current(core: bool) -> bool;
    fn rfq_swap();
    fn rfq_size(width: *mut u32, height: *mut u32);
    fn rfq_display_hz() -> f64;
    fn rfq_proc_address(name: *const c_char) -> *const c_void;
    fn rfq_swap_interval(interval: c_int);
    fn rfq_poll(out: *mut ZqEvents);
}

// The second display of a PC. Android has its own (src/android.rs).
#[cfg(not(target_os = "android"))]
extern "C" {
    fn rfq_second_size(width: *mut u32, height: *mut u32) -> bool;
    fn rfq_second_larger() -> bool;
    /// 1: only that one feels fingers, 0: only the other, -1: unknown or both
    fn rfq_second_touched() -> c_int;
    fn rfq_second_begin() -> bool;
    fn rfq_second_end();
    fn rfq_second_leave();
    fn rfq_second_mouse(x: *mut c_int, y: *mut c_int, down: *mut bool) -> bool;
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}

/// Two buttons as `rfq_ask` takes them, for the picture of a line
fn c_glyphs((first, others): &(Option<Glyph>, Vec<Glyph>)) -> CString {
    let text = |g: &Glyph| match g {
        Glyph::Icon(c) => c.to_string(),
        Glyph::Framed(text) => format!("\u{1}{text}"),
        Glyph::Word(text) => format!("\u{2}{text}"),
        Glyph::Small(c) => format!("\u{3}{c}"),
        Glyph::Yellow(c) => format!("\u{4}{c}"),
    };
    c(&first.iter().chain(others).map(text).collect::<Vec<_>>().join("\n"))
}

fn key_name(code: i32) -> String {
    unsafe { CStr::from_ptr(rfq_key_name(code)) }.to_string_lossy().into_owned()
}

fn c_path(p: &Path) -> CString {
    CString::new(p.as_os_str().as_bytes()).unwrap_or_default()
}

struct QtSurface;

impl Surface for QtSurface {
    fn make_current(&self, context: Context) -> Result<(), String> {
        unsafe { rfq_make_current(context == Context::Core) }.then_some(()).ok_or_else(|| t!("cannot use the OpenGL context").into())
    }

    fn swap(&self) {
        unsafe { rfq_swap() }
    }

    fn set_swap_interval(&self, interval: u32) {
        unsafe { rfq_swap_interval(interval as c_int) }
    }

    fn size(&self) -> (u32, u32) {
        let (mut w, mut h) = (1, 1);
        unsafe { rfq_size(&mut w, &mut h) };
        (w, h)
    }

    fn display_hz(&self) -> f64 {
        unsafe { rfq_display_hz() }
    }

    fn proc_address(&self) -> ProcAddress {
        rfq_proc_address
    }

    #[cfg(target_os = "android")]
    fn second(&self) -> Option<(u32, u32)> {
        crate::android::second_size()
    }

    #[cfg(not(target_os = "android"))]
    fn second(&self) -> Option<(u32, u32)> {
        let (mut w, mut h) = (0, 0);
        unsafe { rfq_second_size(&mut w, &mut h) }.then_some((w, h))
    }

    #[cfg(not(target_os = "android"))]
    fn is_second_larger(&self) -> bool {
        unsafe { rfq_second_larger() }
    }

    #[cfg(not(target_os = "android"))]
    fn is_second_touched(&self) -> Option<bool> {
        match unsafe { rfq_second_touched() } {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    #[cfg(not(target_os = "android"))]
    fn begin_second(&self) -> bool {
        unsafe { rfq_second_begin() }
    }

    #[cfg(not(target_os = "android"))]
    fn end_second(&self) {
        unsafe { rfq_second_end() }
    }

    #[cfg(not(target_os = "android"))]
    fn leave_second(&self) {
        unsafe { rfq_second_leave() }
    }

    #[cfg(target_os = "android")]
    fn begin_second(&self) -> bool {
        crate::android::begin_second()
    }

    #[cfg(target_os = "android")]
    fn end_second(&self) {
        crate::android::end_second()
    }
}

/// Who gets what is pressed, other than the game.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// The menu, if one is open
    Menu,
    /// The gamepad setup, which has to know whose gamepad it was
    Pads,
    /// Big picture mode's main screen
    Home,
    /// A manual, as `book`
    Book,
    /// Another rfe's game, or the camera, as `view`
    View,
}

pub use guest_pages::OPTION as GAMEPAD_OF;

pub struct Qt {
    /// The gamepad or keyboard that was used last
    primary: Option<u32>,
    held: Option<Held>,
    /// A player goes through a list in the gamepad setup.
    listing: bool,
    /// Which targets the keyboard presses, as bits
    keys: u32,
    video: Option<Video>,
    /// The picture's width by its height, as the core said when the game began
    shape: f32,
    /// Only in big picture mode.
    menu: Option<Menu>,
    view: Option<crate::webpad::View>,
    /// While there is a page to be read instead of it
    shows_words: bool,
    /// The main screen, while a game is chosen there
    home: Option<crate::home::Home>,
    folders_changed: bool,
    /// A page may be left for a game that was dropped on the window, which is then `opened`.
    may_open: bool,
    opened: Option<PathBuf>,
    /// The next page of lines is one of text or bytes, as they are.
    mono: bool,
    /// So many of the first lines of `pick_at` are in a window of their own.
    apart: usize,
    /// Its lines are only there to be read.
    reading: bool,
    /// What the page about the disk shows
    usage: crate::disk::Usage,
    /// The desktop window was asked for a folder on a server.
    wants_server: bool,
    wants_rescan: bool,
    wants_netplay: bool,
    /// `choose_in_window` ended for the main screen of big picture mode, or `choose_at_home` for the window
    pub wants_other_mode: bool,
    /// Big picture mode was entered from the window, so there is a way back.
    pub from_window: bool,
    /// While this device hosts or has joined
    pub netplay: Option<crate::netplay::lobby::Lobby>,
    /// The game that begins now for everyone
    launch: Option<crate::netplay::lobby::Launch>,
    /// A page is over the lobby's, and has to close when a game begins.
    over_lobby: bool,
    /// What happened there last, for the desktop window
    said: Option<(String, Instant)>,
    /// For whoever plays, see `Events::news`
    news: Vec<(String, String)>,
    /// Games that are being downloaded in the background
    fetching: Vec<crate::fetches::Fetch>,
    /// The games with several files, and which of these the user has picked
    copies: crate::library::Copies,
    /// Hacks on servers, by the games that they were looked up for
    far_hacks: HashMap<PathBuf, Vec<crate::hacks::There>>,
    picked: HashSet<PathBuf>,
    /// Its page in big picture mode shows these.
    picking: bool,
    /// Alt on a gamepad while it is held, if there is a text to scroll with it, and whether it did
    alt: Option<(u32, Source, bool)>,
    /// Games to be kept whose download was tried again since the last scan
    retried: HashSet<PathBuf>,
    /// How the game that was chosen is to be played, see main.rs
    pub how: String,
    /// Whether the game that is about to be downloaded can be streamed instead. Err: why not
    offer: Option<Result<&'static str, String>>,
    /// `loading` is shown.
    loading: bool,
    /// Since when the window before this one is still shown instead of it, see `cover`
    covered: Option<Instant>,
    /// When this one was shown
    revealed: Option<Instant>,
    /// What is shown is only that something takes a while.
    waiting: bool,
    /// The games folders at the last search that got to its end
    searched: Vec<PathBuf>,
    /// The search that was under way when the settings were opened, and its folders
    scan: Option<(crate::library::Glance, Vec<PathBuf>)>,
    /// The game was chosen on the main screen, which is where to go back to.
    pub from_home: bool,
    /// What was chosen from a game's menu there
    wants_done: Option<(game_page::What, PathBuf)>,
    /// The window was closed, or rfe told to stop.
    pub closing: bool,
    /// The menu's answers, until they are looked at.
    answers: VecDeque<Answer>,
    /// The name of the game, for the pause menu.
    title: String,
    settings: Settings,
    /// What opens the pause menu, and the number of changes to the settings when this was looked up
    pause_by: (crate::settings::PauseBy, Option<u32>),
    /// Where they are kept
    pictures: PathBuf,
    /// What came while a page was open that cannot see to it
    passed_on: Option<Events>,
    /// The game that is paused has a session with RetroAchievements.
    achieving: bool,
    /// In a stress test: how many consoles there are
    several: Option<usize>,
    book: Option<crate::booklet::Booklet>,
    shaders: crate::shader::Library,
    /// The pause menu is open.
    pausing: bool,
    /// The page that is open is drawn over the game itself: when the game is to be drawn next.
    beside: Option<Instant>,
    /// The Guide button was pressed, and is ours.
    guide: bool,
    /// Who wanted the pause menu last, if it was somebody
    opener: Option<u32>,
    from_steam: bool,
    secrets: Secrets,
    mode: Mode,
    /// A menu is over the game that is not the pause menu.
    over_game: bool,
    /// Where one was in the manual that was read last
    places: Option<(String, crate::booklet::Places)>,
    /// For the gamepad setup: what was pressed on gamepads, on the keyboard in big picture mode,
    /// and the key asked for with rfq_capture_key.
    pressed: Vec<(u32, Source)>,
    actions: Vec<Action>,
    captured: i32,
    /// Buttons used in a menu are kept from the game until they are let go.
    swallow: bool,
    pads: Pads,
    /// Kept while a game runs, to change it
    lobby: Option<Lobby>,
    layouts: PathBuf,
    mappings: PathBuf,
    /// Has gamepads of SDL's, so it goes before that.
    web: crate::webpad::Web,
    /// Whose gamepad setup was last: it has two screens.
    is_dual: bool,
    sdl: Sdl,
}

/// For the next process: what the player used last
pub const PRIMARY: &str = "RFE_LAST_INPUT";
pub static LAST_USED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The main screen while a game runs, once its `Qt` is gone: only the window is left, until the game has one. Returns the
/// game's last words, None if it has none. Err: rfe should close.
pub fn sit_out(guest: &mut crate::cover::Guest) -> Result<Option<serde_json::Value>, ()> {
    let (mut hidden, mut closing) = (false, false);
    loop {
        match guest.listen(Duration::from_millis(if hidden { 250 } else { 15 })) {
            crate::cover::Said::Nothing => {}
            crate::cover::Said::Shown => {
                unsafe { rfq_hide() };
                hidden = true;
            }
            crate::cover::Said::Over(words) => {
                // Until it is in view again, nothing can be drawn.
                #[cfg(target_os = "android")]
                crate::android::wait_for_view();
                return if closing { Err(()) } else { Ok(words) };
            }
        }
        let mut e = std::mem::MaybeUninit::<ZqEvents>::uninit();
        let e = unsafe {
            rfq_poll(e.as_mut_ptr());
            e.assume_init()
        };
        if e.quit && !closing {
            closing = true;
            guest.end();
        }
    }
}

/// What `PRIMARY` calls it
fn device(host: &Host) -> String {
    if host.id == KEYBOARD { "keyboard".into() } else { format!("{:04x}:{:04x}", host.model.ids.0, host.model.ids.1) }
}

/// The button to accept (0), to go back (1) and for the settings (2)
fn prompt(model: Model, which: usize) -> Glyph {
    if model.kind == Kind::Keyboard {
        return Glyph::Framed(["Enter", "Esc", "S"][which].into());
    }
    let (accept, back) = model.accept_and_back();
    let alt = mappings::ui(model).alt.first().copied().unwrap_or(Source::Button(Button::North));
    glyphs::host(model, [accept, back, alt][which], "")
}

/// Does it have a button for that, besides the one for all else?
fn has_delete(model: Model) -> bool {
    !mappings::ui(model).delete.is_empty()
}

/// The Erase/Delete/Alt2 button, or Alt where there is none
fn delete(model: Model) -> Glyph {
    let own = mappings::ui(model).delete.first().copied().filter(|_| model.kind != Kind::Keyboard);
    own.map_or_else(|| prompt(model, 2), |source| glyphs::host(model, source, ""))
}

/// What is held for small steps, which is the same as for the settings
fn is_fine(model: Model, down: impl Fn(Source) -> bool) -> bool {
    mappings::ui(model).alt.iter().any(|s| down(*s))
}

/// What is held for capital letters: L, be it a trigger or not. Small gamepads have nothing for it.
fn shift(model: Model) -> Option<Source> {
    let all = [Source::Axis(Axis::TriggerLeft, false), Source::Button(Button::LeftShoulder)].into_iter().filter(|s| model.has(*s));
    // An N64 pad has Z where others have that trigger.
    all.clone().find(|s| s.label(model).contains('L')).or(all.clone().next()).filter(|_| model.kind.is_mapped())
}

/// Those for the pages of the menu
fn prompts(model: Model) -> Prompts {
    if model.kind == Kind::Keyboard {
        return Prompts::default();
    }
    let ui = mappings::ui(model);
    let button = |source| glyphs::host(model, source, "");
    Prompts {
        accept: prompt(model, 0), back: prompt(model, 1), erase: delete(model), alt: prompt(model, 2), fine: prompt(model, 2), done: Some(button(ui.finish.first().copied().unwrap_or(Source::Button(Button::Start)))),
        shift: shift(model).map(button),
        scroll: match ui.scroll[1].first() {
            Some(way) => vec![scroll_stick(model, *way)],
            None => vec![prompt(model, 2), button(ui.ways[1].first().copied().unwrap_or(Source::Button(Button::DPadDown)))],
        },
    }
}

/// As a whole, not only one of its directions
fn scroll_stick(model: Model, way: Source) -> Glyph {
    glyphs::host(model, way, "")
}

/// The window before stays for this long if there is only something to wait for.
const COVERED: Duration = Duration::from_secs(4);
/// Until a new window is really seen
const SEEN: Duration = Duration::from_millis(400);

impl Qt {
    /// Shows this window instead of the one before, as soon as there is something to see in it.
    fn uncover(&mut self) {
        if self.covered.is_some_and(|s| !self.waiting || self.video.is_some() || s.elapsed() > COVERED) {
            unsafe { rfq_reveal() };
            (self.covered, self.revealed) = (None, Some(Instant::now()));
        }
        if self.revealed.is_some_and(|r| r.elapsed() > SEEN) {
            self.revealed = None;
            crate::cover::lift();
        }
    }

    /// The player has used this.
    fn used(&mut self, id: u32) {
        if self.primary != Some(id) {
            self.primary = Some(id);
            if let Some(host) = self.pads.host(id) {
                *LAST_USED.lock().unwrap_or_else(|e| e.into_inner()) = device(&host);
            }
        }
    }

    /// What the player used last, whose buttons are shown. Until then: what they used before this
    /// process, or a gamepad if there is one
    fn primary(&self) -> Model {
        let hosts = self.pads.hosts();
        let before = LAST_USED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let host = hosts.iter().find(|h| Some(h.id) == self.primary).or_else(|| hosts.iter().find(|h| device(h) == before));
        host.or_else(|| hosts.iter().find(|h| h.id != KEYBOARD)).map_or(Host::keyboard().model, |h| h.model)
    }

    /// `rom`: where to start looking for others.
    pub fn new(dirs: &Dirs, rom: Option<&Path>, big_picture: bool) -> Result<Qt, String> {
        let sdl = Sdl::new()?;
        // It also says what some of them are.
        mappings::load(&dirs.mappings);
        let pads = Pads::new(&sdl);
        let folder = rom.and_then(|r| std::path::absolute(r).ok()).and_then(|r| r.parent().map(PathBuf::from)).unwrap_or_default();
        let covered = crate::cover::is_there();
        if covered {
            unsafe { rfq_hold_back() };
        }
        unsafe { rfq_init(c_path(&dirs.system).as_ptr(), c_path(&folder).as_ptr(), big_picture) };
        glyphs::FONTS.iter().for_each(|f| unsafe { rfq_glyph_font(f.as_ptr(), f.len() as c_int) });
        let secrets = Secrets { path: dirs.secrets.clone() };
        crate::look::set(Settings::new(dirs.settings.clone()).look());
        crate::input::set_dead_zone(Settings::new(dirs.settings.clone()).dead_zone());
        mappings::set_confirm(Settings::new(dirs.settings.clone()).confirm());
        let menu = big_picture.then(|| Menu::new(&sdl));
        if big_picture {
            crate::gamescope::watch();
        }
        if let Ok(last) = std::env::var(PRIMARY) {
            // Later ones are known.
            LAST_USED.lock().map(|mut l| if l.is_empty() { *l = last }).unwrap_or_default();
        }
        Ok(Qt {
            video: None, shape: 1.0, keys: 0, primary: None, held: None, listing: false, menu, home: None, folders_changed: false, may_open: false, opened: None, usage: Default::default(), mono: false, apart: 0, reading: false, wants_server: false, wants_rescan: false, wants_netplay: false, wants_other_mode: false, from_window: false, netplay: None, launch: None, over_lobby: false, said: None, news: Vec::new(), view: None, shows_words: false, fetching: Vec::new(), copies: HashMap::new(), far_hacks: HashMap::new(), picked: HashSet::new(), picking: false, alt: None, retried: HashSet::new(), how: String::new(), offer: None, loading: false, covered: covered.then(Instant::now), revealed: None, waiting: false, searched: Vec::new(), scan: None, from_home: false, wants_done: None, closing: false, answers: VecDeque::new(), title: String::new(), secrets, mode: Mode::Menu, over_game: false, places: None,
            pause_by: (Settings::new(dirs.settings.clone()).pause_by(), None), pictures: dirs.cache.join("boxes"), passed_on: None, achieving: false, several: None, book: None,
            settings: Settings::new(dirs.settings.clone()), shaders: crate::shader::Library { folder: dirs.shaders.clone() },
            pausing: false, beside: None, guide: false, opener: None, from_steam: ui::from_steam(|name| std::env::var(name).ok()),
            pressed: Vec::new(), actions: Vec::new(), captured: 0, swallow: big_picture, pads, lobby: None, layouts: dirs.layouts.clone(), mappings: dirs.mappings.clone(), web: crate::webpad::Web::new(dirs), is_dual: false, sdl,
        })
    }

    /// `title`: the second line is shown apart. `button`: what the desktop window's says
    fn show(&mut self, title: &str, text: &str, problem: &str, items: Vec<Item>, button: Option<&str>) {
        let (title, subtitle) = title.split_once('\n').unwrap_or((title, ""));
        self.answers.clear();
        if let Some(menu) = &mut self.menu {
            let columns = if items.len() > 9 { 2 } else { 1 };
            menu.show(&Page { title, subtitle, text, problem, items, columns, ..Default::default() });
            return;
        }
        let names: Vec<_> = items.iter().map(|i| c(i.name)).collect();
        let notes: Vec<_> = items.iter().map(|i| c(if i.value.is_empty() { &i.note } else { &i.value })).collect();
        let glyphs: Vec<_> = items.iter().map(|i| c_glyphs(&i.glyphs)).collect();
        let pointers = |v: &[CString]| v.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
        unsafe {
            rfq_ask(
                c(title).as_ptr(), c(subtitle).as_ptr(), c(text).as_ptr(), c(problem).as_ptr(), names.len() as c_int,
                pointers(&names).as_ptr(), pointers(&notes).as_ptr(), pointers(&glyphs).as_ptr(), c(button.unwrap_or(t!("OK"))).as_ptr(),
            )
        }
    }

    fn answer(&mut self) -> Option<Answer> {
        if self.menu.is_some() {
            return self.answers.pop_front();
        }
        match unsafe { rfq_answer() } {
            -1 => None,
            -2 => Some(Answer::Back),
            // Turned left or right, cleared or moved: see qt.cpp.
            n if n >= 1 << 24 => Some(Answer::Moved((n >> 12 & 0xfff) as usize, (n & 0xfff) as usize)),
            n if n >= 1 << 23 => Some(Answer::Add((n & 0xffff) as usize)),
            n if n >= 1 << 22 => Some(Answer::Clear((n & 0xffff) as usize)),
            n if n >= 1 << 20 => Some(Answer::Turn((n & 0xffff) as usize, n >= 1 << 21)),
            line => Some(Answer::Line(line as usize)),
        }
    }

    /// While there is a text to scroll, Alt counts when it is released, unless directions scrolled with it meanwhile.
    /// True: that is all this does.
    fn scrolls(&mut self, id: u32, source: Source) -> bool {
        if !self.menu.as_ref().is_some_and(Menu::has_long_text) {
            return false;
        }
        let Some(ui) = self.pads.host(id).map(|h| mappings::ui(h.model)) else { return false };
        if ui.alt.contains(&source) {
            self.alt = Some((id, source, false));
            return true;
        }
        let only = self.menu.as_ref().is_some_and(Menu::is_only_text);
        (only || self.alt.is_some_and(|a| a.0 == id)) && ui.ways[..2].iter().flatten().any(|s| *s == source)
    }

    /// Which way a long text is moved by whoever does. Alt, if it was released and nothing else was done with it
    fn scroll_text(&mut self) -> Option<Action> {
        if self.mode != Mode::Menu || !self.menu.as_ref().is_some_and(Menu::has_long_text) {
            self.alt = None;
            return None;
        }
        let mut way = 0.0;
        let only = self.menu.as_ref().is_some_and(Menu::is_only_text);
        let down = |pads: &Pads, id: u32, of: &[Source]| of.iter().any(|s| pads.is_down(id, *s)) as i32;
        for host in self.pads.hosts() {
            let ui = mappings::ui(host.model);
            let mut by = down(&self.pads, host.id, &ui.scroll[1]) - down(&self.pads, host.id, &ui.scroll[0]);
            let ways = down(&self.pads, host.id, &ui.ways[1]) - down(&self.pads, host.id, &ui.ways[0]);
            let mut alt = self.alt.as_mut().filter(|a| a.0 == host.id);
            if ways != 0 && (only || alt.is_some()) {
                (by, self.held) = (ways, None);
                alt.iter_mut().for_each(|a| a.2 = true);
            }
            if by != 0 {
                way = by as f64;
            }
        }
        if only || unsafe { rfq_menu_alt() } {
            // Up, then down
            match unsafe { rfq_menu_held() } {
                0 => way = -1.0,
                1 => way = 1.0,
                _ => {}
            }
        }
        if let Some(menu) = &mut self.menu {
            menu.hold_text(way);
        }
        let (_, _, used) = self.alt.take_if(|a| !self.pads.is_down(a.0, a.1))?;
        (!used).then_some(Action::Alt)
    }

    /// Lets a direction that is held count again and again.
    fn repeat(&mut self, actions: &mut Vec<Action>) {
        let down = self.held.as_ref().is_some_and(|h| match h.by {
            Some((id, source)) => self.pads.is_down(id, source),
            None => (unsafe { rfq_menu_held() }) >= 0,
        });
        let Some(held) = self.held.as_mut().filter(|_| down) else {
            self.held = None;
            return;
        };
        let wanted = match self.mode {
            Mode::Menu | Mode::Book => true,
            Mode::View => false,
            Mode::Pads => self.listing && matches!(held.way, Action::Up | Action::Down),
            // Up and down lead into categories and out again there: one step at a time.
            Mode::Home => matches!(held.way, Action::Left | Action::Right | Action::PageUp | Action::PageDown) || self.home.as_ref().is_some_and(|h| h.is_on_page()),
        };
        if held.is_due(Instant::now()) && wanted {
            match held.by {
                // There it matters whose it is.
                Some(by) if self.mode == Mode::Pads => self.pressed.push(by),
                _ => actions.push(held.way),
            }
        }
    }

    /// The gamepad on the touch screen, if there is one, as the one that its player has in the game
    #[cfg(target_os = "android")]
    fn show_touchpad(&mut self) {
        use crate::touchpad::Face;
        let Some(video) = &mut self.video else { return };
        let (_, _, w, h) = video.viewport;
        // As the last frame was, which may be another shape than the core said at first
        let shape = if w > 1 && h > 1 { (w as f32 / h as f32 * 50.0).round() / 50.0 } else { self.shape };
        let player = self.pads.players.iter().find(|p| p.host.model.is_touch_screen());
        let pad = player.and_then(|p| self.lobby.as_ref().map(|l| l.pad(p.port).clone()));
        let face = pad.map_or(Face::Bare(shape), |p| Face::Game(p, shape));
        match crate::android::touchpad_in_game(&face) {
            Some((room, layers)) => video.set_touchpad(Some(room), layers),
            None => video.set_touchpad(None, Vec::new()),
        }
    }

    /// The gamepads on pages in browsers: tells them what there is to see. Returns who wants the pause menu.
    fn tend_web(&mut self) -> Option<u32> {
        use crate::webpad::{Game, Scene};
        let is_playing = self.video.is_some() && !self.over_game;
        let seen = self.video.as_ref().map(Video::seen).unwrap_or((None, 1.0));
        let (players, lobby, dual) = (&self.pads.players, &self.lobby, self.is_dual);
        let home = self.web.tend(&self.settings, |id| {
            let at = players.iter().position(|p| p.host.id == id);
            let pad = at.and_then(|at| Some(lobby.as_ref()?.pad(players[at].port).clone()));
            Scene { dual, game: is_playing.then(|| Game { pad, second: at.is_some_and(|at| at > 0), console: seen.0, shape: seen.1 }) }
        });
        if let Some(video) = &mut self.video {
            (video.stream, video.elsewhere) = (self.web.stream(), self.web.elsewhere);
        }
        self.web.game = if self.video.is_some() { self.title.clone() } else { String::new() };
        for (came, name) in std::mem::take(&mut self.web.news) {
            self.tell(&t!("HTTP gamepad {name}", name), if came { t!("Connected") } else { t!("Disconnected") });
        }
        home.filter(|_| is_playing)
    }

    /// Shows this for a while, wherever the user is.
    fn tell(&mut self, title: &str, about: &str) {
        let is_playing = self.video.is_some() && !self.over_game;
        match (&mut self.home, &mut self.menu) {
            _ if is_playing => self.news.push((title.into(), about.into())),
            (Some(home), _) if self.mode == Mode::Home => home.hint(format!("{title}: {about}")),
            (_, Some(menu)) => menu.toast(title, about),
            _ => self.said = Some((format!("{title}: {about}"), Instant::now())),
        }
    }

    /// Passes on what was done in the menu, and draws it if need be.
    fn run_menu(&mut self, pressed: Vec<Action>) {
        if self.menu.is_none() {
            return;
        }
        let (mut what, mut x, mut y) = (0, 0, 0);
        let mut actions = pressed;
        let mut typed = false;
        actions.extend(self.scroll_text());
        let scrolling = self.menu.as_ref().is_some_and(Menu::has_long_text) && self.mode == Mode::Menu;
        // On a page to type on, a real keyboard only types: its arrows do not move the hand, and its Enter is always "done".
        let types = self.mode == Mode::Menu && self.menu.as_ref().is_some_and(Menu::is_typing);
        let types = unsafe { rfq_menu_types(types) } && types;
        while unsafe { rfq_menu_input(&mut what, &mut x, &mut y) } {
            // The mouse's wheel, and Alt with an arrow
            if what == 11 {
                self.menu.iter_mut().filter(|_| scrolling).for_each(|m| m.move_text(x as f64));
                continue;
            }
            if scrolling && (0..2).contains(&what) && (unsafe { rfq_menu_alt() } || self.menu.as_ref().is_some_and(Menu::is_only_text)) {
                continue;
            }
            if types && matches!(what, 0..=3 | 12 | 13) {
                continue;
            }
            actions.push([
                Action::Up, Action::Down, Action::Left, Action::Right, Action::Accept, Action::Back, Action::Hover(x, y), Action::Click(x, y),
                Action::Type(char::from_u32(x as u32).unwrap_or('\0')), Action::Erase, Action::Release,
                // That was the wheel.
                Action::Release, Action::PageUp, Action::PageDown,
            ][what as usize]);
            if types && what == 4 {
                actions.pop();
                actions.push(Action::Done);
            }
            // Keys, but not the mouse
            if !matches!(what, 6 | 7 | 10) && self.pads.is_quiet(KEYBOARD) {
                actions.pop();
                continue;
            }
            typed |= what != 6;
            if let Some(way) = actions.last().filter(|a| is_way(a)) {
                self.held = Some(Held::new(None, *way));
            }
        }
        if typed {
            // Where there are buttons on the screen, there is no keyboard: it was a finger, or Android's Back.
            let touch = self.pads.hosts().iter().find(|h| h.model.is_touch_screen()).map(|h| h.id);
            self.used(touch.unwrap_or(KEYBOARD));
        }
        self.repeat(&mut actions);
        let model = self.primary();
        let Some(menu) = &mut self.menu else { return };
        // The main screen has its own.
        if let Some(done) = (self.mode != Mode::Home).then(crate::stream::news).flatten() {
            menu.toast(&done, t!("Download complete"));
        }
        menu.set_prompts(prompts(model));
        menu.hold_shift(self.pads.hosts().iter().any(|h| shift(h.model).is_some_and(|s| self.pads.is_down(h.id, s))));
        menu.set_typist(types && model.kind == Kind::Keyboard);
        #[cfg(target_os = "android")]
        if menu.is_typing() && self.mode == Mode::Menu && actions.contains(&Action::Alt) {
            actions.retain(|a| *a != Action::Alt);
            crate::android::toggle_board();
        }
        if self.mode != Mode::Menu {
            self.actions.extend(actions);
        } else {
            self.answers.extend(actions.into_iter().filter_map(|a| menu.handle(a)));
        }
        if self.pausing && self.mode == Mode::Menu && self.video.is_some() && menu.is_beside() {
            return self.draw_beside();
        }
        self.leave_beside();
        let Some(menu) = &mut self.menu else { return };
        let (mut width, mut height) = (1, 1);
        unsafe { rfq_menu_size(&mut width, &mut height) };
        let drawn = match self.home.as_mut().filter(|_| self.mode == Mode::Home) {
            Some(home) => home.draw((width, height)),
            None if self.mode == Mode::View && !self.shows_words => self.view.as_mut().and_then(|v| menu.draw_view(v, (width, height))),
            None => match self.book.as_mut().filter(|_| self.mode == Mode::Book) {
                Some(book) => menu.draw_book(book, (width, height)),
                None => menu.draw((width, height)),
            },
        };
        if let Some(pixels) = drawn {
            unsafe { rfq_menu_show(pixels.as_ptr(), width, height) };
            self.pads.begin_quiet();
        }
    }

}

/// A direction that is held goes on after this long, then this often, and after a while faster.
const HOLD: Duration = Duration::from_millis(380);
const REPEAT: Duration = Duration::from_millis(110);
const FAST: Duration = Duration::from_millis(45);

/// A direction that is held
struct Held {
    /// By a gamepad; None: an arrow key
    by: Option<(u32, Source)>,
    way: Action,
    since: Instant,
    next: Instant,
}

fn is_way(action: &Action) -> bool {
    matches!(action, Action::Up | Action::Down | Action::Left | Action::Right)
}

fn is_page(action: &Action) -> bool {
    matches!(action, Action::PageUp | Action::PageDown)
}

/// The buttons L and R, or the triggers of gamepads that have only these. Neither is needed anywhere, so no prompt says so.
fn pages(model: Model) -> Option<[Source; 2]> {
    let buttons = [Button::LeftShoulder, Button::RightShoulder].map(Source::Button);
    let triggers = [Axis::TriggerLeft, Axis::TriggerRight].map(|t| Source::Axis(t, false));
    // Some have other buttons in their place: a GameCube pad's Z, or a Mega Drive pad's C and Z.
    let named = |[left, right]: &[Source; 2]| model.has(*left) && model.has(*right) && left.label(model).contains('L') && right.label(model).contains('R');
    [buttons, triggers].into_iter().find(named).filter(|_| model.kind.is_mapped())
}

impl Held {
    fn new(by: Option<(u32, Source)>, way: Action) -> Held {
        Held { by, way, since: Instant::now(), next: Instant::now() + HOLD }
    }

    /// Is it time for it to count once more?
    fn is_due(&mut self, now: Instant) -> bool {
        if now < self.next {
            return false;
        }
        self.next = now + if now - self.since > Duration::from_secs(2) { FAST } else { REPEAT };
        true
    }
}

/// What a button or stick does in a menu.
fn action(model: Model, source: Source) -> Option<Action> {
    let ui = mappings::ui(model);
    if let Some(way) = ui.ways.iter().position(|w| w.contains(&source)) {
        return Some([Action::Up, Action::Down, Action::Left, Action::Right][way]);
    }
    Some(match source {
        _ if ui.finish.contains(&source) => Action::Done,
        _ if ui.confirm.contains(&source) => Action::Accept,
        _ if ui.cancel.contains(&source) => Action::Back,
        _ if ui.alt.contains(&source) => Action::Alt,
        _ if ui.delete.contains(&source) => Action::Erase,
        _ => return pages(model).and_then(|p| p.iter().position(|s| *s == source)).map(|n| [Action::PageUp, Action::PageDown][n]),
    })
}

/// What a button or stick does in big picture mode's gamepad setup.
fn press(model: Model, source: Source) -> Press {
    match source {
        Source::Axis(Axis::RightX, true) => Press::Left,
        Source::Axis(Axis::RightX, false) => Press::Right,
        _ if mappings::ui(model).alt.contains(&source) => Press::Customize,
        _ if mappings::ui(model).alt2.contains(&source) => Press::Test,
        _ => match action(model, source) {
            Some(Action::Up) => Press::Up,
            Some(Action::Down) => Press::Down,
            Some(Action::Left) => Press::Left,
            Some(Action::Right) => Press::Right,
            Some(Action::Accept) => Press::Accept,
            Some(Action::Done) => Press::Finish,
            Some(Action::Back) => Press::Back,
            Some(Action::Erase) => Press::Delete,
            _ => Press::Other,
        },
    }
}

/// The keyboard's part. None: not a key. `editing`: it changes what its keys do.
fn key_press(action: Action, editing: bool) -> Option<Press> {
    Some(match action {
        Action::Hover(..) | Action::Click(..) | Action::Release => return None,
        Action::Up => Press::Up,
        Action::Down => Press::Down,
        Action::Left => Press::Left,
        Action::Right => Press::Right,
        Action::Accept => Press::Accept,
        Action::Back => Press::Back,
        Action::Type('c' | 'C') => Press::Customize,
        Action::Erase | Action::Type('\u{7f}') if editing => Press::Customize,
        Action::Erase | Action::Type('\u{7f}') => Press::Test,
        _ => Press::Other,
    })
}

fn capital(name: &str) -> String {
    let mut letters = name.chars();
    letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
}

/// How long a button is waited for
const WAIT: Duration = Duration::from_secs(5);

/// Pictures of these, and their names
fn pressed_with(model: Model, sources: &[Source]) -> (Vec<Glyph>, String) {
    let (pictures, names): (Vec<Glyph>, Vec<String>) = sources.iter().map(|source| {
        let name = if let Source::Key(k) = source { key_name(*k) } else { source.label(model).into() };
        (glyphs::host(model, *source, &name), name)
    }).unzip();
    (pictures, names.join(", "))
}

/// What a player sees of their step.
fn part(lobby: &Lobby, seat: &Seat) -> PlayerPart {
    let model = seat.host.model;
    let (accept, back) = model.accept_and_back();
    let keyboard = model.kind == Kind::Keyboard;
    let glyph = |source, key: &str| if keyboard { Glyph::Framed(key.into()) } else { glyphs::host(model, source, "") };
    let alt = mappings::ui(model).alt.first().copied().unwrap_or(Source::Button(Button::North));
    let (accept, back, customize) = (glyph(accept, "Enter"), glyph(back, "Esc"), glyph(alt, "C"));
    let pad = lobby.pad(seat.port);
    let (choice, more) = match seat.step {
        Step::Port => (t!("Player {n}", n = seat.port + 1), lobby.open() > 1),
        Step::Type => (crate::text::shown(&pad.name), true),
        Step::Mapping => (crate::text::shown(&seat.mapping().name), seat.mappings.len() > 1),
        Step::Ready => (t!("READY").into(), false),
    };
    let (accept_glyph, delete_glyph) = (accept.clone(), delete(model));
    if lobby.testing {
        return PlayerPart { choice, ready: seat.step == Step::Ready, testing: Some(back), ..Default::default() };
    }
    let touch = model.kind == Kind::Touch;
    let mut prompts = vec![(accept, t!("OK")), (back, if seat.step == Step::Port && !lobby.is_way_out(seat.host.id) { t!("leave") } else { t!("back") })];
    match seat.step {
        Step::Mapping if !touch => prompts.insert(0, (customize, t!("customize"))),
        Step::Ready if lobby.ready() => {
            prompts[0].1 = if lobby.setup.in_game { t!("back to the game") } else { t!("start the game") };
            // On Test, unless it has none
            let test = mappings::ui(model).alt2.first().map(|s| glyph(*s, "Del")).filter(|_| !keyboard).unwrap_or(if keyboard { Glyph::Framed("Del".into()) } else { customize.clone() });
            if !touch {
                prompts.insert(0, (test, t!("test inputs")));
            }
        }
        Step::Ready => drop(prompts.remove(0)),
        _ => {}
    }
    if let Some(own) = mappings::ui(model).alt2.first().filter(|_| seat.step < Step::Ready && !touch) {
        prompts.push((glyph(*own, "Del"), t!("test")));
    }
    if seat.step == Step::Ready && lobby.choosing_tap() {
        prompts.insert(0, (Glyph::Framed("◀ ▶".into()), t!("multitap")));
    }
    let (mapping, warnings) = match seat.step {
        Step::Mapping if !touch => (lines(model, pad, &seat.mapping().layout, &key_name), seat.mapping().warnings.clone()),
        _ => Default::default(),
    };
    let Some(edit) = &seat.edit else {
        let preview = (touch && seat.step == Step::Mapping).then(|| crate::touchpad::preview(pad));
        return PlayerPart { preview, choice, more, ready: seat.step == Step::Ready, prompts, mapping, warnings, ..Default::default() };
    };
    let layout = &seat.mapping().layout;
    let rows = pad.targets.iter().map(|(target, name)| {
        let (pictures, names) = pressed_with(model, &layout[*target]);
        (pictures, names, glyphs::emulated(&pad.system, *target, name), name.clone())
    }).collect();
    let waiting = edit.waiting.map(|since| WAIT.saturating_sub(since.elapsed()).as_secs() + 1);
    let ui = mappings::ui(model);
    let done = ui.finish.first().or(ui.cancel.first()).copied().unwrap_or(Source::Button(Button::Start));
    let clear = if keyboard { Glyph::Framed("Del".into()) } else { delete_glyph };
    let prompts = if waiting.is_some() { Vec::new() } else { vec![(accept_glyph, t!("add")), (clear, t!("clear")), (glyph(done, "Esc"), t!("done"))] };
    let choice = if waiting.is_none() { t!("Customize") } else if keyboard { t!("Press a key") } else { t!("Press a button") };
    let warnings = if edit.problem.is_empty() { warnings } else { vec![edit.problem.clone()] };
    PlayerPart { choice: choice.into(), prompts, warnings, edit: Some(EditPart { rows, line: edit.line, waiting }), ..Default::default() }
}

/// Qt's number for it
const ESCAPE: i32 = 0x0100_0000;

/// Holding the button for going back this long gives up altogether.
const GIVE_UP: Duration = Duration::from_millis(1200);

type Devices = Choice<Plugged>;

/// So soon the key for going back has to be pressed again, where it takes more than one press.
const TWICE: Duration = Duration::from_secs(2);
/// So little of a stick's or trigger's way is not shown: they are never quite still.
const SLIGHT: f32 = 0.06;
/// Whose L2 and R2 go by degrees
const ANALOG_TRIGGERS: [&str; 4] = ["gc", "dreamcast", "xbox", "ps2"];

/// See `Qt::agree`.
#[derive(Default)]
struct Agreed {
    /// Something is different.
    show: bool,
    /// All are ready.
    counting: bool,
    /// The game begins now.
    over: bool,
    /// The host left, so there will be none.
    called_off: bool,
}

impl Qt {
    fn send_keys(&self) {
        let player = self.pads.players.iter().find(|p| p.host.id == KEYBOARD);
        let keys = player.iter().flat_map(|p| p.layout.iter().enumerate()).flat_map(|(target, sources)| sources.iter().map(move |s| (target, *s)));
        let (codes, targets): (Vec<i32>, Vec<i32>) = keys.filter_map(|(t, s)| if let Source::Key(k) = s { Some((k, t as i32)) } else { None }).unzip();
        unsafe { rfq_set_keys(codes.as_ptr(), targets.as_ptr(), codes.len() as c_int) };
    }

    /// Since the last call: what was pressed on gamepads and, in big picture mode, the keyboard
    fn forget_presses(&mut self) {
        (self.pressed, self.actions, self.held) = (Vec::new(), Vec::new(), None);
    }

    /// In netplay: tells the others what is taken here, and learns what they have.
    fn agree(lobby: &mut Lobby, ready: bool) -> Agreed {
        seats::with(|t| {
            t.take(lobby.taken(ready));
            let mut show = t.news();
            if t.seconds().is_none() {
                show |= lobby.agree(t.beside().into_iter().flat_map(|o| o.taken.ports).collect(), (!t.leads()).then(|| t.tap()));
            }
            let over = t.seconds() == Some(0);
            if over {
                lobby.conclude(&t.ports(), t.tap());
            }
            Agreed { show, counting: t.seconds().is_some(), over, called_off: t.is_called_off() }
        }).unwrap_or_default()
    }

    /// What there is to say about the others
    fn awaited(ready: bool) -> Option<String> {
        seats::with(|t| match t.seconds() {
            Some(n) => Some(t!("The game starts in {n}…", n)),
            None if ready => Some(t!("Waiting for {players}…", players = t.awaited().join(", "))),
            None => None,
        }).flatten()
    }

    fn show_lobby(&mut self, lobby: &Lobby, holding: bool, waiting: Option<String>) {
        let model = self.primary();
        let (keyboard, back) = (model.kind == Kind::Keyboard, prompt(model, 1));
        let Some(menu) = &mut self.menu else { return };
        let others = seats::with(|t| t.beside()).unwrap_or_default();
        let others: Vec<_> = others.into_iter().flat_map(|o| o.taken.ports.into_iter().map(move |p| (p, o.name.clone(), o.taken.ready))).filter(|o| o.0.0 < lobby.open()).collect();
        let at = |port: usize| (lobby.seats.iter().filter(|s| s.port == port).count(), others.iter().filter(|o| o.0.0 == port).count());
        let far = others.iter().enumerate().map(|(i, o)| {
            let ((here, there), before) = (at(o.0.0), others[..i].iter().filter(|b| b.0.0 == o.0.0).count());
            Far { port: o.0.0, place: (here + before, here + there) }
        }).collect();
        let cells = lobby.seats.iter().enumerate().map(|(i, s)| {
            let before = lobby.seats[..i].iter().filter(|o| o.port == s.port).count();
            let (here, there) = at(s.port);
            Cell { host: s.host.clone(), port: s.port, place: (before, here + there), covered: s.host.model.kind == Kind::Touch && s.step == Step::Mapping }
        }).collect();
        let next = lobby.next_port();
        let ports = 0..next.map_or(lobby.open(), |p| p + 1);
        let drawings: Vec<_> = ports.clone().map(|p| lobby.pad(p).drawing).collect();
        // Its name, if there are others; a player choosing it has it in front of them already.
        let name = |p: usize| if lobby.setup.ports[p].len() > 1 && (lobby.seats.iter().any(|s| s.port == p && s.step > Step::Type) || others.iter().any(|o| o.0.0 == p && o.0.1.is_some())) { crate::text::shown(&lobby.pad(p).name) } else { String::new() };
        // Going back a step may be what undoes the last slot; the button is still held then.
        let hold = !keyboard && (holding || lobby.setup.in_game || lobby.holds_out || lobby.is_settled());
        let back = if hold { crate::menu::held_glyph(&back) } else { crate::menu::glyph(&back) };
        let help = match (lobby.setup.in_game, keyboard) {
            _ if lobby.testing => String::new(),
            (true, true) => t!("Press any button to join. {back}: back to the game.", back),
            (true, false) => t!("Press any button to join. Hold {back}: back to the game.", back),
            _ if lobby.holds_out && keyboard => t!("Press any button to join. Press {back} twice to leave.", back),
            _ if lobby.holds_out => t!("Press any button to join. Hold {back} to leave.", back),
            // Where there is nothing to go back to, it is the end.
            (false, _) => match (!hold, self.from_home) {
                (true, true) => t!("Press any button to join. Press {back} to go back.", back),
                (true, false) => t!("Press any button to join. Press {back} to quit.", back),
                (false, true) => t!("Press any button to join. Hold {back} to go back.", back),
                (false, false) => t!("Press any button to join. Hold {back} to quit.", back),
            },
        };
        let tap = lobby.tapped().then(|| (lobby.setup.taps[lobby.tap].name.clone(), lobby.choosing_tap()));
        let stage = Stage::new(&drawings, if lobby.setup.cables() { lobby.sockets() } else { Vec::new() }, next.is_some(), cells, far, menu.take_stage());
        menu.show_pads(PadsPage { stage, ports: ports.map(name).collect(), players: lobby.seats.iter().map(|s| part(lobby, s)).collect(), help, next_built_in: lobby.setup.taps.iter().all(|t| t.built_in()), tap, others: others.into_iter().map(|o| (o.1, o.2)).collect(), waiting, sign: self.web.sign(&self.settings) });
    }

    /// Shows on the emulated pads what everyone presses, and how far.
    fn light_up(&mut self, lobby: &Lobby) {
        let Some(menu) = &mut self.menu else { return };
        let look = crate::look::now();
        let known = crate::setup::known_buttons(&lobby.setup.system);
        let mut all = Vec::new();
        for (player, colour) in lobby.players().iter().zip(menu.colours()) {
            let held = self.pads.held_by(player, self.keys);
            let own = &lobby.pad(player.port).targets;
            let mut add = |target, names, how| all.push(Pressed { port: player.port, target, names, colour: look.light(colour), how });
            // In steps, so that a hand that trembles does not have it drawn all the time
            let step = |far: f32| (far * 40.0).round() / 40.0;
            // The Virtual Boy has two crosses there, and the N64's C buttons are no stick.
            let is_stick = |i: usize| lobby.setup.system != "vb" && !(i == 1 && player.c_buttons);
            for (i, (x, y)) in held.sticks.into_iter().enumerate().filter(|s| is_stick(s.0)) {
                let first = 16 + i * 4;
                if x.hypot(y) > SLIGHT && own.iter().any(|t| (first..first + 4).contains(&t.0)) {
                    add(first, Vec::new(), How::At(step(x), step(y)));
                }
            }
            let by_degrees = ANALOG_TRIGGERS.contains(&lobby.setup.system.as_str());
            for (i, far) in held.triggers.into_iter().enumerate().filter(|t| by_degrees && t.1 > SLIGHT) {
                if let Some(name) = own.iter().find(|t| t.0 == 12 + i) {
                    add(12 + i, vec![name.1.clone()], How::Partly(step(far)));
                }
            }
            let shown = |t: usize| by_degrees && (12..14).contains(&t) || (16..24).contains(&t) && is_stick((t - 16) / 4);
            for target in held.targets.into_iter().filter(|t| !shown(*t)) {
                // What the pad does not have is not pressed.
                let Some(name) = own.iter().find(|t| t.0 == target) else { continue };
                add(target, [name].into_iter().chain(known.iter().find(|t| t.0 == target)).map(|t| t.1.clone()).collect(), How::Fully);
            }
            if held.turning {
                add(usize::MAX, vec![DIAL.into()], How::Fully);
            }
        }
        menu.light(all);
    }

    /// Big picture mode's: everyone goes through the steps with their own gamepad. None: to another console
    fn run_lobby(&mut self, lobby: &mut Lobby) -> Devices {
        let (seats, types) = (lobby.seats.clone(), lobby.types.clone());
        // As it was, except for those who are gone
        let back_to_game = |lobby: &mut Lobby, hosts: &[Host]| {
            (lobby.seats, lobby.types) = (seats.clone(), types.clone());
            lobby.update(hosts);
            Choice::Picked(lobby.plugged())
        };
        // Those who gave up their place with the press that they may still hold: it does not bring them back.
        let mut left: HashSet<u32> = HashSet::new();
        // Everyone who holds their button for going back, playing or not. The first of them counts.
        let mut leaving: Vec<(u32, Source, Instant)> = Vec::new();
        let mut show = true;
        let mut tested = false;
        lobby.testing = false;
        // Is the keyboard's next key one to be used?
        let mut capturing = false;
        let mut second = 0;
        let mut model = self.primary();
        self.forget_presses();
        // In netplay: everyone here is ready, and the others are awaited.
        let mut done = false;
        let is_netplay = seats::with(|_| ()).is_some();
        // A key cannot be held on every device: it has to be pressed twice.
        let mut once: Option<Instant> = None;
        loop {
            done &= lobby.ready();
            let agreed = Qt::agree(lobby, done);
            if agreed.over {
                return Choice::Picked(lobby.plugged());
            }
            if agreed.called_off {
                return Choice::Quit;
            }
            if std::mem::take(&mut show) || agreed.show {
                self.show_lobby(lobby, !leaving.is_empty(), Qt::awaited(done));
            }
            let edits = || lobby.seats.iter().filter_map(|s| s.edit.as_ref());
            // Not while a button is awaited, which this would be then
            self.listing = edits().count() > 0 && edits().all(|e| e.waiting.is_none());
            let events = self.poll();
            if events.quit {
                return Choice::Quit;
            }
            if let Some(path) = events.open {
                return Choice::Open(path);
            }
            let hosts = self.pads.hosts();
            show |= lobby.update(&hosts);
            show |= std::mem::replace(&mut model, self.primary()) != model;
            for edit in lobby.seats.iter_mut().filter_map(|s| s.edit.as_mut()) {
                if edit.waiting.is_some_and(|since| since.elapsed() >= WAIT) {
                    (edit.waiting, show) = (None, true);
                }
            }
            let waits = |lobby: &Lobby, id: u32| lobby.seat(id).filter(|at| lobby.seats[*at].edit.as_ref().is_some_and(|e| e.waiting.is_some()));
            // They count down.
            let now = lobby.seats.iter().filter_map(|s| s.edit.as_ref()?.waiting).map(|since| since.elapsed().as_secs() + 1).sum();
            show |= std::mem::replace(&mut second, now) != now;
            if capturing != waits(lobby, KEYBOARD).is_some() {
                capturing = !capturing;
                self.captured = 0;
                unsafe { rfq_capture_key(capturing) };
            }
            let key = std::mem::take(&mut self.captured);
            if let Some(at) = waits(lobby, KEYBOARD).filter(|_| key != 0) {
                if key == ESCAPE {
                    lobby.seats[at].edit.as_mut().expect("it waits").waiting = None;
                } else {
                    lobby.bind(at, Source::Key(key));
                }
                show = true;
            }
            let mut presses: Vec<(Host, Press)> = Vec::new();
            for (id, source) in std::mem::take(&mut self.pressed) {
                let Some(host) = hosts.iter().find(|h| h.id == id) else { continue };
                if lobby.testing {
                    // Anyone can end it, and nothing else means anything.
                    if source == host.model.accept_and_back().1 {
                        leaving.retain(|l| l.0 != id);
                        leaving.push((id, source, Instant::now()));
                    }
                    continue;
                }
                if source == host.model.accept_and_back().1 {
                    leaving.retain(|l| l.0 != id);
                    leaving.push((id, source, Instant::now()));
                    show = true;
                    // It may be held to leave, not to join: that is seen when it is let go.
                    if lobby.seat(id).is_none() && !lobby.is_way_out(id) {
                        left.remove(&id);
                        continue;
                    }
                }
                if let Some(at) = waits(lobby, id) {
                    lobby.bind(at, source);
                    show = true;
                    self.menu.iter().for_each(Menu::confirm_sound);
                    continue;
                }
                presses.push((host.clone(), press(host.model, source)));
            }
            let editing = lobby.seat(KEYBOARD).is_some_and(|at| lobby.seats[at].edit.is_some());
            for press in std::mem::take(&mut self.actions).into_iter().filter_map(|a| key_press(a, editing)) {
                if lobby.testing {
                    if press == Press::Back {
                        (lobby.testing, show) = (false, true);
                    }
                    continue;
                }
                let waiting = lobby.seats.iter_mut().filter_map(|s| s.edit.as_mut()).filter(|e| e.waiting.is_some());
                if press == Press::Back && waiting.map(|e| e.waiting = None).count() > 0 {
                    show = true;
                    continue;
                }
                if press == Press::Back && lobby.seat(KEYBOARD).is_none() {
                    if lobby.setup.in_game {
                        return back_to_game(lobby, &hosts);
                    }
                    if lobby.holds_out && once.replace(Instant::now()).is_none_or(|o| o.elapsed() > TWICE) {
                        continue;
                    }
                    return Choice::Quit;
                }
                presses.push((Host::keyboard(), press));
            }
            leaving.retain(|(id, button, _)| {
                let held = self.pads.is_down(*id, *button);
                if !held {
                    show = true;
                    let new = hosts.iter().find(|h| h.id == *id).filter(|_| !lobby.testing && lobby.seat(*id).is_none() && !left.contains(id));
                    presses.extend(new.map(|h| (h.clone(), Press::Back)));
                }
                held
            });
            if let (Some((id, _, since)), Some(menu)) = (leaving.first(), &mut self.menu) {
                menu.hold(since.elapsed().as_secs_f64() / GIVE_UP.as_secs_f64(), *id);
            }
            if leaving.iter().any(|l| l.2.elapsed() > GIVE_UP) {
                self.menu.iter().for_each(Menu::cancel_sound);
                if lobby.testing {
                    // Only this ends. Holding on does nothing more.
                    left.extend(leaving.drain(..).map(|l| l.0));
                    (lobby.testing, show) = (false, true);
                    continue;
                }
                if lobby.setup.in_game {
                    return back_to_game(lobby, &hosts);
                }
                return Choice::Quit;
            }
            for seat in lobby.seats.iter().filter(|s| s.step == Step::Mapping && s.edit.is_none()) {
                let ways = mappings::ui(seat.host.model).ways;
                let key = unsafe { rfq_menu_held() };
                // Up, then down
                let held = [0, 1].map(|way| if seat.host.id == KEYBOARD { key == way as c_int } else { ways[way].iter().any(|s| self.pads.is_down(seat.host.id, *s)) });
                if let Some(menu) = &mut self.menu {
                    menu.hold_roll(seat.host.id, held[1] as i32 as f64 - held[0] as i32 as f64);
                }
            }
            if tested != lobby.testing {
                tested = lobby.testing;
                if tested {
                    // The keyboard's keys do what they will in the game.
                    self.pads.players = lobby.players();
                    self.send_keys();
                }
                unsafe { rfq_watch_keys(tested) };
                self.menu.iter_mut().for_each(|m| m.light(Vec::new()));
            }
            if tested {
                self.light_up(lobby);
            }
            if done && !presses.is_empty() {
                // They can only think better of it.
                if presses.iter().any(|p| p.1 == Press::Back) && !agreed.counting {
                    (done, show) = (false, true);
                    self.menu.iter().for_each(Menu::cancel_sound);
                }
                continue;
            }
            for (host, press) in presses {
                if press == Press::Back && lobby.is_way_out(host.id) {
                    self.menu.iter().for_each(Menu::cancel_sound);
                    return Choice::Quit;
                }
                let outcome = lobby.press(&host, press);
                if lobby.seat(host.id).is_some() { left.remove(&host.id) } else { left.insert(host.id) };
                show |= outcome != Outcome::Nothing;
                let Some(menu) = &self.menu else { continue };
                match outcome {
                    Outcome::Nothing => {}
                    Outcome::Confirmed => menu.confirm_sound(),
                    Outcome::Moved => menu.cursor_sound(),
                    Outcome::Cancelled => menu.cancel_sound(),
                    Outcome::Start => {
                        menu.confirm_sound();
                        if is_netplay {
                            done = true;
                            break;
                        }
                        return Choice::Picked(lobby.plugged());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    fn show_row(&self, lobby: &Lobby, row: usize, host: &Host) {
        let bus = match host.bus {
            crate::input::Bus::Usb => "USB ",
            crate::input::Bus::Bluetooth => "Bluetooth ",
            crate::input::Bus::Wireless => t!("Wireless "),
            crate::input::Bus::BuiltIn => t!("Built in "),
            crate::input::Bus::Other => "",
        };
        let seat = lobby.seat(host.id).map(|i| &lobby.seats[i]);
        // Choosing one beyond the sockets brings the multitap in.
        let ports = lobby.setup.taps.get(lobby.tap).map_or(0, |t| t.players).max(lobby.open()).min(lobby.most_players());
        let ports: Vec<_> = (1..=ports).map(|p| t!("Player {n}", n = p)).collect();
        let (mut types, mut kinds, mut chosen, mut warning) = (String::new(), String::new(), (0, 0), String::new());
        if let Some(s) = seat {
            types = lobby.setup.ports[s.port].iter().map(|t| crate::text::shown(&t.name)).collect::<Vec<_>>().join("\n");
            kinds = s.mappings.iter().map(|m| capital(&crate::text::shown(&m.name))).collect::<Vec<_>>().join("\n");
            chosen = (lobby.types[s.port], s.mapping);
            warning = s.mapping().warnings.join(" · ");
        }
        let png = host.model.picture().1;
        unsafe {
            rfq_pads_row(
                row as c_int, c(&host.name).as_ptr(), c(&format!("{bus}{}", host.address)).as_ptr(), png.as_ptr(), png.len() as c_int,
                c(&ports.join("\n")).as_ptr(), seat.map_or(-1, |s| s.port as c_int), c(&types).as_ptr(), chosen.0 as c_int, c(&kinds).as_ptr(), chosen.1 as c_int, c(&warning).as_ptr(),
            )
        }
    }

    /// The players at other devices, beside the table
    fn show_others(&self, done: bool) {
        let lines = seats::with(|t| t.others().iter().map(|o| {
            let ports = o.taken.ports.iter().map(|p| t!("Player {n}", n = p.0 + 1)).collect::<Vec<_>>().join(", ");
            // Those at a console of their own are all the first there.
            let ports = if t.shares() { ports } else { String::new() };
            let what = [Some(ports).filter(|p| !p.is_empty()), o.taken.ready.then(|| t!("ready").to_string())].into_iter().flatten().collect::<Vec<_>>().join(", ");
            if what.is_empty() { o.name.clone() } else { format!("{}: {what}", o.name) }
        }).collect::<Vec<_>>().join("\n")).unwrap_or_default();
        unsafe { rfq_pads_others(c(&lines).as_ptr(), c(&Qt::awaited(done).unwrap_or_default()).as_ptr(), done) };
    }

    fn open_table(&self, setup: &Setup) {
        let system = gamechecker::systems::name_of(&setup.system);
        unsafe { rfq_pads_show(c(&setup.title).as_ptr(), c(&system).as_ptr(), setup.in_game) };
    }

    /// The desktop window's: a table of the gamepads, whose rows light up when they are used.
    fn run_table(&mut self, lobby: &mut Lobby) -> Devices {
        let mut known: Vec<Host> = lobby.seats.iter().map(|s| s.host.clone()).collect();
        // The keyboard plays until a gamepad comes.
        let mut stand_in = !lobby.setup.in_game;
        let first = seats::with(|t| t.place()).unwrap_or(0) % lobby.setup.sockets.max(1);
        if stand_in {
            lobby.put(&Host::keyboard(), Some(first));
            known.push(Host::keyboard());
        }
        let mut shown: Vec<Host> = Vec::new();
        self.open_table(&lobby.setup);
        let mut sign = None;
        self.forget_presses();
        // In netplay: this device is ready, and the others are awaited.
        let mut done = false;
        let is_netplay = seats::with(|_| ()).is_some();
        loop {
            let agreed = Qt::agree(lobby, done);
            if agreed.over {
                return Choice::Picked(lobby.plugged());
            }
            if agreed.called_off {
                return Choice::Quit;
            }
            if agreed.show {
                self.show_others(done);
            }
            let events = self.poll();
            if events.quit {
                return Choice::Quit;
            }
            if let Some(path) = events.open {
                return Choice::Open(path);
            }
            // The settings are within reach.
            let now = self.web.sign(&self.settings);
            if sign.as_ref() != Some(&now) {
                let png = now.as_ref().and_then(|s| s.qr.clone()).unwrap_or_default();
                let url = now.as_ref().and_then(|s| s.url.clone()).unwrap_or_default();
                unsafe { rfq_pads_web(png.as_ptr(), png.len() as c_int, c(&url).as_ptr()) };
                sign = Some(now);
            }
            let hosts = self.pads.hosts();
            let mut show = agreed.show;
            if hosts != shown {
                lobby.update(&hosts);
                known.retain(|k| hosts.iter().any(|h| h.id == k.id));
                for host in hosts.iter().filter(|h| h.id != KEYBOARD && !known.iter().any(|k| k.id == h.id)) {
                    if std::mem::take(&mut stand_in) {
                        lobby.put(&Host::keyboard(), None);
                    }
                    if lobby.seats.len() < lobby.most_players() {
                        lobby.put_anywhere(host);
                    }
                }
                known.extend(hosts.iter().filter(|h| !known.iter().any(|k| k.id == h.id)).cloned().collect::<Vec<_>>());
                if lobby.seats.is_empty() && hosts.len() == 1 {
                    // The last gamepad is gone.
                    lobby.put(&Host::keyboard(), Some(first));
                    stand_in = true;
                }
                unsafe { rfq_pads_rows(hosts.len() as c_int) };
                shown = hosts;
                show = true;
            }
            let light = |id: u32| {
                if let Some(row) = shown.iter().position(|h| h.id == id) {
                    unsafe { rfq_pads_light(row as c_int) };
                }
            };
            for (id, source) in std::mem::take(&mut self.pressed) {
                light(id);
                // Its page says that OK is the way in, also for one more than there are places.
                if let Some(host) = shown.iter().find(|h| h.id == id && h.model.is_web() && source == Source::Button(Button::South) && lobby.seat(id).is_none()) {
                    lobby.put_anywhere(host);
                    show = true;
                }
            }
            let (mut what, mut row, mut value) = (0, 0, 0);
            while unsafe { rfq_pads_input(&mut what, &mut row, &mut value) } {
                let host = shown.get(row as usize).cloned();
                let seat = host.as_ref().and_then(|h| lobby.seat(h.id));
                show = true;
                match (what, host, seat) {
                    (0, ..) if is_netplay => {
                        done = !done || agreed.counting;
                        self.show_others(done);
                    }
                    (0, ..) => return Choice::Picked(lobby.plugged()),
                    (1, ..) => return Choice::Quit,
                    // They said that they are ready.
                    (2 | 3 | 4 | 5 | 7, ..) if done => {}
                    (2, Some(host), _) => {
                        stand_in = false;
                        lobby.put(&host, usize::try_from(value).ok());
                    }
                    (3, _, Some(at)) => lobby.set_type(lobby.seats[at].port, value as usize),
                    (4, _, Some(at)) => lobby.seats[at].mapping = (value as usize).min(lobby.seats[at].mappings.len() - 1),
                    (5, Some(host), Some(_)) => {
                        if let Some(choice) = self.customize(lobby, host.id) {
                            return choice;
                        }
                        self.open_table(&lobby.setup);
                        break;
                    }
                    (7, ..) => {
                        if let Some(tap) = lobby.tap_choices().get(value as usize) {
                            lobby.set_tap(*tap);
                        }
                    }
                    (6, ..) => {
                        light(KEYBOARD);
                        show = false;
                    }
                    _ => {}
                }
            }
            if show {
                let choices = lobby.tap_choices();
                let taps = choices.iter().map(|t| lobby.setup.taps[*t].name.as_str()).collect::<Vec<_>>().join("\n");
                let now = choices.iter().position(|t| *t == lobby.tap).unwrap_or(0);
                unsafe { rfq_pads_taps(c(&taps).as_ptr(), now as c_int) };
                shown.iter().enumerate().for_each(|(row, host)| self.show_row(lobby, row, host));
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    /// Lets a player change what their buttons do, in the desktop window. Some: something else came up.
    fn customize(&mut self, lobby: &mut Lobby, id: u32) -> Option<Devices> {
        self.mode = Mode::Menu;
        let result = self.run_customize(lobby, id);
        unsafe { rfq_capture_key(false) };
        self.mode = Mode::Pads;
        self.forget_presses();
        result
    }

    fn run_customize(&mut self, lobby: &mut Lobby, id: u32) -> Option<Devices> {
        let at = lobby.seat(id)?;
        let (host, port) = (lobby.seats[at].host.clone(), lobby.seats[at].port);
        let pad = lobby.pad(port).clone();
        let title = format!("{}\n{}", t!("Player {n}", n = port + 1), host.name);
        let mut layout = lobby.seats[at].mapping().layout.clone();
        let (mut line, mut problem) = (0, String::new());
        // Set while waiting for a button for the current line
        let mut waiting: Option<Instant> = None;
        // Does the new button go beside what there is, or in place of it?
        let mut add = false;
        let mut show = true;
        loop {
            if std::mem::take(&mut show) {
                let items = pad.targets.iter().map(|(target, name)| {
                    let (pictures, names) = pressed_with(host.model, &layout[*target]);
                    Item { name, value: if names.is_empty() { "-".into() } else { names }, glyphs: (Some(glyphs::emulated(&pad.system, *target, name)), pictures), ..Default::default() }
                }).collect();
                let warnings = shortcomings(&lobby.setup.system, host.model, &pad, &layout);
                let warnings = if warnings.is_empty() { String::new() } else { format!("\u{26a0} {}", warnings.join(" · ")) };
                self.show(&title, &warnings, &problem, items, Some(t!("Set…")));
                unsafe {
                    rfq_edits(true);
                    rfq_select(line as c_int);
                }
            }
            let events = self.poll();
            if events.quit {
                return Some(Choice::Quit);
            }
            if let Some(path) = events.open {
                return Some(Choice::Open(path));
            }
            // Unplugged meanwhile
            self.pads.host(id)?;
            if let Some(since) = waiting {
                let mine = std::mem::take(&mut self.pressed).into_iter().find(|p| p.0 == id).map(|p| p.1);
                let key = std::mem::take(&mut self.captured);
                let escape = key == ESCAPE || self.answer() == Some(Answer::Back);
                let new = mine.or((id == KEYBOARD && key != 0).then_some(Source::Key(key)));
                if new.is_none() && !escape && since.elapsed() < WAIT {
                    let left = WAIT.as_secs() - since.elapsed().as_secs();
                    let what = if id == KEYBOARD { t!("Press a key… {left}", left) } else { t!("Press a button… {left}", left) };
                    unsafe { rfq_waiting(c(&format!("{}\n{what}", pad.targets[line].1)).as_ptr()) };
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                }
                if let Some(new) = new.filter(|_| !escape) {
                    let target = pad.targets[line].0;
                    // It no longer does what it did before.
                    if !add {
                        layout[target].retain(|s| *s == new);
                    }
                    if !layout[target].contains(&new) {
                        layout.iter_mut().for_each(|sources| sources.retain(|s| *s != new));
                        layout[target].push(new);
                    }
                    problem = lobby.set_custom(at, Some(&layout)).err().unwrap_or_default();
                }
                unsafe { rfq_capture_key(false) };
                (self.mode, waiting, show) = (Mode::Menu, None, true);
                self.forget_presses();
                continue;
            }
            match self.answer() {
                Some(what @ (Answer::Line(n) | Answer::Add(n))) if n < pad.targets.len() => {
                    add = matches!(what, Answer::Add(_));
                    (line, waiting, self.captured) = (n, Some(Instant::now()), 0);
                    self.pressed.clear();
                    self.mode = Mode::Pads;
                    unsafe { rfq_capture_key(true) };
                }
                Some(Answer::Line(n)) if n == pad.targets.len() => {
                    problem = lobby.set_custom(at, None).err().unwrap_or_default();
                    let (all, best) = mappings(&lobby.setup.system, host.model, &pad, None);
                    layout = all[best].layout.clone();
                    (line, show) = (n, true);
                }
                Some(Answer::Clear(n)) if n < pad.targets.len() => {
                    layout[pad.targets[n].0].clear();
                    problem = lobby.set_custom(at, Some(&layout)).err().unwrap_or_default();
                    (line, show) = (n, true);
                }
                Some(Answer::Line(_) | Answer::Back) => return None,
                None | Some(Answer::Clear(_) | Answer::Add(_) | Answer::Text(_) | Answer::Turn(..) | Answer::Alt | Answer::Remove(_) | Answer::Reset(_) | Answer::Moved(..)) => {}
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}

impl Qt {
    /// Between two looks at something that takes a while: has the user had enough of it?
    fn is_enough(&mut self) -> bool {
        self.waiting = true;
        let quit = self.poll().quit;
        self.waiting = false;
        quit || self.answer() == Some(Answer::Back)
    }
}

impl Ui for Qt {
    fn loading(&mut self, name: &str) -> bool {
        if !std::mem::replace(&mut self.loading, true) {
            self.answers.clear();
            let title = t!("Loading {name}", name);
            match &mut self.menu {
                Some(menu) => menu.show(&Page { title: &title, progress: Some(0.0), ..Default::default() }),
                None => unsafe { rfq_progress(c(&title).as_ptr(), -1.0) },
            }
        }
        self.is_enough()
    }

    fn unpacking(&mut self, name: &str, part: f64) -> bool {
        let title = t!("Unpacking {name}", name);
        if !std::mem::replace(&mut self.loading, true) {
            self.answers.clear();
            if let Some(menu) = &mut self.menu {
                menu.show(&Page { title: &title, progress: Some(0.0), ..Default::default() });
            }
        }
        match &mut self.menu {
            Some(menu) => menu.progress(&format!("{title}: {:.0}%", part * 100.0), part * 100.0),
            None => unsafe { rfq_progress(c(&title).as_ptr(), part as _) },
        }
        self.is_enough()
    }

    fn sdl(&self) -> &Sdl {
        &self.sdl
    }

    fn choose_core(&mut self, dirs: &Dirs, question: Question) -> Choice<&'static CoreInfo> {
        (self.may_open, self.loading) = (true, false);
        let core = self.pick_core(dirs, &question.title, &question.text, question.problem, &question.failed, "", (&question.system, &question.rom));
        self.may_open = false;
        match (core, self.opened.take()) {
            (Some(core), _) => Choice::Picked(core),
            (None, Some(path)) => Choice::Open(path),
            (None, None) => Choice::Quit,
        }
    }

    fn bring_support(&mut self, dirs: &Dirs, core: &CoreInfo) -> Result<bool, String> {
        if !crate::cores::lacks_support(dirs, core.id) {
            return Ok(true);
        }
        let (progress, system, id) = (std::sync::Arc::new(crate::cores::Progress::default()), dirs.system.clone(), core.id);
        let shared = progress.clone();
        self.wait(&t!("Downloading {name}", name = t!("{name} system files", name = core.name)), &progress, move || crate::cores::download_support(&system, id, &shared)).transpose().map(|r| r.is_some())
    }

    fn bring_bios(&mut self, dirs: &Dirs, core: &CoreInfo, system: &str, rom: &Path) -> Result<(), String> {
        let mut asked = [crate::cores::bios(core.id, system, rom), crate::cores::useful_bios(core.id, system)].concat();
        if system == "3ds" {
            asked.extend::<[crate::cores::Bios; 2]>([&[(crate::unlock::KEY_FILE, "")], &[(crate::unlock::SEED_FILE, "")]]);
        }
        for file in crate::bios::wanted(dirs, &self.settings, &asked, system) {
            let copy = match crate::bios::copy_of(dirs, &file) {
                Some(copy) => copy,
                None => match self.bring(dirs, &file.path)? {
                    Some(copy) => copy,
                    None => break,
                },
            };
            crate::bios::place(dirs, &file, &copy)?;
        }
        Ok(())
    }

    fn ask_for_bios(&mut self, title: &str, text: &str, lines: &[&str], there: &dyn Fn() -> bool) -> Choice<usize> {
        let mut items: Vec<_> = lines.iter().map(|name| Item { name, ..Default::default() }).collect();
        if self.menu.is_none() {
            items.push(Item { name: t!("Open the folder"), ..Default::default() });
        }
        self.show(title, text, "", items, Some(t!("OK")));
        let mut looked = Instant::now();
        loop {
            let events = self.poll();
            if events.quit {
                return Choice::Quit;
            }
            if let Some(path) = events.open {
                return Choice::Open(path);
            }
            match self.answer() {
                Some(Answer::Line(n)) if n < lines.len() => return Choice::Picked(n),
                Some(Answer::Line(_)) => unsafe { rfq_open_bios_folder() },
                Some(Answer::Back) => return Choice::Quit,
                None | Some(Answer::Clear(_) | Answer::Add(_) | Answer::Text(_) | Answer::Turn(..) | Answer::Alt | Answer::Remove(_) | Answer::Reset(_) | Answer::Moved(..)) => {}
            }
            if looked.elapsed() > Duration::from_millis(500) {
                if there() {
                    return Choice::Picked(0);
                }
                looked = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn open_screen(&mut self, title: &str, system: &str, aspect: f32, hw: Option<&HwRender>) -> Result<(), String> {
        let (console, how) = (crate::dual::console(system), self.settings.dual_screen(system));
        // The window is to suit how its screens are placed.
        let aspect = console.and_then(|c| c.shape(how)).unwrap_or(aspect);
        let request = GlRequest::new(hw);
        let (api, major, minor) = match request.api {
            Api::Compatible => (0, 0, 0),
            Api::Core(major, minor) => (1, major, minor),
            Api::Es(major, minor) => (2, major, minor),
        };
        if !unsafe { rfq_view_open(c(title).as_ptr(), aspect, api, major as c_int, minor as c_int, request.debug, request.for_core) } {
            return Err(t!("cannot create an OpenGL context ({api})", api = format!("{:?}", request.api)));
        }
        self.title = title.into();
        match Video::new(Box::new(QtSurface), &request) {
            Ok(mut video) => {
                (video.dual, video.arrangement) = (console, how);
                self.shape = aspect;
                self.video = Some(video);
                self.start_with_shader(system);
            }
            Err(e) => {
                unsafe { rfq_view_close() };
                return Err(e);
            }
        }
        Ok(())
    }

    fn set_up_pads(&mut self, setup: &Setup) -> Choice<Plugged> {
        // It may have been changed since.
        mappings::load(&self.mappings);
        self.is_dual = crate::dual::console(&setup.system).is_some();
        let mut lobby = match self.lobby.take().filter(|_| setup.in_game) {
            // The setup is the same one, except for this.
            Some(mut before) => {
                before.setup.in_game = true;
                before
            }
            None => Lobby::new(setup.clone(), Layouts { path: self.layouts.clone() }),
        };
        // They may have been plugged in anew.
        for seat in &mut lobby.seats {
            if let Some(player) = self.pads.players.iter().find(|p| p.host.same_device(&seat.host)) {
                seat.host = player.host.clone();
            }
        }
        // The desktop window's page has no steps.
        if let Some(id) = self.primary.filter(|_| setup.in_game && self.menu.is_some()) {
            lobby.opened_by(id);
        }
        (self.mode, self.over_game) = (Mode::Pads, true);
        lobby.holds_out = seats::with(|_| ()).is_some();
        let choice = if self.menu.is_some() { self.run_lobby(&mut lobby) } else { self.run_table(&mut lobby) };
        lobby.holds_out = false;
        unsafe {
            rfq_capture_key(false);
            rfq_watch_keys(false);
        }
        lobby.seats.iter_mut().for_each(|s| s.edit = None);
        (self.mode, self.over_game) = (Mode::Menu, false);
        self.pads.players = lobby.players();
        self.send_keys();
        self.lobby = Some(lobby);
        // What was pressed for this is not for the game.
        self.swallow = true;
        if self.video.is_some() {
            unsafe { rfq_menu_close(c(&self.title).as_ptr()) };
        }
        choice
    }

    fn pause(&mut self, game: &mut dyn Game, place: Place) -> Choice<After> {
        (self.over_game, self.pausing, self.guide) = (true, true, false);
        // The desktop window's is for the mouse and the keyboard.
        if self.menu.is_some() {
            self.pads.hush(self.opener.take());
        }
        let choice = self.run_pause(game, place);
        self.end_beside();
        // What was pressed for this is not for the game.
        (self.over_game, self.pausing, self.guide, self.swallow) = (false, false, false, true);
        if let Some(menu) = &mut self.menu {
            menu.set_backdrop(None);
        }
        // The gamepad setup has a page of its own instead, but there is none in netplay. If the game went on with the menu still
        // there, the two would be drawn in turn on Android, and buttons would go to the menu.
        if matches!(choice, Choice::Picked(After::Resume | After::Reset)) || matches!(choice, Choice::Picked(After::Gamepads)) && crate::netplay::play::is_on() {
            unsafe { rfq_menu_close(c(&self.title).as_ptr()) };
        }
        choice
    }

    fn close_screen(&mut self) {
        (self.video, self.places) = (None, None);
        unsafe { rfq_view_close() };
    }

    fn screen(&mut self) -> &mut Video {
        self.video.as_mut().expect("no game is open")
    }

    fn poll(&mut self) -> Events {
        let closes = self.tend_netplay();
        if let Some(video) = self.video.as_ref().filter(|_| crate::netplay::play::goes_on()) {
            if let Err(e) = video.enter_core() {
                eprintln!("{e}");
            }
        }
        crate::netplay::play::meanwhile();
        seats::meanwhile();
        let changes = crate::settings::changes();
        if self.pause_by.1 != Some(changes) {
            self.pause_by = (self.settings.pause_by(), Some(changes));
            unsafe { rfq_set_pause_on_blur(self.pause_by.0.focus) };
        }
        let by = self.pause_by.0;
        let mut quit = false;
        self.tell_manuals();
        let mut guide = self.tend_web();
        self.guide |= guide.is_some();
        let mut pressed = Vec::new();
        while let Some(event) = self.sdl.poll() {
            quit |= event == Event::Quit;
            let Some((id, source)) = self.pads.event(&event) else { continue };
            self.used(id);
            if self.mode == Mode::Menu && self.scrolls(id, source) {
                continue;
            }
            if let Some(way) = self.pads.host(id).and_then(|h| action(h.model, source)).filter(|a| is_way(a) || is_page(a)) {
                self.held = Some(Held::new(Some((id, source)), way));
            }
            if source == Source::Button(Button::Guide) && by.guide && !self.from_steam && self.mode == Mode::Menu {
                (self.guide, guide) = (true, Some(id));
            }
            if by.grips && self.pads.grips(id, source) {
                (self.guide, guide) = (true, Some(id));
            }
            if self.mode != Mode::Menu {
                self.pressed.push((id, source));
            } else if let Some(host) = self.pads.host(id) {
                pressed.extend(action(host.model, source));
            }
        }
        let mut e = std::mem::MaybeUninit::uninit();
        let e: ZqEvents = self.with_dialogs(|| unsafe {
            rfq_poll(e.as_mut_ptr());
            e.assume_init()
        });
        self.closing |= quit || e.quit;
        self.keys = e.keys;
        if e.keys != 0 {
            self.used(KEYBOARD);
        }
        if e.captured != 0 {
            self.captured = e.captured;
        }
        for (folders, used) in [(e.add_folder, true), (e.remove_folder, false)] {
            if folders.is_null() {
                continue;
            }
            for folder in unsafe { CStr::from_ptr(folders) }.to_string_lossy().lines() {
                if let Err(e) = self.settings.set_folder(folder, used) {
                    unsafe { rfq_warn(c(&e).as_ptr()) };
                }
            }
            self.folders_changed = true;
            self.send_folders();
        }
        self.wants_server |= e.add_server;
        self.wants_netplay |= e.netplay;
        self.wants_other_mode |= e.big_picture;
        if let Some(what) = game_page::What::of(e.game_action).filter(|_| !e.game.is_null()) {
            self.wants_done = Some((what, OsStr::from_bytes(unsafe { CStr::from_ptr(e.game) }.to_bytes()).into()));
        }
        if e.cache >= 0.0 {
            if let Err(e) = self.settings.set_cache(e.cache).and_then(|_| self.settings.set_small_games(e.reserve, e.small)) {
                unsafe { rfq_warn(c(&e).as_ptr()) };
            }
        }
        if e.scan_at_start >= 0 {
            if let Err(e) = self.settings.set_scans_at_start(e.scan_at_start > 0) {
                unsafe { rfq_warn(c(&e).as_ptr()) };
            }
        }
        self.wants_rescan |= e.rescan;
        let mut input = self.pads.read(e.keys);
        let in_menu = self.video.is_none() || self.over_game;
        // The desktop window is for the mouse and the keyboard.
        if in_menu {
            self.run_menu(pressed);
        } else {
            self.held = None;
            #[cfg(target_os = "android")]
            self.show_touchpad();
        }
        let held = by.hold > 0 && self.pads.wants_menu(Duration::from_secs(by.hold.into())) && !self.swallow;
        let mut menu = match e.page {
            1 => Some(Place::Main),
            2 => Some(Place::Save),
            3 => Some(Place::Load),
            4 => Some(Place::Options(None)),
            5 => Some(Place::Shaders(ui::Shading::Main)),
            6 => Some(Place::Achievements),
            7 => Some(Place::Manual),
            8 => Some(Place::DualScreen),
            9 => Some(Place::Shaders(ui::Shading::Cable)),
            _ => None,
        };
        let covered = crate::gamescope::taken() && self.menu.is_some() && by.focus;
        let unplugged = self.pads.lost().is_some_and(|(left, gone)| by.unplug.pauses(left, gone));
        if menu.is_some() {
            self.opener = Some(KEYBOARD);
        }
        if !in_menu && (std::mem::take(&mut self.guide) || held || covered || unplugged) {
            menu = Some(Place::Main);
            self.opener = guide.or(self.pads.holder().filter(|_| held));
        } else if in_menu && !self.pausing {
            (menu, self.guide) = (None, false);
        }
        self.swallow = self.menu.is_some() && in_menu || self.swallow && (self.pads.any_button() || e.keys != 0);
        if self.swallow {
            input = Input::default();
        }
        self.uncover();
        if let Some(video) = &self.video {
            // The mouse belongs to whoever has the keyboard, and a finger to whoever has the buttons beside it, unless a gamepad does the aiming.
            let points = |p: &&crate::input::Player| !p.host.model.kind.is_mapped() && !p.host.model.is_web();
            let port = self.pads.players.iter().find(points).map_or(0, |p| p.port);
            if !self.pads.players.iter().any(|p| p.port == port && p.aims && !points(&p)) {
                add_qt_input(&mut input, port, &e, video);
            }
            // Someone with a page that shows the game touches it there.
            for player in self.pads.players.iter().filter(|p| p.host.model.is_web() && !in_menu) {
                if let Some(at) = self.web.stylus(player.host.id) {
                    let point = &mut input.points[player.port];
                    (point.at, point.left) = (Some(at), true);
                }
            }
        }
        Events {
            // Not only once: whoever is told may be deep inside of others.
            news: std::mem::take(&mut self.news), quit: self.closing || closes, retime: e.retime, reset: e.reset, gamepads: e.gamepads, menu, paused: e.paused, input,
            open: (!e.open.is_null()).then(|| OsStr::from_bytes(unsafe { CStr::from_ptr(e.open) }.to_bytes()).into()),
        }
    }

    fn show_paused(&mut self) -> Result<(), String> {
        // The last frame again, as the window may have been resized.
        let s = crate::core::state();
        let Some(video) = &mut self.video else { return Ok(()) };
        video.show(&Picture::of(&s, &s.frame, false), true)
    }
}

fn add_qt_input(input: &mut Input, port: usize, e: &ZqEvents, video: &Video) {
    let point = &mut input.points[port];
    point.at = e.mouse_inside.then(|| video.pointer(e.mouse_x as f32, e.mouse_y as f32)).flatten();
    point.left |= e.mouse_left;
    // On the second display, which may have one of the screens of a DS or 3DS game
    #[cfg(target_os = "android")]
    let second = crate::android::second_touch().map(|(x, y)| (x, y, true));
    #[cfg(not(target_os = "android"))]
    let second = {
        let (mut x, mut y, mut down) = (0, 0, false);
        unsafe { rfq_second_mouse(&mut x, &mut y, &mut down) }.then_some((x as f32, y as f32, down))
    };
    if let Some((at, down)) = second.and_then(|(x, y, down)| Some((video.second_pointer(x, y)?, down))) {
        (point.at, point.left) = (Some(at), down);
    }
    point.right |= e.mouse_right;
    point.moved = (e.moved_x.clamp(-0x7fff, 0x7fff) as i16, e.moved_y.clamp(-0x7fff, 0x7fff) as i16);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holding_a_direction() {
        let mut held = Held::new(None, Action::Down);
        let start = held.since;
        let due: Vec<u64> = (0..3000).filter(|ms| held.is_due(start + Duration::from_millis(*ms))).collect();
        assert!((375..=385).contains(&due[0]) && due[1] - due[0] == 110 && due[due.len() - 1] - due[due.len() - 2] == 45, "{due:?}");
        assert!(is_way(&Action::Left) && !is_way(&Action::Accept));
    }

    #[test]
    fn pages_on_gamepads() {
        let (buttons, triggers) = ([Button::LeftShoulder, Button::RightShoulder].map(Source::Button), [Axis::TriggerLeft, Axis::TriggerRight].map(|t| Source::Axis(t, false)));
        for kind in [Kind::Snes, Kind::Xbox360, Kind::Ps4, Kind::N64, Kind::SwitchPro] {
            assert_eq!(pages(kind.into()), Some(buttons), "{kind:?}");
        }
        for kind in [Kind::GameCube, Kind::Dreamcast, Kind::Xbox] {
            assert_eq!(pages(kind.into()), Some(triggers), "{kind:?}");
        }
        for kind in [Kind::Nes, Kind::Genesis, Kind::Keyboard] {
            assert_eq!(pages(kind.into()), None, "{kind:?}");
        }
        assert_eq!((action(Kind::Snes.into(), buttons[1]), action(Kind::Xbox360.into(), triggers[1])), (Some(Action::PageDown), None));
    }

    #[test]
    fn shift_on_gamepads() {
        assert_eq!(shift(Kind::Nes.into()), None);
        assert_eq!(shift(Kind::Snes.into()), Some(Source::Button(Button::LeftShoulder)));
        assert_eq!(shift(Kind::Xbox360.into()), Some(Source::Axis(Axis::TriggerLeft, false)));
        // Its Z is where others have that trigger.
        assert_eq!(shift(Kind::N64.into()), Some(Source::Button(Button::LeftShoulder)));
        assert_eq!(shift(Kind::Keyboard.into()), None);
    }
}
