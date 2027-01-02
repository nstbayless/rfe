//! Big picture mode's menus: pages of materia-ui, laid out and drawn by Blitz, a small HTML and
//! CSS engine. Everything seen and heard is materia-ui's own; the markup is what its React
//! components produce, and this does what their scripts would.
use crate::booklet::Booklet;
use crate::webpad::View;
use crate::look;
use crate::glyphs::{self, Glyph};
use crate::input::Bus;
use crate::sdl::{Effects, Sdl};
use crate::scheme::{self, Scheme};
use crate::stage::{Pressed, Stage};
use crate::touchpad;
use crate::video::Layer;
use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{qual_name, DocumentConfig, FontContext, LocalName, NodeId, QualName};
use blitz_html::HtmlDocument;
use blitz_traits::net::{NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

macro_rules! asset {
    ($name:literal) => {
        include_bytes!(concat!("../assets/materia-ui/", $name))
    };
}

struct Assets;

impl NetProvider for Assets {
    fn fetch(&self, _doc: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        let data = match request.url.path() {
            "/fonts/Reactor7.woff" => asset!("fonts/Reactor7.woff").to_vec(),
            "/fonts/silkscreen-700.woff2" => asset!("fonts/silkscreen-700.woff2").to_vec(),
            "/fonts/press-start-2p-400.woff2" => asset!("fonts/press-start-2p-400.woff2").to_vec(),
            "/fonts/promptfont.ttf" => glyphs::FONTS[0].to_vec(),
            "/fonts/kenney.ttf" => glyphs::FONTS[1].to_vec(),
            "/disconnected.png" => crate::webpad::disconnected(),
            path if path.starts_with(touchpad::PREVIEWS) => match touchpad::preview_file(&path[touchpad::PREVIEWS.len()..]) {
                Some(data) => data,
                None => return handler.error(url, "no such picture".into()),
            },
            path if path.starts_with(PICTURES) => match std::fs::read(picture_file(&path[PICTURES.len()..])) {
                Ok(data) => data,
                Err(e) => return handler.error(url, e.to_string()),
            },
            path => match path.split_once(";base64,") {
                Some((_, data)) if request.url.scheme() == "data" => from_base64(data),
                _ => return handler.error(url, "not part of materia-ui".into()),
            },
        };
        handler.bytes(url, data.into());
    }
}

const PICTURES: &str = "/picture/";

/// What a page calls a picture that is in a file
pub fn picture_address(file: &Path) -> String {
    let name: String = file.as_os_str().as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("{PICTURES}{name}")
}

fn picture_file(name: &str) -> PathBuf {
    let bytes = (0..name.len() / 2).filter_map(|i| u8::from_str_radix(name.get(i * 2..i * 2 + 2)?, 16).ok()).collect();
    OsString::from_vec(bytes).into()
}

fn from_base64(text: &str) -> Vec<u8> {
    let (mut out, mut bits, mut count) = (Vec::with_capacity(text.len() / 4 * 3), 0u32, 0);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        (bits, count) = (bits << 6 | value as u32, count + 6);
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

/// The background's colours for the gamepad setup
const NIGHT: Scheme = [[20.0, 20.0, 23.0], [0.0, 0.0, 0.0]];
/// It takes this long to get that dark.
const DUSK: Duration = Duration::from_millis(600);

#[derive(Default)]
struct Ground {
    pixels: Vec<u8>,
    grain: Vec<scheme::Grain>,
    size: (u32, u32),
    /// What `pixels` shows
    scheme: Option<Scheme>,
    /// Since when it gets dark
    dusk: Option<Instant>,
}

impl Ground {
    fn is_fading(&self) -> bool {
        self.dusk.is_none_or(|d| d.elapsed() < DUSK) || self.scheme != Some(NIGHT)
    }

    fn paint(&mut self, size: (u32, u32), usual: Scheme, dark: bool) -> &Vec<u8> {
        if self.size != size {
            (self.grain, self.scheme, self.size) = (scheme::noise(size), None, size);
            self.pixels.resize(self.grain.len() * 4, 0);
        }
        let wanted = if dark {
            let done = (self.dusk.get_or_insert_with(Instant::now).elapsed().as_secs_f64() / DUSK.as_secs_f64()).min(1.0);
            // As dark as behind the pages, from which this goes on
            let part = 1.0 - (1.0 - done).powi(2);
            [0, 1].map(|i| [0, 1, 2].map(|c| usual[i][c] * PAGE_LIGHT * (1.0 - part) + NIGHT[i][c] * part))
        } else {
            self.dusk = None;
            usual
        };
        if self.scheme != Some(wanted) {
            scheme::paint(&mut self.pixels, &self.grain, &wanted);
            self.scheme = Some(wanted);
        }
        &self.pixels
    }
}

/// How much of the background's light there is behind pages
const PAGE_LIGHT: f64 = 90.0 / 256.0;

pub struct Sounds {
    output: Effects,
    samples: [Vec<f32>; 5],
    /// One cartridge goes into another.
    bump: Vec<f32>,
}

#[derive(Clone, Copy)]
enum Sound {
    Cursor,
    Confirm,
    Cancel,
    Error,
    Save,
}

impl Sounds {
    pub fn load(sdl: &Sdl) -> Result<Sounds, String> {
        let samples = [
            decode(asset!("sounds/cursor.mp3"))?, decode(asset!("sounds/confirm.mp3"))?, decode(asset!("sounds/cancel.mp3"))?,
            decode(asset!("sounds/error.mp3"))?, decode(asset!("sounds/save.mp3"))?,
        ];
        Ok(Sounds { output: Effects::open(sdl, SOUND_RATE)?, samples, bump: decode(include_bytes!("../assets/sfx/fistbump.wav"))? })
    }

    fn play(&self, sound: Sound) {
        // materia-ui's default volume
        self.output.play(&self.samples[sound as usize], 0.38 * look::now().volume(sound as usize));
    }

    /// As loud as what confirms
    fn bump(&self) {
        self.output.play(&self.bump, 0.5 * look::now().volume(Sound::Confirm as usize));
    }

    /// Something was unlocked.
    pub fn chime(&self) {
        self.play(Sound::Save);
    }
}

/// That of all of materia-ui's sounds, which are mono too. Others are made so.
const SOUND_RATE: u32 = 44100;

fn decode(sound: &'static [u8]) -> Result<Vec<f32>, String> {
    use symphonia::core::{formats::{probe::Hint, TrackType}, io::MediaSourceStream};
    let source = MediaSourceStream::new(Box::new(std::io::Cursor::new(sound)), Default::default());
    let mut file = symphonia::default::get_probe().probe(&Hint::new(), source, Default::default(), Default::default()).map_err(|e| e.to_string())?;
    let format = file.default_track(TrackType::Audio).and_then(|t| t.codec_params.as_ref()).and_then(|p| p.audio()).cloned().ok_or("there is no sound in it")?;
    let rate = format.sample_rate.ok_or("no sample rate")?;
    let channels = format.channels.as_ref().map_or(1, |c| c.count()).max(1);
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(&format, &Default::default()).map_err(|e| e.to_string())?;
    let (mut out, mut part) = (Vec::new(), Vec::new());
    while let Some(packet) = file.next_packet().map_err(|e| e.to_string())? {
        decoder.decode(&packet).map_err(|e| e.to_string())?.copy_to_vec_interleaved(&mut part);
        out.extend(part.chunks(channels).map(|c| c.iter().sum::<f32>() / channels as f32));
    }
    Ok(if rate == SOUND_RATE { out } else { at_rate(&out, rate) })
}

/// The same at `SOUND_RATE`, straight from one sample to the next: for short effects that is enough
fn at_rate(samples: &[f32], rate: u32) -> Vec<f32> {
    let step = rate as f64 / SOUND_RATE as f64;
    (0..(samples.len() as f64 / step) as usize).map(|i| {
        let (at, part) = ((i as f64 * step) as usize, (i as f64 * step).fract() as f32);
        let of = |n: usize| samples.get(n).copied().unwrap_or(0.0);
        of(at) * (1.0 - part) + of(at + 1) * part
    }).collect()
}

#[derive(Default)]
pub struct Page<'a> {
    pub title: &'a str,
    pub subtitle: &'a str,
    pub text: &'a str,
    pub problem: &'a str,
    pub items: Vec<Item<'a>>,
    /// So many of them are not part of the list, but do something with it. They are above it, and stay
    /// there when it scrolls. Only with one column
    pub actions: usize,
    /// The same for the last ones, which are below it
    pub below: usize,
    /// Percent; shown instead of a list.
    pub progress: Option<f64>,
    /// It can go on in the background, which is what Back does then, called this. Alt cancels it: `Answer::Alt`.
    /// Only with `progress`
    pub background: Option<&'a str>,
    /// What it is for need not wait for its end: Accept does that, called this. `Answer::Line(0)`. Only with `progress`
    pub now: Option<&'a str>,
    /// Why it has to wait, instead
    pub not_now: Option<&'a str>,
    /// With room for a log below the progress
    pub log: bool,
    /// A line to type in, with a keyboard to do it on, instead of a list.
    pub keyboard: bool,
    /// What is in that line at first
    pub typed: Option<&'a str>,
    /// Lines beside each other; 0 is as good as 1.
    pub columns: usize,
    /// Left and right change the line's value.
    pub turns: bool,
    /// The lines are text or bytes as they are: more of them, smaller, and all characters equally wide
    pub mono: bool,
    /// The lines are volumes: changing one is heard by what it changes (`try_sound`), not by the menu's own
    /// sounds, and there is a button to hold for small steps.
    pub volumes: bool,
    /// Keeps to one side, to leave the game in sight.
    pub beside: bool,
    /// There is a picture before each line.
    pub pictures: bool,
    /// Beside the list is a larger one of the selected line, with its text `Item::aside`.
    pub aside: bool,
    /// Above the list, how large each of its lines is in relation to the others: a bar in their `colour`s
    pub shares: Vec<f64>,
    /// The lines can be put in another order, with the mouse or by picking one up with Alt: `Answer::Moved`
    pub movable: bool,
    /// What Alt does on a page with a list: `Answer::Alt`
    pub alt: Option<&'a str>,
    /// Who takes part in netplay, with their colours and how they are: boxes above the list
    pub players: Vec<(String, [u8; 3], String)>,
    /// Beside the players, on a page without a list
    pub cover: Option<&'a std::path::Path>,
    /// Going back once does nothing. What is done instead, if it is held: see `Menu::hold`
    pub leaves: Option<Leaves<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Leaves<'a> {
    Held(&'a str),
    /// A key, or Android's Back: these are not held, but pressed twice.
    Twice(&'a str),
}

impl Page<'_> {
    /// How many lines a list has room for
    fn visible(&self) -> usize {
        let headings = self.items.iter().filter(|i| !i.heading.is_empty()).count();
        if headings > 0 {
            // Each line may have a heading.
            let (rows, some) = if self.pictures { (11, 5) } else { (15, 7) };
            return if self.items.len() + headings <= rows { self.items.len() } else { some };
        }
        if self.items.iter().any(|i| !i.about.is_empty()) {
            return VISIBLE_SAID;
        }
        if self.mono { VISIBLE_SMALL } else if self.pictures { VISIBLE_PICTURES } else { VISIBLE }
    }
}

#[derive(Default)]
pub struct Item<'a> {
    pub name: &'a str,
    pub note: String,
    /// Shown at the right
    pub value: String,
    /// A red "!" after the name: something is to be done.
    pub mark: bool,
    /// In a green bubble after the name, unless it is 0
    pub count: usize,
    /// Erase/Delete/Alt2 removes it, or Alt: `Answer::Remove`
    pub removable: bool,
    /// Alt sets it back to what is usual, unless Alt does something else here: `Answer::Reset`
    pub resets: bool,
    /// It is only there to be read: it cannot be chosen.
    pub fixed: bool,
    /// It can be chosen, but left and right do nothing, on a page where they turn others.
    pub still: bool,
    /// It does not work here, and is shown so.
    pub grey: bool,
    /// Above it: what this and the next ones belong to
    pub heading: String,
    /// In a green bubble after the name
    pub tag: &'a str,
    /// Another hand stays at it.
    pub held: bool,
    /// About it, below its picture, on a page with `aside`
    pub aside: String,
    /// About it, in a box below the list that has a scroll bar if this is too long for it
    pub about: &'a str,
    /// Above that, in a box of its own
    pub facts: String,
    /// The same between them, and whether something is wrong
    pub boxed: Option<(String, bool)>,
    /// One of `look::COLOURS`, shown before the value
    pub swatch: Option<usize>,
    /// The colour of its part of the bar
    pub colour: Option<&'a str>,
    /// After the value: does it work?
    pub works: Option<bool>,
    /// Percent, for a slider before the value
    pub level: Option<u32>,
    /// Before the name, and before the value
    pub glyphs: (Option<Glyph>, Vec<Glyph>),
    /// A page has room for these before all names if there is one. It may come later: `Menu::set_picture`
    pub picture: Option<PathBuf>,
}

/// The gamepad setup. Everyone's part of it goes with `Stage::cells`.
pub struct PadsPage {
    pub stage: Stage,
    /// What is in each port, if anyone plays there
    pub ports: Vec<String>,
    pub players: Vec<PlayerPart>,
    /// As HTML
    pub help: String,
    /// The port that is not there yet needs no adapter.
    pub next_built_in: bool,
    /// The multitap that is used, and whether there are others
    pub tap: Option<(String, bool)>,
    /// In netplay: whose each of `Stage::far` is, and whether they are ready
    pub others: Vec<(String, bool)>,
    /// What this device waits for, or the seconds that are left
    pub waiting: Option<String>,
    /// Where the HTTP gamepad is found
    pub sign: Option<crate::webpad::Sign>,
}

#[derive(Default)]
pub struct PlayerPart {
    /// What left and right change at the moment, and whether there is anything else to choose
    pub choice: String,
    pub more: bool,
    pub ready: bool,
    /// Buttons and what they do now
    pub prompts: Vec<(Glyph, &'static str)>,
    /// The mapping, while it is being chosen
    pub mapping: Vec<(Vec<Glyph>, Glyph)>,
    /// Instead of it, the address of a picture of the buttons that will be on the touch screen
    pub preview: Option<String>,
    /// What is wrong with that mapping
    pub warnings: Vec<String>,
    /// Instead of it, while they change it
    pub edit: Option<EditPart>,
    /// While what they press only lights up: the button that ends this
    pub testing: Option<Glyph>,
}

pub struct EditPart {
    /// What they press, with its names, and what that does
    pub rows: Vec<(Vec<Glyph>, String, Glyph, String)>,
    pub line: usize,
    /// How many seconds are left to press something for this line
    pub waiting: Option<u64>,
}

/// From a key, a gamepad or the mouse (in pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    Hover(i32, i32),
    Click(i32, i32),
    /// The mouse button was let go.
    Release,
    /// Whatever else there is to do
    Alt,
    /// The same as Accept, unless there is something to be done with
    Done,
    /// Only matters to the keyboard.
    Type(char),
    /// To where another letter begins, on the home screen
    PageUp,
    PageDown,
    /// Erase/Delete/Alt2: deletes, on the keyboard too; opens the search on the home screen
    Erase,
}

/// Does the system have a keyboard for the screen, which Alt opens?
pub const HAS_BOARD: bool = cfg!(target_os = "android");

const KEYS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl-", "zxcvbnm_./"];
/// The same places, for all else that a password or an address may have
const SYMBOLS: [&str; 4] = [":/~.-_@#%&", "!?+=*$^|\\ ", "()[]{}<>\"'", ",;`\u{e4}\u{f6}\u{fc}\u{df}\u{e9}\u{e8}\u{f1}"];
/// The keyboard's last row.
const SPECIAL: [&str; 5] = [mark!("Shift"), mark!("Symbols"), mark!("Space"), mark!("Delete"), mark!("Done")];

#[derive(Default)]
struct Keyboard {
    text: String,
    shift: bool,
    /// A gamepad's button for that is held.
    held: bool,
    symbols: bool,
    /// The last thing used was a keyboard, so its Enter means "done", not the selected key: see also `Menu::typist`.
    typing: bool,
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Line(usize),
    /// Left (false) or right on a line, on a page with `turns`
    Turn(usize, bool),
    Back,
    /// These two are for changing buttons, in the desktop window.
    Clear(usize),
    Add(usize),
    /// From the keyboard.
    Text(String),
    /// On a page with `alt`
    Alt,
    /// The Alt button, on a line that is `removable`
    Remove(usize),
    /// The same, on one that `resets`
    Reset(usize),
    /// On a page that is `movable`: this line goes there. The page is to be shown anew.
    Moved(usize, usize),
}

pub struct Menu {
    doc: HtmlDocument,
    /// Kept, as looking for the system's fonts takes a while.
    fonts: FontContext,
    renderer: VelloCpuImageRenderer,
    pixels: Vec<u8>,
    size: (u32, u32),
    lines: Vec<(NodeId, String)>,
    /// How many of them fit
    visible: usize,
    /// The parts of the bar above them
    shares: Vec<NodeId>,
    bar: Bar,
    selected: usize,
    /// With the lines that each is for: from, to
    headings: Vec<(NodeId, (usize, usize))>,
    /// On a page with `aside`: the picture beside the list for each line, and the text
    asides: Vec<(Option<PathBuf>, String)>,
    /// See `Page::leaves`.
    leaves: bool,
    /// What `hold` was last told
    ring: f64,
    keyboard: Option<Keyboard>,
    /// The user has a real keyboard in front of them, which does not move the hand among the letters.
    typist: bool,
    /// How many of the lines are above the list
    actions: usize,
    /// How many are below it
    below: usize,
    /// How much larger the page is than others
    zoom: f32,
    columns: usize,
    turns: bool,
    volumes: bool,
    toast: Option<(Sprite, Instant)>,
    alt: bool,
    now: bool,
    movable: bool,
    /// The selected line goes along with up and down.
    held: bool,
    /// The line that the mouse button is down on, and whether that has moved
    dragged: Option<(usize, bool)>,
    /// The first line that is seen of a long list
    first: usize,
    /// Which lines are
    removable: Vec<bool>,
    resets: Vec<bool>,
    /// See `Item::fixed`
    fixed: Vec<bool>,
    still: Vec<bool>,
    /// The game, behind the menu: RGBA, and its size
    backdrop: Option<(Vec<u8>, (u32, u32))>,
    /// The backdrop is a paused game: how that looks behind the pages, once it was needed. A page
    /// `beside` it shows it as it is.
    paused: Option<Option<Vec<u8>>>,
    /// Noise in the user's colours, or for the gamepad setup in dark ones: behind all that has no `backdrop`
    ground: Ground,
    /// The background's colours. None: the usual ones
    colours: Option<Scheme>,
    beside: bool,
    /// See `draw_over`: the page with the hand at each of its places, with an id, and which was handed out last
    sheets: [Option<(u64, Arc<Vec<u8>>)>; 2],
    sheet: Option<usize>,
    /// While the gamepad setup is shown
    pads: Option<PadsPage>,
    /// How far the players' mappings in it are scrolled, by their gamepads
    rolls: HashMap<u32, Roll>,
    rolled: Instant,
    /// The page's text, if there is more than fits
    text: Option<Roll>,
    /// `Item::about`, `facts` and `boxed` of each line, if any has them, and how high their window is
    abouts: Vec<(String, String, Option<(String, bool)>)>,
    about_height: f64,
    /// Where the finger or the mouse is that moves the text
    pulled: Option<i32>,
    prompts: Prompts,
    /// Where the next letter goes is seen, and since when it blinks
    caret: bool,
    blinking: Instant,
    drawn: Option<Instant>,
    /// For a booklet: what it lies on, and the prompts over it
    desk: Vec<u8>,
    over: Vec<u8>,
    /// `open_view` said something that belongs over the pictures.
    captioned: bool,
    started: Instant,
    sounds: Option<Sounds>,
}

/// A progress bar's way to where it should be: most of it fast, the rest slowly but surely
pub fn towards(now: f64, to: f64, seconds: f64) -> f64 {
    // Left after a second, and what is added in one
    const LEFT: f64 = 0.03;
    const STEADY: f64 = 0.01;
    let rest = (to - now) * LEFT.powf(seconds);
    let steady = STEADY * seconds;
    if rest.abs() <= steady { to } else { to - rest + steady.copysign(rest) }
}

/// Where a progress bar is. It starts at the first place that it is given.
#[derive(Default)]
pub struct Bar(Option<(f64, Instant)>);

impl Bar {
    pub fn at(&mut self, part: f64) -> f64 {
        let part = self.0.map_or(part, |(now, then)| towards(now, part, then.elapsed().as_secs_f64()));
        self.0 = Some((part, Instant::now()));
        part
    }
}

/// The hand moves this often.
const STEP: Duration = Duration::from_millis(200);
/// It is at each of its two places this long: half of `mako-cursor-bob` in menu.css.
const BOB: Duration = Duration::from_millis(400);
/// The place for the next letter is seen this long, and then not.
const BLINK: Duration = Duration::from_millis(500);
/// Longer lists scroll.
const VISIBLE: usize = 11;
/// The same on a page with `pictures`
const VISIBLE_PICTURES: usize = 8;
/// The same if something is said of them below
const VISIBLE_SAID: usize = 6;
/// The same on a page with `mono`
const VISIBLE_SMALL: usize = 20;
/// So many lines of a log are seen (its height is in menu.css).
pub const LOG: usize = 18;
/// A list that is held scrolls evenly after this long, so many of the style sheet's pixels a second.
const ROLL_AFTER: Duration = Duration::from_millis(220);
const ROLL_SPEED: f64 = 330.0;
/// So many lines of a mapping are seen.
const MAPPING_LINES: usize = 5;
/// How high one is, as in the style sheet
const ROW: usize = 30;
/// How many of them the large window has room for
const LARGE_LINES: usize = 17;

/// Fewer with warnings above, or they would cover the gamepad's name. `wide`: how many times the
/// `unit` a player has.
fn mapping_lines(warnings: &[String], wide: f64) -> usize {
    // About, in the style sheet's pixels, of which the screen is 800 high
    let letters = ((wide * 800.0 - 66.0) / 5.5).max(10.0);
    let lines: f64 = (warnings.join(" · ").chars().count() as f64 / letters).ceil();
    let height = if warnings.is_empty() { 0.0 } else { lines * 17.5 + 18.0 };
    MAPPING_LINES.saturating_sub((height / 30.0).round() as usize).max(2)
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

/// The buttons of what the player used last
#[derive(Clone, Debug, PartialEq)]
pub struct Prompts {
    pub accept: Glyph,
    pub back: Glyph,
    /// Erase/Delete/Alt2
    pub erase: Glyph,
    pub alt: Glyph,
    /// To hold for small steps
    pub fine: Glyph,
    /// None on a keyboard: its Enter is that when something is typed
    pub done: Option<Glyph>,
    /// To hold for capital letters, on gamepads that have something for it
    pub shift: Option<Glyph>,
    /// What scrolls a long text: one after the other is held and used with it
    pub scroll: Vec<Glyph>,
}

impl Default for Prompts {
    fn default() -> Prompts {
        let key = |name: &str| Glyph::Framed(name.into());
        Prompts { accept: key("Enter"), back: key("Esc"), erase: key("Backspace"), alt: key("S"), fine: key("Alt"), done: None, shift: None, scroll: vec![key("Alt"), key("\u{2195}")] }
    }
}

impl Prompts {
    /// By their ids on a page
    fn all(&self) -> [(&'static str, Option<&Glyph>); 9] {
        [
            ("accept", Some(&self.accept)), ("back", Some(&self.back)), ("erase", Some(&self.erase)), ("alt", Some(&self.alt)), ("fine", Some(&self.fine)),
            ("done-button", self.done.as_ref()), ("shift", self.shift.as_ref()),
            ("scroll", self.scroll.first()), ("scroll-with", self.scroll.get(1)),
        ]
    }
}

/// How a button is shown: the class, and what is in it
fn shown(glyph: &Glyph) -> (&'static str, String) {
    match glyph {
        Glyph::Icon(c) => ("glyph", c.to_string()),
        Glyph::Framed(text) => ("framed", text.clone()),
        Glyph::Word(text) => ("word", text.clone()),
        Glyph::Small(c) => ("glyph small", c.to_string()),
        Glyph::Yellow(c) => ("glyph yellow", c.to_string()),
    }
}

/// One of the badges at the foot of a page. Which buttons are on it is said by `Menu::update_prompts`.
fn badge(buttons: &[&str], what: &str) -> String {
    let id = buttons[0];
    let buttons: String = buttons.iter().map(|b| format!(r#"<span id="{b}" class="framed">-</span> "#)).collect();
    format!(r#"<span class="mako-badge" id="{id}-badge">{buttons}<span id="{id}-what">{what}</span></span>"#)
}

fn way_back(p: &Page, back: &str) -> String {
    match p.leaves {
        None => badge(&["back"], back),
        Some(Leaves::Twice(what)) => badge(&["back"], what),
        Some(Leaves::Held(what)) => format!(r#"<span class="mako-badge" id="back-badge"><span class="hold" id="hold" style="background: {}"><span class="hole"></span><span id="back" class="framed">-</span></span> {what}</span>"#, ring(0.0)),
    }
}

/// Somebody who takes part in netplay, and how they are
pub fn player_box(name: &str, [r, g, b]: [u8; 3], state: &str) -> String {
    let state = if state.is_empty() { String::new() } else { format!(r#" <span class="state">{}</span>"#, escape(state)) };
    format!(r#"<div class="player" style="border-color: rgb({r}, {g}, {b})">{}{state}</div>"#, escape(name))
}

/// `scale`: the font is to be sharp with that.
fn markup(p: &Page, scale: Option<f32>) -> String {
    let (title, subtitle, text, problem) = (escape(p.title), escape(p.subtitle), escape(p.text), escape(p.problem));
    // Of the lines, only one text has the scroll bar: the page's own is short then.
    let longest = p.items.iter().map(|i| i.about).max_by_key(|a| a.len()).unwrap_or_default();
    let roll = |text: &str| format!(r#"<div class="rows" id="text-box"><div class="roll" id="text">{text}</div><div class="bar" id="text-bar" style="display: none"></div><div class="thumb" id="text-thumb" style="display: none"></div></div>"#);
    let mut out = String::new();
    if let Some(done) = p.progress {
        out += &format!(
            r#"<div class="mako-window"><div class="mako-gauge"><span id="status">{title}</span><div class="mako-gauge-track--boxed"><div id="done" class="mako-gauge-fill--limit" style="width: {done:.1}%"></div></div></div></div>"#
        );
    } else {
        out += &format!(r#"<div class="mako-window"><div>{title}</div><div class="mako-label--regular">{subtitle}</div>"#);
        if !text.is_empty() {
            out += r#"<div class="mako-separator" data-orientation="horizontal"></div>"#;
            out += &if longest.is_empty() { roll(&text) } else { format!("<div>{text}</div>") };
        }
        out += "</div>";
    }
    let beside = p.cover.filter(|_| p.items.is_empty() && !p.keyboard);
    if beside.is_some() {
        out += r#"<div class="two"><div class="left">"#;
    }
    if !p.players.is_empty() {
        out += &format!(r#"<div class="players">{}</div>"#, p.players.iter().map(|(name, colour, state)| player_box(name, *colour, state)).collect::<String>());
    }
    if !problem.is_empty() {
        out += &format!(
            r#"<div class="mako-window mako-alert mako-alert--warning"><h5 class="mako-alert-title">{}</h5><p class="mako-alert-description">{problem}</p></div>"#, t!("Error")
        );
    }
    if p.keyboard {
        out += r#"<div class="mako-window"><div class="mako-input"><span id="field">-</span><span id="caret"></span></div></div><div class="mako-window">"#;
        out += &format!(r#"<div class="mako-list mako-list--grid" style="--mako-cols: {}">"#, KEYS[0].len());
        for (i, key) in KEYS.iter().flat_map(|row| row.chars()).enumerate() {
            out += &format!(r#"<div class="mako-list-item"><span id="key{i}">{key}</span></div>"#);
        }
        out += &format!(r#"</div><div class="mako-separator" data-orientation="horizontal"></div><div class="mako-list mako-list--grid" style="--mako-cols: {}">"#, SPECIAL.len());
        for key in SPECIAL {
            out += &format!(r#"<div class="mako-list-item"><span id="{key}">{}</span></div>"#, crate::text::of(key));
        }
        out += &format!("</div></div><footer>{}{}{}{}{}{}</footer>", badge(&["accept"], t!("press")), badge(&["shift"], t!("shift")), badge(&["erase"], t!("delete")), if HAS_BOARD { badge(&["alt"], t!("keyboard")) } else { String::new() }, badge(&["done-button"], t!("done")), badge(&["back"], t!("cancel")));
    } else if !p.items.is_empty() {
        if !p.shares.is_empty() {
            let all = p.shares.iter().sum::<f64>().max(1e-9);
            let parts: String = p.shares.iter().zip(&p.items).map(|(share, item)| {
                // Small ones can be seen, too.
                let there = if *share > 0.0 { "" } else { "; display: none" };
                format!(r#"<div class="share" style="flex: {:.4} 0 5px; background: {}{there}"></div>"#, share / all * 1000.0, item.colour.unwrap_or("#888"))
            }).collect();
            out += &format!(r#"<div class="mako-window"><div class="shares">{parts}</div></div>"#);
        }
        // Only the part that scrolls has a bar beside it.
        let scrolls = p.columns < 2 && p.items.len() > p.visible();
        if p.aside {
            out += r#"<div class="two"><div class="left">"#;
        }
        let start = if scrolls { r#"<div class="rows scrolls"><div class="mako-list">"# } else { r#"<div class="mako-list">"# };
        out += &match p.columns {
            0 | 1 if p.actions > 0 => r#"<div class="mako-window"><div class="mako-list actions">"#.to_string(),
            0 | 1 => format!(r#"<div class="mako-window">{start}"#),
            n => format!(r#"<div class="mako-window"><div class="mako-list mako-list--grid" style="--mako-cols: {n}">"#),
        };
        let bar = if scrolls { r#"<div class="bar"></div><div class="thumb" id="thumb"></div></div>"# } else { "" };
        for (i, item) in p.items.iter().enumerate() {
            if p.below > 0 && i == p.items.len() - p.below {
                out += &format!(r#"</div>{bar}<div class="mako-separator" data-orientation="horizontal"></div><div class="mako-list actions below">"#);
            } else if i > 0 && i == p.actions {
                out += r#"</div><div class="mako-separator" data-orientation="horizontal"></div>"#;
                out += start;
            }
            if !item.heading.is_empty() {
                out += &format!(r#"<div class="group">{}</div>"#, escape(&item.heading));
            }
            let before = item.colour.map(|c| format!(r#"<span class="key" style="background: {c}"></span>"#)).unwrap_or_default();
            let picture = if p.pictures { format!(r#"<img id="picture{i}" src="{}">"#, item.picture.as_deref().map(picture_address).unwrap_or_default()) } else { String::new() };
            let before = before + &picture + &item.glyphs.0.as_ref().map(glyph).unwrap_or_default();
            let after: String = item.glyphs.1.iter().map(glyph).collect();
            let mut mark = if item.mark { r#"<span class="mark">!</span>"#.to_string() } else { String::new() };
            if item.count > 0 {
                mark += &count(item.count);
            }
            if !item.tag.is_empty() {
                mark += &format!(r#"<span class="tag">{}</span>"#, escape(item.tag));
            }
            let swatch = item.swatch.map(|c| format!(r#"<span class="swatch" style="background: {}"></span>"#, look::gradient(c))).unwrap_or_default();
            let slider = item.level.map(|l| format!(r#"<span class="slider"><span class="level" style="width: {}%"></span></span>"#, l.min(100))).unwrap_or_default();
            let value = match item.value.as_str() {
                "" => String::new(),
                value if p.turns && !item.fixed && !item.still && value != "..." => format!(r#"<span class="value turns">&lt; {slider}<span id="value{i}" class="{}">{}</span> &gt;</span>"#, if item.level.is_some() && value.ends_with('%') { "percent" } else { "" }, escape(value)),
                value => format!(r#"<span class="value">{after} {}</span>"#, escape(value)),
            };
            let value = match item.works {
                Some(true) => value.replacen("</span>", &format!(r#" <span class="works">{}</span></span>"#, t!("OK")), 1),
                Some(false) => value.replacen("</span>", r#" <span class="works not"><img src="/disconnected.png"></span></span>"#, 1),
                None => value,
            };
            let grey = if item.grey { " data-disabled" } else { "" }.to_string() + if item.held { " data-selected" } else { "" };
            out += &format!(r#"<div class="mako-list-item"{grey}>{before}<span>{}</span>{mark}{swatch}{value}</div>"#, escape(item.name));
        }
        out += "</div>";
        if p.below == 0 {
            out += bar;
        }
        out += "</div>";
        if p.aside {
            out += r#"</div><div class="right"><div class="mako-window"><img id="aside" src=""><div id="aside-text">-</div></div></div></div>"#;
        }
        if !longest.is_empty() {
            out += &format!(r#"<div class="mako-window" id="about"><div id="facts">-</div><div id="boxed">-</div>{}</div>"#, roll(&escape(longest)));
        }
        if p.items.iter().any(|i| !i.note.is_empty()) {
            out += r#"<div class="mako-window mako-window--compact" id="note">-</div>"#;
        }
        let fine = if p.volumes { badge(&["fine"], t!("hold: fine steps")) } else { String::new() };
        let remove = if p.items.iter().any(|i| i.removable) { format!(r#"<span id="remove">{}</span>"#, badge(&["erase"], t!("delete"))) } else { String::new() };
        let reset = if p.items.iter().any(|i| i.resets) && p.alt.is_none() && !p.movable { format!(r#"<span id="reset">{}</span>"#, badge(&["alt"], t!("reset"))) } else { String::new() };
        let alt = p.alt.or(p.movable.then(|| t!("move"))).map(|what| badge(&["alt"], what)).unwrap_or_default();
        out += &format!(r#"<footer><span id="choose">{}</span>{fine}{alt}{remove}{reset}{}</footer>"#, badge(&["accept"], if p.movable { t!("toggle") } else { t!("choose") }), way_back(p, t!("back")));
    } else {
        let (alt, back) = match p.background {
            Some(what) => (badge(&["alt"], t!("cancel")), what),
            None if p.progress.is_none() => (String::new(), t!("back")),
            None => (String::new(), t!("cancel")),
        };
        if p.log {
            out += r#"<div class="mako-window"><div id="log">-</div></div>"#;
        }
        let not_now = p.not_now.map(|why| format!(r#"<span class="not-now">{}</span>"#, escape(why))).unwrap_or_default();
        let now = p.now.map_or_else(String::new, |what| badge(&["accept"], what));
        // Why there is no such button is said after the others.
        out += &format!("<footer>{now}{alt}{}{}</footer>", way_back(p, back), if p.now.is_none() { &not_now } else { "" });
        if let Some(cover) = beside {
            out += &format!(r#"</div><div class="right"><div class="mako-window"><img id="aside" class="cover" src="{}"></div></div></div>"#, picture_address(cover));
        }
    }
    if !text.is_empty() || !longest.is_empty() {
        out = out.replace("<footer>", &format!(r#"<footer><span id="scrolls" style="display: none"><span class="mako-badge"><span id="scroll" class="framed">-</span><span id="scroll-with-badge"> <span id="scroll-with" class="framed">-</span></span> {}</span></span>"#, t!("scroll")));
    }
    let class = if p.beside { "beside" } else if p.mono { "mono" } else if p.pictures { "pictures" } else { "" };
    document(&format!(r#"<main class="{class}">{out}</main>"#), "background: transparent", scale)
}

/// How many of something are on
pub fn count(n: usize) -> String {
    format!(r#"<span class="count">{n}</span>"#)
}

/// `scale`: the font is to be sharp with that.
fn document(body: &str, style: &str, scale: Option<f32>) -> String {
    // Of the last ones: working them out takes a moment, and there are few.
    thread_local!(static SHARP: RefCell<Vec<(u32, String, String)>> = const { RefCell::new(Vec::new()) });
    let sheets = (include_str!("../assets/materia-ui/mako.css"), include_str!("menu.css"));
    let sheets = scale.map_or_else(|| (sheets.0.to_string(), sheets.1.to_string()), |scale| SHARP.with_borrow_mut(|all| {
        if let Some((_, mako, own)) = all.iter().find(|a| a.0 == scale.to_bits()) {
            return (mako.clone(), own.clone());
        }
        let (mako, own) = (sharpened_all(sheets.0, scale), sharpened_all(sheets.1, scale));
        all.truncate(7);
        all.insert(0, (scale.to_bits(), mako.clone(), own.clone()));
        (mako, own)
    }));
    format!(
        r#"<!doctype html><html><head><style>{}</style><style>{}</style><style>{}</style></head><body class="mako-root{}" style="{style}">{body}</body></html>"#,
        sheets.0, sheets.1, look::now().css(), if is_small() { " near" } else { "" },
    )
}

pub fn glyph(glyph: &Glyph) -> String {
    let (class, text) = shown(glyph);
    format!(r#"<span class="{class}">{}</span>"#, escape(&text))
}

/// One that has to be held, with a ring for how long it has been: see `Menu::hold`
pub fn held_glyph(what: &Glyph) -> String {
    held_by(what, "")
}

/// `who`: whose it is, if there are several
fn held_by(what: &Glyph, who: &str) -> String {
    format!(r#"<span class="hold" id="hold{who}" style="background: {}"><span class="hole"></span>{}</span>"#, ring(0.0), glyph(what))
}

fn ring(part: f64) -> String {
    let degrees = part.clamp(0.0, 1.0) * 360.0;
    format!("conic-gradient(#fff 0deg {degrees:.1}deg, #444 {degrees:.1}deg 360deg)")
}

/// What is on the keyboard at this place. None: it is further down.
fn key_at(i: usize, shift: bool, symbols: bool) -> Option<char> {
    let key = if symbols { SYMBOLS } else { KEYS }.iter().flat_map(|row| row.chars()).nth(i)?;
    Some(if shift { key.to_uppercase().next().unwrap_or(key) } else { key })
}

/// A list that moves smoothly, in the style sheet's pixels
struct Roll {
    at: f64,
    /// Where it is going
    to: f64,
    most: f64,
    /// How much of it is seen
    seen: f64,
    /// Held upwards (-1), downwards (1) or not at all, and since when
    way: f64,
    since: Instant,
    /// How fast it goes while it is held
    speed: f64,
}

impl Roll {
    fn new() -> Roll {
        Roll { at: 0.0, to: 0.0, most: 0.0, seen: 1.0, way: 0.0, since: Instant::now(), speed: ROLL_SPEED }
    }

    fn hold(&mut self, way: f64, now: Instant) {
        if way == self.way {
            return;
        }
        if way != 0.0 {
            // One line at once
            self.to = ((self.to / ROW as f64).round() + way) * ROW as f64;
        } else if now - self.since > ROLL_AFTER {
            // On to where a line begins
            let lines = self.to / ROW as f64;
            self.to = if self.way > 0.0 { lines.ceil() } else { lines.floor() } * ROW as f64;
        }
        self.to = self.to.clamp(0.0, self.most);
        (self.way, self.since) = (way, now);
    }

    /// Has it moved?
    fn go_on(&mut self, seconds: f64, now: Instant) -> bool {
        if self.way != 0.0 && now - self.since > ROLL_AFTER {
            self.to += self.way * self.speed * seconds;
        }
        self.to = self.to.clamp(0.0, self.most);
        let before = self.at;
        self.at = self.to + (self.at - self.to) * (-seconds / 0.06).exp();
        if (self.at - self.to).abs() < 0.3 {
            self.at = self.to;
        }
        self.at != before
    }
}

/// Some of `count` rows, with a scroll bar if that is not all
fn scrolling(rows: &str, first: usize, shown: usize, count: usize) -> String {
    if shown >= count {
        return format!(r#"<div class="rows">{rows}</div>"#);
    }
    let part = |n: usize| (n * ROW * shown) as f64 / count as f64;
    let (top, height) = (part(first), part(shown));
    format!(r#"<div class="rows scrolls">{rows}<div class="bar"></div><div class="thumb" style="top: {top:.1}px; height: {height:.1}px"></div></div>"#)
}

/// All of them, of which `shown` are seen at once: `Menu::go_on_rolling` moves them.
fn rolling(rows: &str, id: u32, at: f64, shown: usize, count: usize) -> String {
    if shown >= count {
        return format!(r#"<div class="rows">{rows}</div>"#);
    }
    let height = (shown * ROW) as f64;
    let part = height / (count * ROW) as f64;
    format!(
        r#"<div class="rows scrolls" style="height: {height}px; overflow: hidden"><div class="roll" id="roll{id}" style="top: {:.1}px">{rows}</div><div class="bar"></div><div class="thumb" id="thumb{id}" style="top: {:.1}px; height: {:.1}px"></div></div>"#,
        -at, at * part, height * part
    )
}

/// About how wide one is in a mapping, with what is between them, in the style sheet's pixels
fn glyph_width(glyph: &Glyph) -> f64 {
    match glyph {
        Glyph::Icon(_) => 27.0,
        Glyph::Small(_) | Glyph::Yellow(_) => 22.0,
        Glyph::Framed(text) | Glyph::Word(text) => 20.0 + 9.0 * text.chars().count() as f64,
    }
}

/// As many as there is room for, but always one
fn fitting(glyphs: &[Glyph], room: f64) -> String {
    const MORE: f64 = 16.0;
    let widths = |n: usize| glyphs[..n].iter().map(glyph_width).sum::<f64>();
    let count = glyphs.len();
    if count < 2 || widths(count) <= room {
        return glyphs.iter().map(glyph).collect();
    }
    let shown = (1..count).rev().find(|n| widths(*n) + MORE <= room).unwrap_or(1);
    glyphs[..shown].iter().map(glyph).collect::<String>() + "…"
}

/// What the two columns of a mapping are
fn columns() -> String {
    format!(r#"<div class="columns"><span>{}</span><span class="way"><span class="tip">◀</span><span class="line-of-it"></span></span><span>{}</span></div>"#, t!("Emulated"), t!("Physical"))
}

/// A player changes what their buttons do. With few players there is `large`: room for words.
fn edit_rows(edit: &EditPart, shown: usize, large: bool, room: f64) -> String {
    let words = |text: &str| 12.0 * text.chars().count() as f64;
    let count = edit.rows.len() + 1;
    let first = edit.line.saturating_sub(shown / 2).min(count.saturating_sub(shown));
    let rows: String = (first..count.min(first + shown)).map(|i| {
        let class = if i == edit.line { "line selected" } else { "line" };
        let Some((sources, names, target, name)) = edit.rows.get(i) else {
            return format!(r#"<div class="{class}"><span class="words">{}</span></div>"#, t!("Restore defaults"));
        };
        let from = match edit.waiting.filter(|_| i == edit.line) {
            Some(left) => t!("press… {left}", left),
            None if sources.is_empty() => "-".into(),
            None => {
                let room = room - glyph_width(target) - if large { words(name) } else { 0.0 };
                let all = words(names) + sources.iter().map(glyph_width).sum::<f64>();
                // The words first, so that the pictures line up at the edge
                (if large && all <= room { format!("{} ", escape(names)) } else { String::new() }) + &fitting(sources, room)
            }
        };
        let to = if large && !matches!(target, Glyph::Framed(_) | Glyph::Word(_)) { format!("{} {}", glyph(target), escape(name)) } else { glyph(target) };
        format!(r#"<div class="{class}"><span>{to}</span><span>{from}</span></div>"#)
    }).collect();
    scrolling(&rows, first, shown, count)
}

/// What goes on top of the drawing of the gamepad setup.
fn pads_markup(page: &PadsPage, size: (u32, u32), rolls: &mut HashMap<u32, Roll>) -> String {
    let stage = &page.stage;
    let wide = size.0 as f64 / unit(size);
    let place = |(left, width): (f64, f64)| format!("left: {:.3}%; width: {:.3}%", left * 100.0, width * 100.0);
    // On top of all else
    let mut large = String::new();
    let mut out = String::new();
    for (port, name) in page.ports.iter().enumerate() {
        let place = place(stage.column(port, size));
        out += &format!(r#"<div class="type" style="{place}">{}</div>"#, escape(name));
        // It is there unseen where somebody is, as it fades: `place_pads`
        let (class, what) = if stage.is_next(port) { ("join next", if page.next_built_in { t!("JOIN") } else { t!("MULTITAP") }) } else { ("join", t!("JOIN")) };
        out += &format!(r#"<div class="{class}" id="join{port}" style="{place}; opacity: {}">P{}<br>{what}</div>"#, if stage.is_used(port) { 0 } else { 1 }, port + 1);
    }
    for ((cell, player), own) in stage.cells.iter().zip(&page.players).zip(stage.colours()) {
        let (left, width) = stage.cell(cell, size);
        let lines = mapping_lines(&player.warnings, width * wide);
        let place = place((left, width));
        let choice = escape(&player.choice);
        let choice = match (player.ready, player.more) {
            (true, _) => format!(r#"<span class="mako-badge player{}">{choice}</span>"#, own + 1),
            (_, true) => format!(r#"<span class="turn">◀</span>&nbsp;&nbsp; {choice} &nbsp;&nbsp;<span class="turn">▶</span>"#),
            _ => choice,
        };
        let prompts: String = player.prompts.iter().map(|(g, what)| format!(r#"<span class="prompt">{} {what}</span> "#, glyph(g))).collect();
        let warnings: String = escape(&player.warnings.join(" · "));
        let warnings = if warnings.is_empty() { warnings } else { format!(r#"<div class="warning">{warnings}</div>"#) };
        // Every player has a colour. With six or more there is little room.
        let narrow = if width * wide < 0.32 { " narrow" } else { "" };
        let colour = format!("player{}{narrow}", own + 1);
        // For a line, without what is around it
        let room = |width: f64| width * wide * 800.0 - if narrow.is_empty() { 126.0 } else { 78.0 };
        // All of it goes along with the picture of what they hold.
        out += &format!(r#"<div class="mover" id="mover{}">"#, cell.host.id);
        if let Some(edit) = &player.edit {
            // The room above is this player's own, and a single player has all of it.
            let part = if stage.cells.len() == 1 { (0.75 / wide).min(0.98).max(width) } else { width };
            let left = (left + (width - part) / 2.0).clamp(0.01, (0.99 - part).max(0.01));
            let shown = LARGE_LINES - if warnings.is_empty() { 0 } else { MAPPING_LINES - lines };
            let place = format!("left: {:.3}%; width: {:.3}%", left * 100.0, part * 100.0);
            large += &format!(
                r#"<div class="mapping large {colour}" style="{place}"><div class="mako-window"><div class="head">{choice}</div><div class="head small">{prompts}</div>{warnings}{}{}</div></div>"#,
                columns(), edit_rows(edit, shown, part * wide > 0.5, room(part))
            );
        } else {
            out += &format!(r#"<div class="choice" style="{place}">{choice}</div><div class="prompts{narrow}" style="{place}">{prompts}</div>"#);
        }
        let class = match cell.host.bus {
            Bus::Bluetooth => "host bluetooth",
            Bus::Usb | Bus::Wireless => "host",
            // Steam's sign is there.
            _ if cell.host.steams => "host",
            Bus::BuiltIn | Bus::Other => "host plain",
        };
        out += &format!(r#"<div class="{class}" style="{place}">{}<br>{}</div>"#, escape(&cell.host.address), escape(&cell.host.name.to_uppercase()));
        if let Some(back) = &player.testing {
            // The keyboard's is only pressed.
            let end = if cell.host.id == crate::input::KEYBOARD { t!("{back}: end test", back = glyph(back)) } else { t!("Hold {back} to end test", back = held_by(back, &cell.host.id.to_string())) };
            out += &format!(r#"<div class="mapping testing {colour}" style="{place}"><div class="mako-window"><div>{}</div><div class="end">{end}</div></div></div>"#, t!("Input Test"));
        } else if let Some(preview) = &player.preview {
            out += &format!(r#"<div class="mapping {colour}" style="{place}">{warnings}<div class="mako-window touch"><img src="{preview}"></div></div>"#);
        } else if !player.mapping.is_empty() {
            let roll = rolls.entry(cell.host.id).or_insert_with(Roll::new);
            roll.seen = (lines * ROW) as f64;
            roll.most = (player.mapping.len().saturating_sub(lines) * ROW) as f64;
            (roll.at, roll.to) = (roll.at.min(roll.most), roll.to.min(roll.most));
            let rows: String = player.mapping.iter()
                .map(|(from, to)| format!(r#"<div class="line"><span>{}</span><span>{}</span></div>"#, glyph(to), fitting(from, room(width) - glyph_width(to)))).collect();
            out += &format!(r#"<div class="mapping {colour}" style="{place}">{warnings}<div class="mako-window">{}{}</div></div>"#, columns(), rolling(&rows, cell.host.id, roll.at, lines, player.mapping.len()));
        } else {
            // Next time it begins at the top.
            rolls.remove(&cell.host.id);
        }
        out += "</div>";
    }
    if let Some((name, others)) = &page.tap {
        let turn = |sign| if *others { format!(r#"<span class="turn">{sign}</span>"#) } else { String::new() };
        out += &format!(r#"<div class="tap">{}&nbsp;&nbsp; {} &nbsp;&nbsp;{}</div>"#, turn('◀'), escape(name), turn('▶'));
    }
    out += &(0..LIT).map(|i| format!(r#"<div class="lit" id="lit{i}" style="display: none">-</div>"#)).collect::<String>();
    for (far, (name, ready)) in stage.far.iter().zip(&page.others) {
        let (left, width) = stage.part(far.port, far.place, size);
        let (place, player) = (place((left, width)), format!("player{}", far.port % 8 + 1));
        let narrow = if width * wide < 0.32 { " narrow" } else { "" };
        out += &format!(r#"<div class="far {player}{narrow}" style="{place}"><span class="mako-window">{}</span></div>"#, escape(name));
        if *ready {
            out += &format!(r#"<div class="choice" style="{place}"><span class="mako-badge {player}">{}</span></div>"#, t!("READY"));
        }
    }
    if let Some(sign) = &page.sign {
        let picture = sign.picture().map(|p| format!(r#"<img src="{p}">"#)).unwrap_or_default();
        let url = sign.url.as_ref().map(|u| format!("<div>{}</div>", escape(u))).unwrap_or_default();
        out += &format!(r#"<div class="sign{}">{url}{picture}<div class="what">{}</div></div>"#, if sign.qr.is_some() && sign.url.is_some() { " both" } else { "" }, t!("Gamepad via web browser"));
    }
    if let Some(waiting) = &page.waiting {
        large += &format!(r#"<div class="waiting"><span class="mako-window">{}</span></div>"#, escape(waiting));
    }
    document(&format!(r#"<div class="pads">{out}{large}<div class="help">{}</div></div>"#, page.help), "background: transparent", is_small().then(|| scale(size)))
}

/// A picture, RGBA, blurred and with half of its colour. The blur is as wide on any screen.
fn out_of_focus(pixels: &[u8], (width, height): (u32, u32)) -> Vec<u8> {
    let (width, height) = (width as usize, height as usize);
    // It is blurred when small, which takes little time and looks the same.
    let step = (height / 180).max(1);
    let (w, h) = (width.div_ceil(step), height.div_ceil(step));
    let mut small = vec![[0f32; 3]; w * h];
    for (i, out) in small.iter_mut().enumerate() {
        let (left, top) = (i % w * step, i / w * step);
        let (right, bottom) = ((left + step).min(width), (top + step).min(height));
        for y in top..bottom {
            for p in pixels[(y * width + left) * 4..(y * width + right) * 4].chunks_exact(4) {
                (0..3).for_each(|c| out[c] += p[c] as f32);
            }
        }
        let count = ((right - left) * (bottom - top)) as f32;
        let mean = out.map(|v| v / count);
        let grey = 0.299 * mean[0] + 0.587 * mean[1] + 0.114 * mean[2];
        *out = mean.map(|v| (v + grey) / 2.0);
    }
    // Three times the mean of three looks like a real blur.
    for _ in 0..3 {
        for (across, count) in [(1, w), (w, h)] {
            let from = small.clone();
            for (i, out) in small.iter_mut().enumerate() {
                let at = i / across % count;
                let before = if at > 0 { from[i - across] } else { from[i] };
                let after = if at + 1 < count { from[i + across] } else { from[i] };
                *out = [0, 1, 2].map(|c| (before[c] + from[i][c] + after[c]) / 3.0);
            }
        }
    }
    // Between which two of the small ones, and how far
    let between = |at: usize, count: usize| {
        let at = ((at as f32 + 0.5) / step as f32 - 0.5).clamp(0.0, (count - 1) as f32);
        (at as usize, (at as usize + 1).min(count - 1), at.fract())
    };
    let columns: Vec<_> = (0..width).map(|x| between(x, w)).collect();
    let mut out = Vec::with_capacity(pixels.len());
    let mut row = vec![[0f32; 3]; w];
    for y in 0..height {
        let (above, below, part) = between(y, h);
        for (x, to) in row.iter_mut().enumerate() {
            let (a, b) = (small[above * w + x], small[below * w + x]);
            *to = [0, 1, 2].map(|c| a[c] + (b[c] - a[c]) * part);
        }
        for &(left, right, part) in &columns {
            let (a, b) = (row[left], row[right]);
            let [r, g, b] = [0, 1, 2].map(|c| (a[c] + (b[c] - a[c]) * part + 0.5) as u8);
            out.extend([r, g, b, 255]);
        }
    }
    out
}

/// Is the window upright, as a phone's is?
pub fn is_upright((width, height): (u32, u32)) -> bool {
    height > width
}

/// What the pages are laid out by, in pixels: the window's height, or if it is upright its width, so
/// that all is as large then. It is at least `UPRIGHT` times as high as that.
pub fn unit(size: (u32, u32)) -> f64 {
    let (width, height) = (size.0.max(1) as f64, size.1.max(1) as f64);
    if is_upright(size) { width.min(height / UPRIGHT) } else { height }
}

const UPRIGHT: f64 = 1.6;

/// What is taken from an upright window's top by a camera, in pixels
pub fn top_inset(size: (u32, u32)) -> f64 {
    #[cfg(target_os = "android")]
    if is_upright(size) {
        return (crate::android::top_inset() as f64).min(size.1 as f64 * 0.15);
    }
    let _ = size;
    0.0
}

/// Readable from across a room: how many pixels one of the style sheet's is
pub fn scale(size: (u32, u32)) -> f32 {
    (unit(size) as f32 / 800.0).clamp(0.5, 5.0)
}

fn viewport(size: (u32, u32), zoom: f32) -> Viewport {
    Viewport::new(size.0, size.1, scale(size) * zoom, ColorScheme::Dark)
}

/// Is the screen one that is held in the hand? What is large enough on a television is tiny there.
pub fn is_small() -> bool {
    static SMALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SMALL.get_or_init(|| {
        #[cfg(target_os = "android")]
        return crate::android::is_small();
        #[cfg(not(target_os = "android"))]
        return cfg!(feature = "fake-pads") && std::env::var_os("RFE_SMALL").is_some();
    })
}

/// The font is made of squares, this many for its size. Its edges are sharp if one takes whole pixels of the screen,
/// which matters where these are few.
const SQUARES: f32 = 16.0;
/// The size of the font on the pages, in the style sheet's pixels
const FONT: f32 = 32.0;

/// How much larger the pages may be on a small screen, the most first: those with which the font is sharp
fn zooms(scale: f32) -> impl Iterator<Item = f32> {
    (1..=(1.7 * scale * FONT / SQUARES) as u32).rev().map(move |n| n as f32 * SQUARES / FONT / scale).filter(|z| *z > 1.0)
}

/// The nearest size of the font, in the style sheet's pixels, that is sharp on a small screen
pub fn sharp(size: f32, scale: f32) -> f32 {
    if is_small() { sharpened(size, scale) } else { size }
}

fn sharpened(size: f32, scale: f32) -> f32 {
    (size * scale / SQUARES).round().max(1.0) * SQUARES / scale
}

/// A style sheet with such sizes, and whole pixels of the screen between letters, an even number so that
/// what is in the middle does not begin between two
fn sharpened_all(css: &str, scale: f32) -> String {
    const WHAT: &str = "font-size: ";
    const SPACE: &str = "letter-spacing: ";
    css.split_inclusive('\n').map(|line| {
        // These are other fonts.
        if line.contains("monospace; font-size") {
            return line.to_string();
        }
        let mut parts = line.split(WHAT);
        let mut out = parts.next().unwrap_or_default().to_string();
        for part in parts {
            out += WHAT;
            match part.split_once("px").and_then(|(size, rest)| Some((size.parse::<f32>().ok()?, rest))) {
                Some((size, rest)) => out += &format!("{:.4}px{rest}", sharpened(size, scale)),
                None => out += part,
            }
        }
        let Some((before, (space, after))) = out.split_once(SPACE).and_then(|(b, a)| Some((b, a.split_once("px")?))) else { return out };
        match space.parse::<f32>() {
            Ok(space) => format!("{before}{SPACE}{:.4}px{after}", (space * scale / 2.0).round() * 2.0 / scale),
            Err(_) => out,
        }
    }).collect()
}

/// How much larger the words of the main screen are: the names of the games are sharp then.
pub fn closer(size: (u32, u32)) -> f64 {
    const NAME: f32 = 21.0;
    if is_small() { closer_by(scale(size), NAME) as f64 } else { 1.0 }
}

fn closer_by(scale: f32, name: f32) -> f32 {
    let least = SQUARES / name / scale;
    (1..).map(|n| n as f32 * least).find(|c| *c >= 1.1).unwrap_or(1.0)
}

/// So many buttons at most are labelled at a time, in the gamepad setup.
const LIT: usize = 48;

/// How long a toast stays
const TOAST: Duration = Duration::from_millis(5500);

/// A picture of its own: RGBA, multiplied by its alpha
pub struct Sprite {
    pub size: (u32, u32),
    pub pixels: Vec<u8>,
}

/// Draws small pieces of markup in the style of the pages.
#[derive(Default)]
pub struct Artist {
    fonts: FontContext,
}

impl Artist {
    pub fn draw(&mut self, body: &str, size: (u32, u32), scale: f32) -> Sprite {
        let mut doc = open(&document(body, "background: transparent", is_small().then_some(scale)), &self.fonts, size);
        doc.set_viewport(Viewport::new(size.0, size.1, scale, ColorScheme::Dark));
        doc.resolve(0.0);
        // Pictures that this has asked for are only put in by the next one.
        doc.resolve(0.0);
        let mut pixels = Vec::new();
        VelloCpuImageRenderer::new(size.0, size.1).render_to_vec(|scene| blitz_paint::paint_scene(scene, &mut doc, scale as f64, size.0, size.1, 0, 0), &mut pixels);
        Sprite { size, pixels }
    }
}

fn open(html: &str, fonts: &FontContext, size: (u32, u32)) -> HtmlDocument {
    HtmlDocument::from_html(html, DocumentConfig {
        viewport: Some(viewport(size, 1.0)), base_url: Some("rfe://materia-ui/".into()), net_provider: Some(Arc::new(Assets)),
        font_ctx: Some(fonts.clone()), ..Default::default()
    })
}

impl Menu {
    pub fn new(sdl: &Sdl) -> Menu {
        let sounds = Sounds::load(sdl).map_err(|e| eprintln!("no menu sounds: {e}")).ok();
        Menu::with(sounds)
    }

    fn with(sounds: Option<Sounds>) -> Menu {
        let (fonts, size) = (FontContext::default(), (1, 1));
        Menu {
            abouts: Vec::new(),
            about_height: 0.0,
            pulled: None,
            doc: open("", &fonts, size), fonts, renderer: VelloCpuImageRenderer::new(1, 1), pixels: Vec::new(), size,
            lines: Vec::new(), headings: Vec::new(), asides: Vec::new(), leaves: false, ring: 0.0, visible: VISIBLE, shares: Vec::new(), bar: Bar::default(), selected: 0, keyboard: None, typist: false, columns: 1, actions: 0, below: 0, turns: false, volumes: false, toast: None, zoom: 1.0, alt: false, now: false, movable: false, held: false, dragged: None, first: 0, removable: Vec::new(), resets: Vec::new(), fixed: Vec::new(), still: Vec::new(), backdrop: None, paused: None, ground: Ground::default(), colours: None, beside: false, sheets: [None, None], sheet: None, prompts: Prompts::default(), caret: true, blinking: Instant::now(), pads: None, rolls: HashMap::new(), rolled: Instant::now(), text: None, drawn: None, desk: Vec::new(), over: Vec::new(), captioned: false, started: Instant::now(), sounds,
        }
    }

    fn play(&self, sound: Sound) {
        if let Some(sounds) = &self.sounds {
            sounds.play(sound);
        }
    }

    pub fn show_pads(&mut self, page: PadsPage) {
        self.lay_out_pads(page);
    }

    fn lay_out_pads(&mut self, page: PadsPage) {
        self.doc = open(&pads_markup(&page, self.size, &mut self.rolls), &self.fonts, self.size);
        self.pads = Some(page);
        (self.keyboard, self.drawn, self.zoom) = (None, None, 1.0);
        self.lines.clear();
    }

    /// What the player with this gamepad holds: up (-1), down (1), or neither. It scrolls their mapping.
    pub fn hold_roll(&mut self, id: u32, way: f64) {
        if let Some(roll) = self.rolls.get_mut(&id) {
            roll.hold(way, Instant::now());
        }
    }

    /// How much of the time is over for which the button in `held_glyph` is to be held. `by`: in the
    /// windows of testing, where everyone has one; someone who does not play fills all of them.
    pub fn hold(&mut self, part: f64, by: u32) {
        // A page that is not held is not to be drawn anew each time.
        if part <= 0.0 && std::mem::replace(&mut self.ring, part) <= 0.0 {
            return;
        }
        self.ring = part;
        let testing: Vec<u32> = self.pads.iter().flat_map(|p| p.stage.cells.iter().zip(&p.players)).filter(|c| c.1.testing.is_some()).map(|c| c.0.host.id).collect();
        let ids = if testing.is_empty() {
            vec!["hold".to_string()]
        } else {
            testing.iter().filter(|id| **id == by || !testing.contains(&by)).map(|id| format!("hold{id}")).collect()
        };
        for id in ids {
            if let Some(node) = self.doc.get_element_by_id(&id) {
                self.doc.mutate().set_style_property(node, "background", &ring(part));
                self.drawn = None;
            }
        }
    }

    /// The colour that each player's window has in the gamepad setup, in the order of the players
    pub fn colours(&self) -> Vec<usize> {
        self.pads.as_ref().map(|p| p.stage.colours()).unwrap_or_default()
    }

    /// Lights up what is pressed on the emulated pads.
    pub fn light(&mut self, pressed: Vec<Pressed>) {
        if self.pads.as_mut().is_some_and(|p| p.stage.light(pressed)) {
            self.drawn = None;
            let labels: Vec<_> = self.pads.iter().flat_map(|p| p.stage.labels(self.size)).map(|(at, text, colour)| (at, text.to_string(), colour)).collect();
            let scale = self.view(self.size).scale_f64();
            for i in 0..LIT {
                let id = format!("lit{i}");
                let label = labels.get(i);
                if let Some((_, text, _)) = label {
                    self.set_text(&id, text);
                }
                let Some(node) = self.doc.get_element_by_id(&id) else { continue };
                let mut change = self.doc.mutate();
                change.set_style_property(node, "display", if label.is_some() { "block" } else { "none" });
                if let Some((at, _, [r, g, b])) = label {
                    change.set_style_property(node, "left", &format!("{:.1}px", at.x / scale));
                    change.set_style_property(node, "top", &format!("{:.1}px", at.y / scale));
                    change.set_style_property(node, "color", &format!("rgb({r}, {g}, {b})"));
                }
            }
        }
    }

    fn go_on_rolling(&mut self) {
        let now = Instant::now();
        let seconds = (now - std::mem::replace(&mut self.rolled, now)).as_secs_f64().min(0.05);
        if let Some(roll) = self.text.as_mut().filter(|_| self.pads.is_none()) {
            if roll.go_on(seconds, now) {
                if let (Some(rows), Some(thumb)) = (self.doc.get_element_by_id("text"), self.doc.get_element_by_id("text-thumb")) {
                    let mut change = self.doc.mutate();
                    change.set_style_property(rows, "top", &format!("{:.1}px", -roll.at));
                    change.set_style_property(thumb, "top", &format!("{:.1}px", roll.at * roll.seen / (roll.seen + roll.most)));
                    self.drawn = None;
                }
            }
        }
        if self.pads.is_none() {
            return;
        }
        for (id, roll) in &mut self.rolls {
            if !roll.go_on(seconds, now) {
                continue;
            }
            let (Some(rows), Some(thumb)) = (self.doc.get_element_by_id(&format!("roll{id}")), self.doc.get_element_by_id(&format!("thumb{id}"))) else { continue };
            // The bar is as high as what is seen, for all there is: `most` more than that.
            let mut change = self.doc.mutate();
            change.set_style_property(rows, "top", &format!("{:.1}px", -roll.at));
            change.set_style_property(thumb, "top", &format!("{:.1}px", roll.at * roll.seen / (roll.seen + roll.most)));
            self.drawn = None;
        }
    }

    /// For its pictures, which take a while to scale
    pub fn take_stage(&mut self) -> Option<Stage> {
        self.pads.take().map(|p| p.stage)
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// The picture of a line has come.
    pub fn set_picture(&mut self, line: usize, file: &Path) {
        if let Some(node) = self.doc.get_element_by_id(&format!("picture{line}")) {
            self.doc.mutate().set_attribute(node, qual_name!("src"), &picture_address(file));
            self.drawn = None;
        }
    }

    /// Moves the hand.
    pub fn point_at(&mut self, line: usize) {
        self.select(line);
    }

    pub fn pointed(&self) -> usize {
        self.selected
    }

    /// Is a line being moved?
    pub fn is_moving(&self) -> bool {
        self.held || self.dragged.is_some()
    }

    /// The one with this number in `look::SOUNDS`, to hear how loud it is now, and nothing of before
    pub fn try_sound(&self, number: usize) {
        self.sounds.iter().for_each(|s| s.output.stop());
        self.play([Sound::Cursor, Sound::Cursor, Sound::Confirm, Sound::Cancel, Sound::Error, Sound::Save][number]);
    }

    pub fn cursor_sound(&self) {
        self.play(Sound::Cursor);
    }

    pub fn bump_sound(&self) {
        self.sounds.iter().for_each(Sounds::bump);
    }

    pub fn confirm_sound(&self) {
        self.play(Sound::Confirm);
    }

    pub fn cancel_sound(&self) {
        self.play(Sound::Cancel);
    }

    /// Shows this for a while at the bottom left, over all pages.
    pub fn toast(&mut self, title: &str, about: &str) {
        let scale = scale(self.size) * zooms(scale(self.size)).last().filter(|_| is_small()).unwrap_or(1.0);
        let size = ((620.0 * scale).min(self.size.0 as f32) as u32, (136.0 * scale).min(self.size.1 as f32) as u32);
        let html = format!(r#"<div class="popup"><div class="mako-window"><div class="words"><div class="title">{}</div><div class="about">{}</div></div></div></div>"#, escape(title), escape(about));
        self.toast = Some((Artist::default().draw(&html, (size.0.max(1), size.1.max(1)), scale), Instant::now()));
        self.drawn = None;
    }

    /// How large the window is, for a page that comes before the first is drawn
    pub fn expect_size(&mut self, size: (u32, u32)) {
        let size = (size.0.clamp(1, 0xffff), size.1.clamp(1, 0xffff));
        if self.size != size {
            (self.size, self.renderer, self.drawn) = (size, VelloCpuImageRenderer::new(size.0, size.1), None);
        }
    }

    fn view(&self, size: (u32, u32)) -> Viewport {
        viewport(size, self.zoom)
    }

    /// As large as it can be on a small screen. False: it does not fit if it is any larger.
    fn zoom_in(&mut self, page: &Page) -> bool {
        /// A text has at least this much, and what a longer note needs is left.
        const TEXT: f64 = 240.0;
        const SPARE: f64 = 30.0;
        let height = |menu: &Menu, what: &str| menu.doc.query_selector(what).ok().flatten().and_then(|n| menu.doc.get_node(n)).map_or(0.0, |n| n.final_layout().size.height as f64);
        let whole = scale(self.size);
        for zoom in zooms(whole) {
            self.zoom = zoom;
            self.doc = open(&markup(page, Some(whole * zoom)), &self.fonts, self.size);
            let view = self.view(self.size);
            self.doc.set_viewport(view);
            if let Some(main) = self.doc.query_selector("main").ok().flatten() {
                self.doc.mutate().set_style_property(main, "padding", if is_upright(self.size) { "24px" } else { "20px 56px" });
            }
            self.keep_clear();
            self.doc.resolve(0.0);
            // Of a long list, only a part is shown later.
            let unseen = if page.items.iter().any(|i| !i.about.is_empty()) { page.items.len().saturating_sub(page.visible()) as f64 * height(self, ".mako-list-item") } else { 0.0 };
            let needs = height(self, "main") - unseen - (height(self, "#text") - TEXT).max(0.0) + SPARE;
            // Lines that have to be broken are worse than small ones.
            let lines: Vec<f32> = self.doc.query_selector_all(".mako-list-item").unwrap_or_default().into_iter().filter_map(|n| Some(self.doc.get_node(n)?.final_layout().size.height)).collect();
            let least = lines.iter().copied().fold(f32::MAX, f32::min);
            if needs <= self.size.1 as f64 / self.view(self.size).scale_f64() && lines.iter().all(|l| *l < 1.6 * least) {
                return true;
            }
        }
        self.zoom = 1.0;
        false
    }

    pub fn show(&mut self, page: &Page) {
        self.captioned = false;
        (self.pads, self.bar) = (None, Bar::default());
        (self.columns, self.turns, self.volumes, self.beside, self.actions, self.below) = (page.columns.max(1), page.turns, page.volumes, page.beside, page.actions, page.below);
        (self.alt, self.now) = (page.background.is_some() || page.alt.is_some(), page.now.is_some());
        self.leaves = page.leaves.is_some();
        self.movable = page.movable;
        if !page.movable {
            (self.held, self.dragged) = (false, None);
        }
        self.visible = page.visible();
        self.removable = page.items.iter().map(|i| i.removable).collect();
        self.resets = page.items.iter().map(|i| i.resets && !i.removable && !i.fixed && page.alt.is_none() && !page.movable).collect();
        self.fixed = page.items.iter().map(|i| i.fixed).collect();
        self.still = page.items.iter().map(|i| i.still).collect();
        self.zoom = 1.0;
        if !is_small() || page.beside || !self.zoom_in(page) {
            self.doc = open(&markup(page, None), &self.fonts, self.size);
        }
        let lines = self.doc.query_selector_all(".mako-list-item").unwrap_or_default();
        self.shares = self.doc.query_selector_all(".share").unwrap_or_default().into_iter().collect();
        let headings = self.doc.query_selector_all(".group").unwrap_or_default();
        let starts: Vec<usize> = page.items.iter().enumerate().filter(|(_, i)| !i.heading.is_empty()).map(|(n, _)| n).collect();
        let ends = starts.iter().skip(1).copied().chain([page.items.len()]);
        self.headings = headings.into_iter().zip(starts.iter().copied().zip(ends)).collect();
        self.asides = if page.aside { page.items.iter().map(|i| (i.picture.clone(), i.aside.clone())).collect() } else { Vec::new() };
        let mut notes = page.items.iter().map(|i| i.note.clone());
        self.lines = lines.into_iter().map(|node| (node, notes.next().unwrap_or_default())).collect();
        self.keyboard = page.keyboard.then(|| Keyboard { text: page.typed.unwrap_or_default().into(), ..Default::default() });
        self.caret = true;
        self.update_keyboard();
        self.update_prompts();
        self.selected = 0;
        self.abouts.clear();
        self.pulled = None;
        self.select(0);
        self.text = None;
        self.keep_clear();
        if page.items.iter().any(|i| !i.about.is_empty()) {
            self.abouts = page.items.iter().map(|i| (i.about.to_string(), i.facts.clone(), i.boxed.clone())).collect();
            self.fit_abouts();
        } else if !page.text.is_empty() {
            self.fit_text();
        }
        if !page.problem.is_empty() {
            self.play(Sound::Error);
        }
    }

    /// Keeps the page below what is at the top of the window.
    fn keep_clear(&mut self) {
        let inset = top_inset(self.size) / self.view(self.size).scale_f64();
        let Some(main) = self.doc.query_selector("main:not(.book)").ok().flatten() else { return };
        let mut change = self.doc.mutate();
        if inset > 0.0 {
            change.set_style_property(main, "padding-top", &format!("{:.0}px", inset + 20.0));
        } else {
            change.remove_style_property(main, "padding-top");
        }
    }

    /// In the style sheet's pixels
    fn height_of(&self, id: &str) -> Option<f64> {
        Some(self.doc.get_node(self.doc.get_element_by_id(id)?)?.final_layout().size.height as f64)
    }

    /// The window for what is said of the lines gets as high as the longest needs, or as there is room for, and
    /// stays so.
    fn fit_abouts(&mut self) {
        const LEAST: f64 = 170.0;
        self.about_height = 0.0;
        let mut most: f64 = 0.0;
        for line in 0..self.abouts.len() {
            self.show_about(line);
            most = most.max(self.height_of("about").unwrap_or(0.0));
        }
        let main = self.doc.query_selector("main").ok().flatten().and_then(|n| self.doc.get_node(n)).map_or(0.0, |n| n.final_layout().size.height as f64);
        let rest = main - self.height_of("about").unwrap_or(0.0);
        self.about_height = most.min((self.size.1 as f64 / self.view(self.size).scale_f64() - rest).max(LEAST)).floor();
        self.show_about(self.selected);
    }

    /// What is said of this line, from its beginning
    fn show_about(&mut self, line: usize) {
        let Some((text, facts, boxed)) = self.abouts.get(line).cloned() else { return };
        self.text = None;
        self.set_text("text", &text);
        self.set_text("facts", if facts.is_empty() { "-" } else { &facts });
        self.set_text("boxed", boxed.as_ref().map_or("-", |b| &b.0));
        let set = |menu: &mut Menu, id: &str, all: &[(&str, &str)]| {
            if let Some(node) = menu.doc.get_element_by_id(id) {
                let mut change = menu.doc.mutate();
                all.iter().for_each(|(name, value)| change.set_style_property(node, name, value));
            }
        };
        set(self, "boxed", &[("display", if boxed.is_some() { "block" } else { "none" }), ("border-color", if boxed.is_some_and(|b| b.1) { "#e05050" } else { "#8a90b0" })]);
        set(self, "facts", &[("display", if facts.is_empty() { "none" } else { "block" })]);
        set(self, "text", &[("top", "0px")]);
        set(self, "text-box", &[("height", "auto"), ("overflow", "hidden"), ("padding-right", "0px")]);
        ["text-bar", "text-thumb", "scrolls"].iter().for_each(|id| set(self, id, &[("display", "none")]));
        self.doc.resolve(0.0);
        self.drawn = None;
        let (Some(whole), Some(all)) = (self.height_of("text"), self.height_of("about")) else { return };
        if self.about_height == 0.0 {
            return;
        }
        let seen = (self.about_height - (all - whole)).max(1.0);
        set(self, "text-box", &[("height", &format!("{seen}px"))]);
        if whole > seen + 1.0 {
            self.add_scroll_bar(seen);
        }
    }

    /// For the text, of which this much is seen
    fn add_scroll_bar(&mut self, seen: f64) {
        let set = |menu: &mut Menu, id: &str, all: &[(&str, &str)]| {
            if let Some(node) = menu.doc.get_element_by_id(id) {
                let mut change = menu.doc.mutate();
                all.iter().for_each(|(name, value)| change.set_style_property(node, name, value));
            }
        };
        set(self, "text-box", &[("height", &format!("{seen}px")), ("overflow", "hidden"), ("padding-right", "24px")]);
        set(self, "text-bar", &[("display", "block")]);
        set(self, "scrolls", &[("display", "inline")]);
        self.doc.resolve(0.0);
        // It is narrower now.
        let whole = self.height_of("text").unwrap_or(seen);
        set(self, "text-thumb", &[("display", "block"), ("top", "0px"), ("height", &format!("{:.1}px", seen * seen / whole))]);
        if self.is_only_text() && self.prompts.scroll.len() > 1 {
            set(self, "scroll", &[("display", "none")]);
        }
        self.text = Some(Roll { seen, most: (whole - seen).max(0.0), speed: 3.0 * ROLL_SPEED, ..Roll::new() });
        self.drawn = None;
    }

    /// A text that is too long for the page gets what the rest leaves of it, and a scroll bar.
    fn fit_text(&mut self) {
        /// It has at least this much, in the style sheet's pixels.
        const LEAST: f64 = 150.0;
        self.doc.resolve(0.0);
        let main = self.doc.query_selector("main").ok().flatten().and_then(|n| self.doc.get_node(n)).map_or(0.0, |n| n.final_layout().size.height as f64);
        let Some(whole) = self.height_of("text") else { return };
        let seen = (whole - (main - self.size.1 as f64 / self.view(self.size).scale_f64())).max(LEAST).floor();
        if seen < whole {
            self.add_scroll_bar(seen);
        }
    }

    /// Without a list, all directions are for the text.
    pub fn is_only_text(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn has_long_text(&self) -> bool {
        self.text.is_some() && self.pads.is_none()
    }

    /// The text is moved up (-1), down (1), or not at all.
    pub fn hold_text(&mut self, way: f64) {
        if let Some(roll) = &mut self.text {
            roll.hold(way, Instant::now());
        }
    }

    /// A finger or the mouse takes the text along. True: that is all this is about
    fn pull(&mut self, action: Action) -> bool {
        match (action, self.pulled) {
            (Action::Click(x, y), _) => {
                let scale = self.view(self.size).scale_f64();
                let (x, y_) = (x as f64 / scale, y as f64 / scale);
                let there = self.has_long_text() && self.doc.get_element_by_id("text-box").and_then(|n| self.doc.get_client_bounding_rect(n)).is_some_and(|r| (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y_));
                self.pulled = there.then_some(y);
            }
            (Action::Hover(_, y), Some(from)) => {
                self.move_text((from - y) as f64 / self.view(self.size).scale_f64());
                self.pulled = Some(y);
            }
            (Action::Release, Some(_)) => {
                self.pulled = None;
                return true;
            }
            _ => return false,
        }
        self.pulled.is_some()
    }

    pub fn move_text(&mut self, by: f64) {
        if let Some(roll) = &mut self.text {
            roll.to = (roll.to + by).clamp(0.0, roll.most);
        }
    }

    /// Changes a page that shows progress.
    pub fn progress(&mut self, status: &str, percent: f64) {
        self.set_text("status", status);
        let percent = self.bar.at(percent / 100.0) * 100.0;
        if let Some(done) = self.doc.get_element_by_id("done") {
            self.doc.mutate().set_style_property(done, "width", &format!("{percent:.1}%"));
        }
    }

    /// The end of these lines, on a page with a log
    pub fn log(&mut self, lines: &[String]) {
        self.set_text("log", &lines[lines.len().saturating_sub(LOG)..].join("\n"));
        self.drawn = None;
    }

    /// Which buttons the pages speak of from now on
    pub fn set_prompts(&mut self, prompts: Prompts) {
        if prompts != self.prompts {
            self.prompts = prompts;
            self.update_prompts();
        }
    }

    fn show_caret(&mut self, on: bool) {
        if let Some(caret) = self.doc.get_element_by_id("caret").filter(|_| self.caret != on) {
            self.doc.mutate().set_style_property(caret, "opacity", if on { "1" } else { "0" });
            (self.caret, self.drawn) = (on, None);
        }
    }

    /// Is a gamepad's button for capital letters held?
    pub fn hold_shift(&mut self, held: bool) {
        if let Some(k) = self.keyboard.as_mut().filter(|k| k.held != held) {
            k.held = held;
            self.update_keyboard();
        }
    }

    fn update_prompts(&mut self) {
        if self.pads.is_some() {
            return;
        }
        for (id, button) in self.prompts.clone().all() {
            if let Some(button) = button {
                let (class, text) = shown(button);
                if let Some(node) = self.doc.get_element_by_id(id) {
                    self.doc.mutate().set_attribute(node, qual_name!("class"), class);
                }
                self.set_text(id, &text);
            }
            if let Some(badge) = self.doc.get_element_by_id(&format!("{id}-badge")) {
                let mut change = self.doc.mutate();
                if button.is_some() { change.remove_style_property(badge, "display") } else { change.set_style_property(badge, "display", "none") }
            }
        }
        if HAS_BOARD && self.keyboard.is_some() {
            // Alt opens Android's keyboard, so it does not delete. A real keyboard needs neither.
            for (id, shown) in [("erase-badge", self.prompts.erase != self.prompts.alt), ("alt-badge", self.prompts.done.is_some())] {
                if let Some(badge) = self.doc.get_element_by_id(id).filter(|_| !shown) {
                    self.doc.mutate().set_style_property(badge, "display", "none");
                }
            }
        }
        self.drawn = None;
    }

    fn set_text(&mut self, id: &str, text: &str) {
        let Some(node) = self.doc.get_element_by_id(id) else { return };
        let mut change = self.doc.mutate();
        if let Some(child) = change.child_ids(node).first().copied() {
            change.set_node_text(child, text);
        }
    }

    fn is_fixed(&self, line: usize) -> bool {
        self.fixed.get(line).is_some_and(|f| *f)
    }

    fn select(&mut self, line: usize) {
        let Some((node, note)) = self.lines.get(line).cloned() else { return };
        // As if it was lifted
        for (i, on) in [(self.selected, false), (line, self.held || self.dragged.is_some_and(|d| d.1))] {
            let class = if on { "mako-list-item held" } else { "mako-list-item" };
            if self.movable {
                self.doc.mutate().set_attribute(self.lines[i].0, qual_name!("class"), class);
            }
        }
        if self.movable {
            self.set_text("alt-what", if self.held { t!("drop") } else { t!("move") });
        }
        let highlighted = || QualName { local: LocalName::from("data-highlighted"), ..qual_name!("class") };
        let mut change = self.doc.mutate();
        change.clear_attribute(self.lines[self.selected].0, highlighted());
        change.set_attribute(node, highlighted(), "");
        for (i, share) in self.shares.iter().enumerate() {
            change.set_style_property(*share, "border-color", if i == line { "#fff" } else { "transparent" });
        }
        drop(change);
        for (id, which) in [("remove", &self.removable), ("reset", &self.resets)] {
            let can = which.get(line).is_some_and(|r| *r);
            if let Some(hint) = self.doc.get_element_by_id(id) {
                self.doc.mutate().set_style_property(hint, "display", if can { "inline" } else { "none" });
            }
        }
        if let Some(choose) = self.doc.get_element_by_id("choose") {
            let can = !self.is_fixed(line);
            self.doc.mutate().set_style_property(choose, "display", if can { "inline" } else { "none" });
        }
        if let Some((picture, text)) = self.asides.get(line).cloned() {
            if let Some(node) = self.doc.get_element_by_id("aside") {
                let mut change = self.doc.mutate();
                match picture {
                    Some(file) => {
                        change.set_attribute(node, qual_name!("src"), &picture_address(&file));
                        change.remove_style_property(node, "display");
                    }
                    None => change.set_style_property(node, "display", "none"),
                }
            }
            self.set_text("aside-text", &text);
        }
        self.set_text("note", if note.is_empty() { "\u{a0}" } else { &note });
        // The mouse on the same line leaves it where it was scrolled to.
        if self.selected != line {
            self.show_about(line);
        }
        self.selected = line;
        self.scroll();
        self.drawn = None;
    }

    /// Hides the lines that a long list has no room for, keeping the selected one near the middle.
    fn scroll(&mut self) {
        let count = self.lines.len();
        if self.columns > 1 || self.keyboard.is_some() || count <= self.visible {
            return;
        }
        let (above, end) = (self.actions, count - self.below);
        let room = self.visible - above - self.below;
        // What is dragged must not run away from the mouse.
        if self.dragged.is_none() {
            self.first = above + self.selected.saturating_sub(above + room / 2).min(count - self.visible);
        }
        let first = self.first.clamp(above, end - room);
        let mut change = self.doc.mutate();
        for (i, (node, _)) in self.lines.iter().enumerate() {
            if i < above || i >= end || (first..first + room).contains(&i) {
                change.remove_style_property(*node, "display");
            } else {
                change.set_style_property(*node, "display", "none");
            }
        }
        for (node, (start, end)) in &self.headings {
            if *start < first + room && *end > first {
                change.remove_style_property(*node, "display");
            } else {
                change.set_style_property(*node, "display", "none");
            }
        }
        drop(change);
        let part = |n: usize| format!("{:.2}%", n as f64 * 100.0 / (end - above) as f64);
        if let Some(thumb) = self.doc.get_element_by_id("thumb") {
            let mut change = self.doc.mutate();
            change.set_style_property(thumb, "top", &part(first - above));
            change.set_style_property(thumb, "height", &part(room));
        }
    }

    /// What is seen behind the pages from now on. None: the usual background
    pub fn set_backdrop(&mut self, picture: Option<(Vec<u8>, (u32, u32))>) {
        self.backdrop = picture;
        (self.paused, self.drawn) = (None, None);
    }

    /// The colours of the usual background, whatever size the window gets. None: the user's
    pub fn set_colours(&mut self, colours: Option<Scheme>) {
        self.set_backdrop(None);
        self.colours = colours;
    }

    /// Is there a picture for behind the pages that is not of the window's size any more?
    pub fn has_old_backdrop(&self) -> bool {
        self.backdrop.as_ref().is_some_and(|b| b.1 != self.size)
    }

    /// The same with a paused game, out of focus and paler, except for a page `beside` it
    pub fn set_game_backdrop(&mut self, pixels: Vec<u8>, size: (u32, u32)) {
        self.set_backdrop(Some((pixels, size)));
        self.paused = Some(None);
    }

    fn line_at(&self, x: i32, y: i32) -> Option<usize> {
        let scale = self.view(self.size).scale_f64();
        let (x, y) = (x as f64 / scale, y as f64 / scale);
        let is_at = |node: &NodeId| self.doc.get_client_bounding_rect(*node).is_some_and(|r| (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y));
        self.shares.iter().position(is_at).or_else(|| self.lines.iter().position(|(node, _)| is_at(node)))
    }

    /// Changes what is at the right of a line, on a page with `turns`.
    pub fn set_value(&mut self, line: usize, value: &str) {
        self.set_text(&format!("value{line}"), value);
        self.drawn = None;
    }

    /// Puts lines in another order. The outer None: that is not what this is about
    fn reorder(&mut self, action: Action) -> Option<Option<Answer>> {
        if !self.movable || self.lines.is_empty() {
            return None;
        }
        let (now, last) = (self.selected, self.lines.len() - 1);
        match action {
            Action::Alt | Action::Type('s' | 'S') => {
                self.held = !self.held;
                self.select(now);
                self.play(Sound::Confirm);
                Some(None)
            }
            Action::Accept | Action::Done | Action::Back if self.held => {
                self.held = false;
                self.select(now);
                self.play(Sound::Confirm);
                Some(None)
            }
            Action::Up | Action::Down if self.held => {
                let next = if action == Action::Up { now.saturating_sub(1) } else { (now + 1).min(last) };
                (next != now).then(|| self.play(Sound::Cursor));
                Some((next != now).then_some(Answer::Moved(now, next)))
            }
            Action::Left | Action::Right if self.held => Some(None),
            Action::Click(x, y) => {
                self.held = false;
                self.dragged = self.line_at(x, y).map(|line| (line, false));
                if let Some((line, _)) = self.dragged {
                    self.select(line);
                }
                Some(None)
            }
            Action::Hover(x, y) => {
                let (from, _) = self.dragged?;
                let Some(to) = self.line_at(x, y).filter(|to| *to != from) else { return Some(None) };
                self.dragged = Some((to, true));
                self.play(Sound::Cursor);
                Some(Some(Answer::Moved(from, to)))
            }
            Action::Release => {
                let (line, moved) = self.dragged.take()?;
                self.select(line);
                self.play(Sound::Confirm);
                Some((!moved).then_some(Answer::Line(line)))
            }
            _ => None,
        }
    }

    /// Something the user entered was stored.
    pub fn saved(&self) {
        self.play(Sound::Save);
    }

    /// Is this a page to type on?
    pub fn is_typing(&self) -> bool {
        self.keyboard.is_some() && self.pads.is_none()
    }

    /// See `typist`.
    pub fn set_typist(&mut self, typist: bool) {
        if std::mem::replace(&mut self.typist, typist) != typist {
            self.update_keyboard();
        }
    }

    fn update_keyboard(&mut self) {
        let Some(k) = &self.keyboard else { return };
        let (shift, symbols) = (k.shift != k.held, k.symbols);
        let enter = if k.typing || self.typist { t!("done") } else { t!("press") };
        let text = if k.text.is_empty() { "\u{200b}".into() } else { k.text.clone() };
        self.set_text("field", &text);
        self.set_text("accept-what", enter);
        // Seen at once after each key
        self.blinking = Instant::now();
        self.show_caret(true);
        for i in 0..KEYS.len() * KEYS[0].len() {
            let key = key_at(i, shift, symbols).map_or(String::new(), |k| if k == ' ' { t!("Space").into() } else { k.to_string() });
            self.set_text(&format!("key{i}"), &key);
        }
        self.set_text("Symbols", if symbols { t!("Letters") } else { t!("Symbols") });
        self.drawn = None;
    }

    /// Lines beside each other: where they start and how many they are, for each row.
    fn rows(&self) -> Vec<(usize, usize)> {
        if self.keyboard.is_none() {
            let count = self.lines.len();
            return (0..count).step_by(self.columns).map(|i| (i, self.columns.min(count - i))).collect();
        }
        let mut start = 0;
        KEYS.iter().map(|row| row.len()).chain([SPECIAL.len()]).map(|n| {
            start += n;
            (start - n, n)
        }).collect()
    }

    /// The line next to the selected one, round the edges.
    fn neighbour(&self, action: Action) -> usize {
        let rows = self.rows();
        let row = rows.iter().rposition(|r| r.0 <= self.selected).unwrap_or(0);
        let (start, len) = rows[row];
        let column = self.selected - start;
        let (next, next_len) = match action {
            Action::Left => return start + (column + len - 1) % len,
            Action::Right => return start + (column + 1) % len,
            Action::Up => rows[(row + rows.len() - 1) % rows.len()],
            _ => rows[(row + 1) % rows.len()],
        };
        // As far across, though the rows may differ in length
        next + (2 * column + 1) * next_len / (2 * len)
    }

    /// What only the keyboard does. None: it is something for any page.
    fn handle_keyboard(&mut self, action: Action) -> Option<Option<Answer>> {
        let k = self.keyboard.as_mut()?;
        let done = match action {
            Action::Type(c) => {
                if !c.is_control() {
                    k.text.push(c);
                }
                false
            }
            // Not all gamepads have Erase/Delete/Alt2.
            Action::Erase | Action::Alt => {
                k.text.pop();
                false
            }
            Action::Done => true,
            Action::Accept if k.typing => true,
            _ => return None,
        };
        k.typing = match action {
            Action::Type(_) => true,
            // That may be a gamepad's.
            Action::Erase => k.typing,
            _ => false,
        };
        if done {
            return Some(Some(Answer::Text(std::mem::take(&mut k.text))));
        }
        self.update_keyboard();
        self.play(Sound::Cursor);
        Some(None)
    }

    fn press(&mut self, key: usize) -> Option<Answer> {
        let k = self.keyboard.as_mut()?;
        match key_at(key, k.shift != k.held, k.symbols) {
            Some(c) => k.text.push(c),
            None => match SPECIAL[key - KEYS.len() * KEYS[0].len()] {
                "Shift" => k.shift = !k.shift,
                "Symbols" => k.symbols = !k.symbols,
                "Space" => k.text.push(' '),
                "Delete" => drop(k.text.pop()),
                _ => return Some(Answer::Text(std::mem::take(&mut k.text))),
            },
        }
        self.update_keyboard();
        None
    }

    pub fn handle(&mut self, action: Action) -> Option<Answer> {
        if let Some(answer) = self.handle_keyboard(action) {
            return answer;
        }
        if let Some(answer) = self.reorder(action) {
            return answer;
        }
        if self.pull(action) {
            return None;
        }
        let count = self.lines.len();
        let next = match action {
            Action::Back => {
                if !self.leaves {
                    self.play(Sound::Cancel);
                }
                return Some(Answer::Back);
            }
            Action::Alt | Action::Type('s' | 'S') if self.alt => {
                self.play(Sound::Confirm);
                return Some(Answer::Alt);
            }
            Action::Alt | Action::Erase | Action::Type('s' | 'S') if self.removable.get(self.selected).is_some_and(|r| *r) => {
                self.play(Sound::Confirm);
                return Some(Answer::Remove(self.selected));
            }
            Action::Alt | Action::Type('s' | 'S') if self.resets.get(self.selected).is_some_and(|r| *r) => {
                self.play(Sound::Confirm);
                return Some(Answer::Reset(self.selected));
            }
            Action::Accept if self.now => {
                self.play(Sound::Confirm);
                return Some(Answer::Line(0));
            }
            _ if count == 0 => return None,
            Action::Left | Action::Right if self.turns && (self.is_fixed(self.selected) || self.still.get(self.selected).is_some_and(|s| *s)) => return None,
            Action::Left | Action::Right if self.turns => {
                if !self.volumes {
                    self.play(Sound::Cursor);
                }
                return Some(Answer::Turn(self.selected, action == Action::Right));
            }
            Action::Up | Action::Down | Action::Left | Action::Right => self.neighbour(action),
            Action::Hover(x, y) => self.line_at(x, y)?,
            Action::Accept | Action::Done => self.selected,
            Action::Click(x, y) => self.line_at(x, y)?,
            Action::Type(_) | Action::Erase | Action::Alt | Action::Release | Action::PageUp | Action::PageDown => return None,
        };
        if let Some(k) = &mut self.keyboard {
            k.typing &= matches!(action, Action::Hover(..));
            self.update_keyboard();
        }
        if next != self.selected {
            self.select(next);
            self.play(Sound::Cursor);
        }
        if !matches!(action, Action::Accept | Action::Done | Action::Click(..)) || self.is_fixed(next) {
            return None;
        }
        if !self.volumes {
            self.play(Sound::Confirm);
        }
        if self.keyboard.is_some() { self.press(next) } else { Some(Answer::Line(next)) }
    }

    /// The prompts for leafing through a booklet, and what it lies on
    pub fn open_book(&mut self) {
        let prompts = [badge(&["accept"], t!("zoom")), badge(&["back"], t!("back")), badge(&["erase"], "-"), badge(&["alt"], "-")].concat();
        let page = format!(r#"<main class="book"><footer>{prompts}<span class="mako-badge" id="leaf">-</span></footer></main>"#);
        self.show(&Page::default());
        self.doc = open(&document(&page, "background: transparent", None), &self.fonts, self.size);
        self.zoom = 1.0;
        self.desk.clear();
        self.update_prompts();
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// For pictures that are not a page: only what this says is over them, and how to go back.
    pub fn open_view(&mut self, words: &str) {
        self.show(&Page::default());
        let page = format!(r#"<main class="book"><footer>{}<span class="mako-badge">{}</span></footer></main>"#, badge(&["back"], t!("back")), escape(words));
        self.doc = open(&document(&page, "background: transparent", None), &self.fonts, self.size);
        self.zoom = 1.0;
        (self.captioned, self.drawn) = (true, None);
        self.update_prompts();
    }

    /// The same as RGBA, when something is new
    pub fn draw_view<'a>(&mut self, view: &'a mut View, size: (u32, u32)) -> Option<&'a [u8]> {
        let size = (size.0.clamp(1, 0xffff), size.1.clamp(1, 0xffff));
        if self.size != size {
            (self.size, self.renderer, self.drawn) = (size, VelloCpuImageRenderer::new(size.0, size.1), None);
            let now = self.view(size);
            self.doc.set_viewport(now);
        }
        if self.captioned && self.drawn.is_none() {
            self.doc.resolve(0.0);
            self.renderer.reset();
            let (scale, doc) = (self.view(size).scale_f64(), &mut *self.doc);
            self.renderer.render_to_vec(|scene| blitz_paint::paint_scene(scene, doc, scale, size.0, size.1, 0, 0), &mut self.over);
            self.drawn = Some(Instant::now());
            view.renew();
        }
        let scale = self.view(size).scale_f64();
        let pixels = view.draw(size)?;
        if self.captioned {
            let from = pixels.len() - pixels.len().min((130.0 * scale) as usize * size.0 as usize * 4);
            for (under, over) in pixels[from..].chunks_exact_mut(4).zip(self.over[from..].chunks_exact(4)).filter(|p| p.1[3] > 0) {
                let through = 255 - over[3] as u32;
                (0..3).for_each(|i| under[i] = (over[i] as u32 + under[i] as u32 * through / 255).min(255) as u8);
            }
        }
        Some(pixels)
    }

    /// Where in the booklet that is
    pub fn say_page(&mut self, book: &Booklet) {
        self.set_text("leaf", &book.label());
        self.set_text("accept-what", if book.is_zoomed() { t!("zoom out") } else { t!("zoom") });
        self.set_text("alt-what", if book.pair() == Some(true) { t!("one page") } else { t!("both pages") });
        self.set_text("erase-what", &book.layout().map_or(String::new(), |l| t!("layout: {layout}", layout = l.name())));
        for (id, shown) in [("alt-badge", book.pair().is_some()), ("erase-badge", book.layout().is_some() && self.prompts.erase != self.prompts.alt)] {
            if let Some(badge) = self.doc.get_element_by_id(id) {
                let mut change = self.doc.mutate();
                if shown { change.remove_style_property(badge, "display") } else { change.set_style_property(badge, "display", "none") }
            }
        }
        self.drawn = None;
    }

    pub fn rustle(&self, there: bool) {
        if there {
            self.play(Sound::Cursor);
        }
    }

    pub fn close_book(&self) {
        self.play(Sound::Cancel);
    }

    /// A booklet and the prompts, as RGBA, when something is new
    pub fn draw_book(&mut self, book: &mut Booklet, size: (u32, u32)) -> Option<&[u8]> {
        let size = (size.0.clamp(1, 0xffff), size.1.clamp(1, 0xffff));
        if self.size != size {
            self.size = size;
            self.renderer = VelloCpuImageRenderer::new(size.0, size.1);
            let view = self.view(size);
            self.doc.set_viewport(view);
            self.drawn = None;
            self.desk.clear();
        }
        let length = size.0 as usize * size.1 as usize * 4;
        if self.desk.len() != length {
            let picture = self.backdrop.as_ref().filter(|b| b.1 == size).map(|b| match &mut self.paused {
                Some(paused) => &*paused.get_or_insert_with(|| out_of_focus(&b.0, size)),
                _ => &b.0,
            });
            let under = picture.unwrap_or_else(|| self.ground.paint(size, self.colours.unwrap_or_else(|| look::now().scheme()), false));
            self.desk = under.iter().map(|c| (*c as f64 * PAGE_LIGHT) as u8).collect();
            self.desk.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            self.drawn = None;
        }
        let fresh = self.drawn.is_none();
        if fresh {
            self.doc.resolve(self.started.elapsed().as_secs_f64());
            self.renderer.reset();
            let scale = self.view(size).scale_f64();
            let doc = &mut *self.doc;
            self.renderer.render_to_vec(|scene| blitz_paint::paint_scene(scene, doc, scale, size.0, size.1, 0, 0), &mut self.over);
            self.drawn = Some(Instant::now());
        }
        if !book.go_on(size) && !fresh {
            return None;
        }
        self.pixels.resize(length, 0);
        book.paint(&self.desk, &mut self.pixels);
        // The prompts are at the bottom.
        let from = length - length.min((130.0 * self.view(size).scale_f64()) as usize * size.0 as usize * 4);
        for (under, over) in self.pixels[from..].chunks_exact_mut(4).zip(self.over[from..].chunks_exact(4)).filter(|p| p.1[3] > 0) {
            let through = 255 - over[3] as u32;
            (0..3).for_each(|i| under[i] = (over[i] as u32 + under[i] as u32 * through / 255).min(255) as u8);
        }
        Some(&self.pixels)
    }

    /// Is the game to be seen as it is, next to this page?
    pub fn is_beside(&self) -> bool {
        self.beside && self.pads.is_none()
    }

    /// Such a page to put over the game, with nothing behind it, when it is not the same as before. The hand has two places,
    /// and each is drawn only once: the game moves meanwhile, and drawing a page would hold it up.
    pub fn draw_over(&mut self, size: (u32, u32)) -> Option<Layer> {
        static COUNT: AtomicU64 = AtomicU64::new(1 << 48);
        let size = self.fit(size);
        self.toast.take_if(|t| t.1.elapsed() > TOAST).inspect(|_| self.drawn = None);
        let since = match self.drawn {
            Some(since) => since,
            None => {
                (self.sheets, self.sheet) = ([None, None], None);
                *self.drawn.insert(Instant::now())
            }
        };
        let place = (since.elapsed().as_millis() / BOB.as_millis() % 2) as usize;
        if self.sheet == Some(place) {
            return None;
        }
        if self.sheets[place].is_none() {
            // Not the time it is, but one at which the hand is surely where it was not
            let time = since.duration_since(self.started) + if place == 1 { BOB + Duration::from_millis(1) } else { Duration::ZERO };
            let mut pixels = Vec::new();
            // The hand's picture is only there after the first time.
            self.doc.resolve(time.as_secs_f64());
            self.render(size, time, &mut pixels);
            self.lay_toast(size, &mut pixels);
            self.sheets[place] = Some((COUNT.fetch_add(1, Relaxed), Arc::new(pixels)));
        }
        self.sheet = Some(place);
        self.sheets[place].as_ref().map(|(id, pixels)| Layer { id: *id, size, pixels: pixels.clone(), at: (0, 0), alpha: 1.0 })
    }

    /// What is written in the gamepad setup moves and fades as its drawing does.
    fn place_pads(&mut self, size: (u32, u32)) {
        let Some(stage) = self.pads.as_mut().map(|p| &mut p.stage) else { return };
        // Once more after the last one, which has everything at its place
        let was_moving = stage.is_moving();
        stage.go_on(size);
        if !was_moving && !stage.is_moving() {
            return;
        }
        let movers = stage.cells.iter().zip(stage.shifts(size)).map(|(cell, shift)| (format!("mover{}", cell.host.id), "left", format!("{:.3}%", shift * 100.0)));
        let joins = (0..).take_while(|port| *port < stage.ports()).map(|port| (format!("join{port}"), "opacity", format!("{:.3}", stage.join(port))));
        for (id, what, value) in movers.chain(joins) {
            if let Some(node) = self.doc.get_element_by_id(&id) {
                self.doc.mutate().set_style_property(node, what, &value);
            }
        }
    }

    /// The page alone, as it is after this long since the start: RGBA, multiplied by its alpha
    fn render(&mut self, size: (u32, u32), time: Duration, pixels: &mut Vec<u8>) {
        self.place_pads(size);
        self.doc.resolve(time.as_secs_f64());
        self.renderer.reset();
        let scale = self.view(size).scale_f64();
        let doc = &mut *self.doc;
        let pads = &mut self.pads;
        self.renderer.render_to_vec(|scene| {
            if let Some(page) = pads {
                page.stage.paint(scene, size);
            }
            blitz_paint::paint_scene(scene, doc, scale, size.0, size.1, 0, 0);
        }, pixels);
    }

    /// Puts the toast on a page, if there is one.
    fn lay_toast(&self, size: (u32, u32), pixels: &mut [u8]) {
        let Some((sprite, _)) = &self.toast else { return };
        let edge = (18.0 * self.view(size).scale_f64()) as u32;
        let (width, height) = (sprite.size.0.min(size.0.saturating_sub(edge)), sprite.size.1.min(size.1.saturating_sub(edge)));
        for y in 0..height {
            let to = (((size.1 - edge - height + y) * size.0 + edge) * 4) as usize;
            let from = ((y * sprite.size.0) * 4) as usize;
            for (over, new) in pixels[to..to + width as usize * 4].chunks_exact_mut(4).zip(sprite.pixels[from..].chunks_exact(4)) {
                let through = 255 - new[3] as u32;
                (0..4).for_each(|i| over[i] = (new[i] as u32 + over[i] as u32 * through / 255).min(255) as u8);
            }
        }
    }

    /// Lays the page out for a window of this size, and returns that within what is possible.
    fn fit(&mut self, size: (u32, u32)) -> (u32, u32) {
        let size = (size.0.clamp(1, 0xffff), size.1.clamp(1, 0xffff));
        if self.size != size {
            self.size = size;
            self.renderer = VelloCpuImageRenderer::new(size.0, size.1);
            let view = self.view(size);
            self.doc.set_viewport(view);
            self.drawn = None;
            self.keep_clear();
            // Its words are placed by the shape of the window.
            if let Some(page) = self.pads.take() {
                self.lay_out_pads(page);
            }
            if !self.abouts.is_empty() {
                self.fit_abouts();
            }
        }
        size
    }

    /// The page as RGBA, when it has to be drawn anew.
    pub fn draw(&mut self, size: (u32, u32)) -> Option<&[u8]> {
        let size = self.fit(size);
        self.go_on_rolling();
        if self.keyboard.is_some() {
            self.show_caret(self.blinking.elapsed().as_millis() / BLINK.as_millis() % 2 == 0);
        }
        if self.pads.as_ref().is_some_and(|p| self.ground.is_fading() || p.stage.is_moving()) {
            self.drawn = None;
        }
        if self.drawn.is_some_and(|t| t.elapsed() < STEP) {
            return None;
        }
        let mut pixels = std::mem::take(&mut self.pixels);
        self.render(size, self.started.elapsed(), &mut pixels);
        let picture = self.backdrop.as_ref().filter(|b| b.1 == size && self.pads.is_none()).map(|b| match &mut self.paused {
            Some(paused) if !self.beside => &*paused.get_or_insert_with(|| out_of_focus(&b.0, size)),
            _ => &b.0,
        });
        let light = if self.beside || self.pads.is_some() { 256 } else { (PAGE_LIGHT * 256.0) as u32 };
        let under = picture.unwrap_or_else(|| self.ground.paint(size, self.colours.unwrap_or_else(|| look::now().scheme()), self.pads.is_some()));
        for (over, under) in pixels.chunks_exact_mut(4).zip(under.chunks_exact(4)) {
            let through = (255 - over[3] as u32) * light;
            for i in 0..3 {
                // What was drawn is multiplied by its alpha already.
                over[i] = (over[i] as u32 + under[i] as u32 * through / (255 * 256)).min(255) as u8;
            }
            over[3] = 255;
        }
        self.toast.take_if(|t| t.1.elapsed() > TOAST);
        self.lay_toast(size, &mut pixels);
        self.pixels = pixels;
        self.drawn = Some(Instant::now());
        Some(&self.pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (u32, u32) = (1280, 800);

    #[test]
    fn paused_games_are_out_of_focus() {
        // Red on the left, black on the right; no size that divides well
        let (width, height) = (1283, 725);
        let picture: Vec<u8> = (0..width * height).flat_map(|i| [if i % width < 640 { 200 } else { 0 }, 0, 0, 255]).collect();
        let since = Instant::now();
        let soft = out_of_focus(&picture, (width, height));
        assert!(since.elapsed().as_secs_f64() < 1.0);
        assert_eq!(soft.len(), picture.len());
        let at = |x: u32| &soft[((300 * width + x) * 4) as usize..][..3];
        assert!((120..136).contains(&at(100)[0]) && (24..36).contains(&at(100)[1]), "{:?}", at(100));
        assert!((40..90).contains(&at(640)[0]) && at(1200) == [0, 0, 0], "{:?}", at(640));
        let row: Vec<u8> = (0..width).map(|x| at(x)[0]).collect();
        assert!(row.windows(2).all(|p| p[0] >= p[1] && p[0] - p[1] < 12));
        assert_eq!(out_of_focus(&[9, 9, 9, 255], (1, 1)), [9, 9, 9, 255]);
    }

    /// The hand was once only seen half of the time.
    #[test]
    fn pages_over_a_game() {
        let mut m = Menu::with(None);
        m.show(&Page { title: "A", items: vec![Item { name: "One", ..Default::default() }, Item { name: "Two", ..Default::default() }], beside: true, ..Default::default() });
        assert!(m.is_beside());
        let first = m.draw_over(SIZE).unwrap();
        assert!(m.draw_over(SIZE).is_none());
        std::thread::sleep(BOB);
        let second = m.draw_over(SIZE).unwrap();
        std::thread::sleep(BOB);
        assert_eq!(m.draw_over(SIZE).unwrap().id, first.id);
        // Nothing is where the game is.
        assert_eq!(first.pixels[first.pixels.len() - 4..], [0; 4]);
        // The hand is the only thing that is grey: it is there both times, but not at the same place.
        let hand = |l: &Layer| l.pixels.chunks_exact(4).enumerate().filter(|(i, p)| i % (SIZE.0 as usize) < 100 && p[0] > 90 && p[0].abs_diff(p[1]) < 9 && p[0].abs_diff(p[2]) < 9).count();
        assert!(first.id != second.id && first.pixels != second.pixels);
        assert!(hand(&first).abs_diff(hand(&second)) < 60, "{} {}", hand(&first), hand(&second));
        m.handle(Action::Down);
        assert_ne!(m.draw_over(SIZE).unwrap().id, second.id);
    }

    /// Turning the window round once gave the background other colours, and a coarser grain.
    #[test]
    fn the_same_colours_when_turned() {
        let mut m = Menu::with(None);
        m.set_colours(Some([[200.0, 40.0, 20.0], [120.0, 20.0, 10.0]]));
        m.show(&Page { title: "a", ..Default::default() });
        let [wide, high] = [(1920, 1080), (1080, 1920)].map(|size| {
            let pixels = m.draw(size).unwrap();
            // Its lower half, below the page
            let below = &pixels[pixels.len() / 2..];
            [0, 1, 2].map(|c| below.chunks_exact(4).map(|p| p[c] as f64).sum::<f64>() / (below.len() / 4) as f64)
        });
        assert!(wide[0] > 3.0 * wide[2] && wide.iter().zip(high).all(|(a, b)| (a - b).abs() < 1.5), "{wide:?} {high:?}");
        let coarse = |size: (u32, u32)| scheme::noise(size).chunks_exact(2).filter(|p| p[0] == p[1]).count();
        assert!(coarse((1080, 1920)) < 1080 * 1920 / 20);
    }

    #[test]
    fn bars_are_smooth() {
        for (from, to) in [(0.0, 1.0), (0.7, 0.2)] {
            let (mut now, mut frames): (f64, _) = (from, 0);
            while now != to {
                let next = towards(now, to, 0.016);
                assert!((next - to).abs() < (now - to).abs() && (next - to) * (now - to) >= 0.0);
                assert!((next - now).abs() < 0.06);
                (now, frames) = (next, frames + 1);
            }
            // All of the way, in a few seconds
            assert!((30..200).contains(&frames), "{frames}");
        }
        assert_eq!(Bar::default().at(0.4), 0.4);
    }

    fn menu() -> Menu {
        let mut menu = Menu::with(None);
        let items = ["one", "two <b>", "three"].map(|name| Item { name, note: format!("about {name}"), ..Default::default() });
        menu.show(&Page { title: "a & b", items: items.into(), ..Default::default() });
        menu.draw(SIZE).unwrap();
        menu
    }

    /// Below the list, as high for each line, and with a scroll bar only for those that need one
    #[test]
    fn what_is_said_of_lines() {
        let mut m = Menu::with(None);
        let long = "word ".repeat(400);
        let items = |boxed: bool| [("one", "short"), ("two", &long)].map(|(name, about)| Item { name, about, boxed: boxed.then(|| ("BIOS".into(), name == "one")), ..Default::default() }).into();
        m.show(&Page { title: "Cores", text: "a text", items: items(true), ..Default::default() });
        m.draw(SIZE).unwrap();
        let high = m.height_of("about").unwrap();
        assert!(!m.has_long_text());
        assert_eq!(m.handle(Action::Down), None);
        assert!(m.has_long_text() && (m.height_of("about").unwrap() - high).abs() < 1.5);
        let main = m.doc.query_selector("main").unwrap().unwrap();
        assert!(m.doc.get_node(main).unwrap().final_layout().size.height as f64 * m.view(SIZE).scale_f64() <= SIZE.1 as f64 + 1.0);
        // It stays where it was scrolled to until there is another.
        m.move_text(100.0);
        let to = |m: &Menu| m.text.as_ref().map(|t| t.to);
        m.select(1);
        assert_eq!(to(&m), Some(100.0));
        assert_eq!((m.handle(Action::Up), to(&m)), (None, None));
        assert_eq!((m.handle(Action::Down), to(&m)), (None, Some(0.0)));
        // Pulled along, even over the list
        let at = m.doc.get_client_bounding_rect(m.doc.get_element_by_id("text-box").unwrap()).unwrap();
        let scale = m.view(SIZE).scale_f64();
        let (x, y) = (((at.x + 30.0) * scale) as i32, ((at.y + 60.0) * scale) as i32);
        assert_eq!((m.handle(Action::Click(x, y)), m.handle(Action::Hover(x, 5)), m.selected()), (None, None, 1));
        assert!((to(&m).unwrap() - (y - 5) as f64 / scale).abs() < 0.5);
        assert_eq!((m.handle(Action::Hover(x, y)), m.handle(Action::Release), to(&m)), (None, None, Some(0.0)));
        m.handle(Action::Hover(x, y - 20));
        assert_eq!(to(&m), Some(0.0));
        m.show(&Page { title: "Other", items: [Item { name: "a", ..Default::default() }].into(), ..Default::default() });
        assert!(!m.has_long_text() && m.abouts.is_empty());
    }

    #[test]
    fn reordering() {
        let mut m = menu();
        let show = |m: &mut Menu, at| {
            let items = ["one", "two", "three"].map(|name| Item { name, value: "On".into(), count: 2, ..Default::default() });
            m.show(&Page { title: "order", items: items.into(), turns: true, movable: true, ..Default::default() });
            m.point_at(at);
            m.draw(SIZE).unwrap();
        };
        show(&mut m, 0);
        let at = |m: &Menu, line: usize| m.doc.get_client_bounding_rect(m.lines[line].0).map(|r| ((r.x + 9.0) as i32, (r.y + 9.0) as i32)).unwrap();
        // Picked up, it goes along; put down, it stays.
        assert_eq!((m.handle(Action::Alt), m.handle(Action::Up)), (None, None));
        assert_eq!(m.handle(Action::Down), Some(Answer::Moved(0, 1)));
        show(&mut m, 1);
        assert_eq!(m.handle(Action::Down), Some(Answer::Moved(1, 2)));
        show(&mut m, 2);
        assert_eq!((m.handle(Action::Down), m.handle(Action::Accept), m.handle(Action::Down)), (None, None, None));
        assert_eq!(m.handle(Action::Accept), Some(Answer::Line(0)));
        assert_eq!(m.handle(Action::Back), Some(Answer::Back));
        // With the mouse. Without moving, it is a click.
        let places = [0, 1, 2].map(|i| at(&m, i));
        let (hover, click) = (|i: usize| Action::Hover(places[i].0, places[i].1), |i: usize| Action::Click(places[i].0, places[i].1));
        assert_eq!((m.handle(click(2)), m.handle(Action::Release)), (None, Some(Answer::Line(2))));
        assert_eq!((m.handle(click(2)), m.handle(hover(1))), (None, Some(Answer::Moved(2, 1))));
        show(&mut m, 1);
        assert_eq!((m.handle(hover(1)), m.handle(hover(0))), (None, Some(Answer::Moved(1, 0))));
        show(&mut m, 0);
        assert_eq!((m.handle(Action::Release), m.handle(hover(2)), m.selected()), (None, None, 2));
    }

    #[test]
    fn choosing() {
        let mut m = menu();
        assert_eq!(m.handle(Action::Up), None);
        assert_eq!(m.handle(Action::Accept), Some(Answer::Line(2)));
        assert_eq!(m.handle(Action::Down), None);
        assert_eq!(m.handle(Action::Accept), Some(Answer::Line(0)));
        assert_eq!(m.handle(Action::Back), Some(Answer::Back));
    }

    #[test]
    fn lines_to_read() {
        let mut m = Menu::with(None);
        let items = [false, true].map(|fixed| Item { name: "a", fixed, ..Default::default() }).into();
        m.show(&Page { title: "Header", items, ..Default::default() });
        assert_eq!((m.handle(Action::Accept), m.handle(Action::Down), m.handle(Action::Accept), m.handle(Action::Back)), (Some(Answer::Line(0)), None, None, Some(Answer::Back)));
    }

    #[test]
    fn resetting() {
        let mut m = menu();
        let page = |alt| Page { title: "a", items: vec![Item { name: "a", resets: true, ..Default::default() }, Item { name: "b", ..Default::default() }, Item { name: "c", resets: true, removable: true, ..Default::default() }, Item { name: "d", resets: true, fixed: true, ..Default::default() }], alt, ..Default::default() };
        m.show(&page(None));
        assert_eq!((m.handle(Action::Alt), m.handle(Action::Erase), m.handle(Action::Down), m.handle(Action::Alt)), (Some(Answer::Reset(0)), None, None, None));
        assert_eq!((m.handle(Action::Down), m.handle(Action::Alt)), (None, Some(Answer::Remove(2))));
        m.show(&page(Some("b")));
        assert_eq!(m.handle(Action::Alt), Some(Answer::Alt));
    }

    #[test]
    fn beside_cancelling() {
        let mut m = Menu::with(None);
        let lines = [true, false].map(|removable| Item { name: "a", removable, ..Default::default() }).into();
        m.show(&Page { title: "Folders", items: lines, ..Default::default() });
        assert_eq!((m.handle(Action::Alt), m.handle(Action::Down), m.handle(Action::Alt)), (Some(Answer::Remove(0)), None, None));
        m.show(&Page { title: "Rescan", progress: Some(0.0), background: Some("run in background"), ..Default::default() });
        assert_eq!((m.handle(Action::Alt), m.handle(Action::Type('s')), m.handle(Action::Accept), m.handle(Action::Back)), (Some(Answer::Alt), Some(Answer::Alt), None, Some(Answer::Back)));
        m.show(&Page { title: "Fetching", progress: Some(0.0), ..Default::default() });
        assert_eq!(m.handle(Action::Alt), None);
    }

    #[test]
    fn lines_above_a_list() {
        let mut m = menu();
        let items = (0..30).map(|_| Item { name: "x", ..Default::default() }).collect();
        m.show(&Page { title: "Folders", items, actions: 2, ..Default::default() });
        m.point_at(20);
        m.draw(SIZE).unwrap();
        // They stay where they are, and all are one after the other for the hand.
        let top = |m: &Menu, i: usize| m.doc.get_client_bounding_rect(m.lines[i].0).filter(|r| r.height > 0.0).map(|r| r.y);
        assert!(top(&m, 0) < top(&m, 1) && top(&m, 1) < top(&m, 20) && top(&m, 0).is_some());
        assert_eq!((top(&m, 2), top(&m, 29)), (None, None));
        // The bar beside the list shows where that is.
        let place = |m: &Menu, id: &str| m.doc.get_element_by_id(id).and_then(|n| m.doc.get_client_bounding_rect(n)).unwrap();
        let (thumb, first) = (place(&m, "thumb"), m.doc.get_client_bounding_rect(m.lines[20].0).unwrap());
        assert!(thumb.height > 20.0 && thumb.height < 150.0 && thumb.x > first.x + first.width - 1.0, "{thumb:?}");
        m.point_at(1);
        m.handle(Action::Down);
        assert_eq!(m.selected, 2);
    }

    #[test]
    fn lines_below_a_list() {
        let mut m = menu();
        let page = |count: usize| Page { title: "Hosting", items: (0..count).map(|_| Item { name: "x", ..Default::default() }).collect(), below: 1, ..Default::default() };
        let place = |m: &Menu, i: usize| m.doc.get_client_bounding_rect(m.lines[i].0).filter(|r| r.height > 0.0).map(|r| r.y);
        for count in [5, 30] {
            m.show(&page(count));
            let mut last = None;
            for at in [0, count / 2, count - 2, count - 1] {
                m.point_at(at);
                m.draw(SIZE).unwrap();
                // It is always there, at the same place, and below the one that the hand is on.
                assert!(place(&m, count - 1).is_some() && last.is_none_or(|l| l == place(&m, count - 1)), "{count} {at}");
                assert!(place(&m, at).is_some() && (at == count - 1 || place(&m, at) < place(&m, count - 1)), "{count} {at}");
                last = Some(place(&m, count - 1));
            }
            assert!(place(&m, count - 2).is_some());
        }
    }

    /// Louder ones have more light in their sliders.
    #[test]
    fn volumes() {
        let mut m = menu();
        let mut light = |level: u32| {
            m.show(&Page { title: "Sounds", items: vec![Item { name: "x", value: "1%".into(), level: Some(level), ..Default::default() }], turns: true, volumes: true, ..Default::default() });
            assert_eq!((m.handle(Action::Right), m.handle(Action::Accept)), (Some(Answer::Turn(0, true)), Some(Answer::Line(0))));
            m.draw(SIZE).unwrap().chunks(4).filter(|p| p[0] > 0xc0).count()
        };
        let (none, half, all) = (light(0), light(50), light(100));
        assert!(half > none + 500 && all > half + 500, "{none} {half} {all}");
    }

    #[test]
    fn prompts_of_the_last_device() {
        let mut m = menu();
        let text = |m: &Menu, id: &str| m.doc.get_element_by_id(id).and_then(|n| m.doc.get_node(n)).map(|n| n.text_content());
        m.show(&Page { title: "List", items: vec![Item { name: "x", ..Default::default() }], turns: true, ..Default::default() });
        assert_eq!((text(&m, "accept").as_deref(), text(&m, "back").as_deref()), (Some("Enter"), Some("Esc")));
        let pad = Prompts { accept: Glyph::Icon('\u{21d3}'), back: Glyph::Framed("B".into()), done: Some(Glyph::Framed("Start".into())), ..Default::default() };
        m.set_prompts(pad.clone());
        assert_eq!((text(&m, "accept").as_deref(), text(&m, "back").as_deref()), (Some("\u{21d3}"), Some("B")));
        // The next page too; there typing changes what Enter does.
        m.show(&Page { title: "Key", keyboard: true, ..Default::default() });
        assert_eq!((text(&m, "done-button").as_deref(), text(&m, "accept-what").as_deref()), (Some("Start"), Some("press")));
        m.set_prompts(Prompts::default());
        m.handle(Action::Type('a'));
        assert_eq!((text(&m, "accept").as_deref(), text(&m, "accept-what").as_deref()), (Some("Enter"), Some("done")));
        m.handle(Action::Down);
        assert_eq!(text(&m, "accept-what").as_deref(), Some("press"));
        // With a real keyboard, it is that from the beginning.
        m.set_typist(true);
        assert_eq!(text(&m, "accept-what").as_deref(), Some("done"));
        m.set_typist(false);
        // The caret blinks.
        assert!(m.caret);
        m.blinking -= BLINK;
        m.draw(SIZE).unwrap();
        assert!(!m.caret);
        // Shift only while it is held
        m.hold_shift(true);
        assert_eq!(text(&m, "key10").as_deref(), Some("Q"));
        m.handle(Action::Accept);
        m.hold_shift(false);
        assert_eq!((m.keyboard.as_ref().unwrap().text.as_str(), text(&m, "key10").as_deref()), ("aQ", Some("q")));
        m.handle(Action::Alt);
        // Alt deletes, and leaves the hand where it is.
        m.handle(Action::Type('b'));
        m.handle(Action::Alt);
        assert_eq!((m.keyboard.as_ref().unwrap().text.as_str(), text(&m, "accept-what").as_deref()), ("a", Some("press")));
    }

    #[test]
    fn columns() {
        let mut m = menu();
        let items = ["a", "b", "c", "d", "e"].map(|name| Item { name, value: "x".into(), ..Default::default() }).into();
        m.show(&Page { title: "Grid", items, columns: 2, ..Default::default() });
        // Right to b, down to d, down to the short last row
        for (action, line) in [(Action::Right, 1), (Action::Down, 3), (Action::Down, 4), (Action::Down, 1), (Action::Left, 0)] {
            m.handle(action);
            assert_eq!(m.selected, line, "{action:?}");
        }
    }

    /// Everything that is in the picture for someone who has joined, and only for them.
    #[test]
    fn gamepads() {
        use crate::{input::{Host, Kind}, multitap::Socket, stage::Cell};
        let mut m = menu();
        let page = |mapping: Vec<(Vec<Glyph>, Glyph)>| {
            let host = Host { id: 1, model: Kind::Xbox360.into(), name: "Xbox 360".into(), bus: Bus::Usb, steams: false, address: "045E:028E".into() };
            let pad = include_str!("../assets/gamepads/emulated/n64.svg");
            PadsPage {
                stage: Stage::new(&[pad; 4], (0..4).map(Socket::pad).collect(), false, vec![Cell { host, port: 1, place: (0, 1), covered: false }], Vec::new(), None), ports: vec![String::new(); 4],
                players: vec![PlayerPart { choice: "nominal".into(), mapping, ..Default::default() }], help: "help".into(), next_built_in: false, tap: None, others: Vec::new(), waiting: None, sign: None,
            }
        };
        let bright = |m: &Menu, column: usize, from: usize, to: usize| {
            (from..to).flat_map(|y| (column * 320..(column + 1) * 320).map(move |x| (y * 1280 + x) * 4)).filter(|i| m.pixels[*i] > 0xf0).count()
        };
        m.show_pads(page(Vec::new()));
        m.draw(SIZE).unwrap();
        // The outline, then the host's gamepad, which is white
        let picture = bright(&m, 1, 480, 672);
        assert!(bright(&m, 1, 150, 370) > 500 && picture > 5000);
        assert_eq!(bright(&m, 0, 150, 370), 0, "dim");
        // The window over it lets only some of that through.
        m.show_pads(page(vec![(vec![Glyph::Icon('\u{21d3}')], Glyph::Framed("A".into())); 9]));
        m.draw(SIZE).unwrap();
        assert!(bright(&m, 1, 480, 672) < picture / 2);
    }

    /// What is written below a gamepad goes along with it.
    #[test]
    fn gamepads_move_with_their_words() {
        use crate::{input::{Host, Kind}, multitap::Socket, stage::Cell};
        let page = |port: usize, before: Option<Stage>| {
            let host = Host { id: 1, model: Kind::Xbox360.into(), name: "Xbox 360".into(), bus: Bus::Bluetooth, steams: false, address: "045E:028E".into() };
            let pad = include_str!("../assets/gamepads/emulated/n64.svg");
            PadsPage {
                stage: Stage::new(&[pad; 4], (0..4).map(Socket::pad).collect(), false, vec![Cell { host, port, place: (0, 1), covered: false }], Vec::new(), before), ports: vec![String::new(); 4],
                players: vec![PlayerPart { choice: "nominal".into(), ..Default::default() }], help: String::new(), next_built_in: false, tap: None, others: Vec::new(), waiting: None, sign: None,
            }
        };
        let draw = |m: &mut Menu| {
            m.drawn = None;
            m.draw(SIZE).unwrap();
        };
        // The left end of the name's lines, which are bluish, and where the gamepad begins
        let left = |m: &Menu, rows: std::ops::Range<usize>, is: fn(&[u8]) -> bool| (0..1280).find(|x| rows.clone().any(|y| is(&m.pixels[(y * 1280 + x) * 4..][..3]))).unwrap_or(1280);
        let ends = |m: &Menu| (left(m, 742..758, |p| p[2] > 200 && p[0] < 150), left(m, 500..670, |p| p[0] > 0xf0));
        let (mut m, mut there) = (menu(), menu());
        there.show_pads(page(2, None));
        draw(&mut there);
        m.show_pads(page(0, None));
        draw(&mut m);
        let (from, to) = (ends(&m), ends(&there));
        assert!(from.0 + 600 < to.0 && from.1 + 600 < to.1, "{from:?} {to:?}");
        let before = m.take_stage();
        m.show_pads(page(2, before));
        let mut between = 0;
        for _ in 0..200 {
            draw(&mut m);
            let (words, picture) = ends(&m);
            assert!(((words - from.0) as f64 - (picture - from.1) as f64).abs() < 4.0, "{words} {picture}");
            between += (words > from.0 + 3 && words + 3 < to.0) as usize;
            if !m.pads.as_ref().unwrap().stage.is_moving() {
                break;
            }
        }
        assert!(between > 0 && ends(&m) == to);
    }

    /// What is pressed says what it is called.
    #[test]
    fn labels() {
        use crate::stage::Far;
        let mut m = menu();
        let pads = [("psx", include_str!("../assets/gamepads/emulated/psx.svg")), ("megadrive", include_str!("../assets/gamepads/emulated/megadrive.svg")), ("n64", include_str!("../assets/gamepads/emulated/n64.svg")), ("snes", include_str!("../assets/gamepads/emulated/snes.svg"))];
        let far = (0..4).map(|port| Far { port, place: (0, 1) }).collect();
        let stage = Stage::new(&pads.map(|p| p.1), Vec::new(), false, Vec::new(), far, None);
        let others = (0..4).map(|n| (format!("Player {n}"), n % 2 == 0)).collect();
        m.show_pads(PadsPage { stage, ports: vec![String::new(); 4], players: Vec::new(), help: String::new(), next_built_in: false, tap: None, others, waiting: None, sign: None });
        m.draw(SIZE).unwrap();
        let before = m.pixels.clone();
        let mut pressed = Vec::new();
        for (port, (system, _)) in pads.iter().enumerate() {
            pressed.extend(crate::setup::known_buttons(system).into_iter().map(|(target, name)| Pressed { port, target, names: vec![name], colour: [[40, 60, 240], [40, 200, 60], [230, 50, 50], [220, 200, 60]][port], how: Default::default() }));
        }
        m.light(pressed);
        m.draw(SIZE).unwrap();
        // The text is outside the lit area too, in the opposite colour: orange on the first pad's blue
        let orange = |pixels: &[u8]| pixels.chunks_exact(4).filter(|p| p[0] > 200 && p[1] > 180 && p[2] < 110).count();
        assert!(orange(&before) == 0 && orange(&m.pixels) > 100, "{}", orange(&m.pixels));
        m.light(Vec::new());
        m.draw(SIZE).unwrap();
        assert!(orange(&m.pixels) == 0);
    }

    #[test]
    fn as_many_as_fit() {
        let all = vec![Glyph::Icon('a'); 4];
        let shown = |room| { let s = fitting(&all, room); (s.matches("<span").count(), s.ends_with('…')) };
        assert_eq!([200.0, 108.0, 100.0, 60.0, 0.0].map(shown), [(4, false), (4, false), (3, true), (1, true), (1, true)]);
        assert!(!fitting(&all[..1], 0.0).contains('…'));
    }

    #[test]
    fn rolling_smoothly() {
        let start = Instant::now();
        let mut roll = Roll { most: 300.0, ..Roll::new() };
        let mut run = |way: f64, from: u64, to: u64| {
            roll.hold(way, start + Duration::from_millis(from));
            let mut largest = 0f64;
            for ms in (from..to).step_by(10) {
                let before = roll.at;
                roll.go_on(0.01, start + Duration::from_millis(ms));
                largest = largest.max((roll.at - before).abs());
            }
            (roll.at, largest)
        };
        // A short press is one line, and nothing moves by itself.
        assert_eq!(run(1.0, 0, 100).0.round(), 24.0);
        assert_eq!((run(0.0, 100, 900).0, run(0.0, 900, 5000)), (30.0, (30.0, 0.0)));
        // Held, it goes on without jumps, and rests where a line begins.
        let (at, largest) = run(1.0, 5000, 5700);
        assert!(at > 100.0 && at < 250.0 && largest < 6.0, "{at} {largest}");
        let at = run(0.0, 5700, 7000).0;
        assert!(at % 30.0 == 0.0 && at > 100.0);
        assert_eq!((run(1.0, 7000, 9000).0, run(-1.0, 9000, 12000).0), (300.0, 0.0));
    }

    #[test]
    fn sharp_fonts() {
        // A handheld's 1080 lines, and a phone's 720 columns
        assert_eq!(zooms(1.35).map(|z| (z * 1.35 * 2.0).round()).collect::<Vec<_>>(), [4.0, 3.0]);
        assert_eq!(zooms(0.9).map(|z| (z * 0.9 * 2.0).round()).collect::<Vec<_>>(), [3.0, 2.0]);
        for scale in [0.9, 1.35, 1.5] {
            let squares = |size: f32| size * scale / SQUARES;
            assert!((squares(21.0 * closer_by(scale, 21.0)) % 1.0 - 0.5).abs() > 0.49);
            let css = sharpened_all("a { font-size: 21px; top: 21px; }\nb { font-family: monospace; font-size: 18px; }\nc { font-size: .8em; }\n", scale);
            let size: f32 = css.split_once("font-size: ").unwrap().1.split_once("px").unwrap().0.parse().unwrap();
            assert!((squares(size) - squares(size).round()).abs() < 0.001, "{css}");
            assert!(css.contains("top: 21px") && css.contains("font-size: 18px") && css.ends_with("font-size: .8em; }\n"));
        }
    }

    #[test]
    fn typing() {
        use Action::*;
        let mut m = menu();
        m.show(&Page { title: "Key", keyboard: true, ..Default::default() });
        // On the screen: "1", down to "q", left round to "p", up to "0".
        for a in [Accept, Down, Accept, Left, Accept, Up, Accept] {
            assert_eq!(m.handle(a), None);
        }
        // Up round to Done, left four times to Shift, down round to the second key and on to "W".
        for a in [Up, Left, Left, Left, Left, Accept, Down, Down, Accept] {
            assert_eq!(m.handle(a), None);
        }
        assert_eq!(m.keyboard.as_ref().unwrap().text, "1qp0W");
        // On a real one, whose Enter finishes.
        for a in [Type('\u{8}'), Type('x'), Type('Y'), Erase] {
            assert_eq!(m.handle(a), None);
        }
        assert_eq!(m.handle(Accept), Some(Answer::Text("1qp0Wx".into())));
        m.handle(Type('a'));
        m.handle(Up);
        assert_eq!(m.handle(Done), Some(Answer::Text("a".into())));
        assert_eq!(m.handle(Back), Some(Answer::Back));
        // An address: the text is there, and ":" is where "1" was.
        m.show(&Page { title: "Address", keyboard: true, typed: Some("sftp"), ..Default::default() });
        for a in [Up, Right, Accept, Down, Left, Accept] {
            assert_eq!(m.handle(a), None);
        }
        let k = m.keyboard.as_ref().unwrap();
        assert!(k.text.starts_with("sftp") && k.text.len() == 5 && SYMBOLS[0].contains(k.text.chars().last().unwrap()), "{}", k.text);
        assert!(SYMBOLS.iter().all(|r| r.chars().count() == 10));
    }

    #[test]
    fn pointing() {
        let mut m = menu();
        let r = m.doc.get_client_bounding_rect(m.lines[1].0).unwrap();
        let (x, y) = ((r.x + 5.0) as i32, (r.y + r.height / 2.0) as i32);
        assert_eq!(m.handle(Action::Click(x, y)), Some(Answer::Line(1)));
        assert_eq!(m.handle(Action::Click(x, y + r.height as i32)), Some(Answer::Line(2)));
        assert_eq!(m.handle(Action::Click(0, 0)), None);
    }

    #[test]
    fn drawing() {
        let mut m = menu();
        assert!(m.draw(SIZE).is_none(), "nothing changed");
        let before = m.pixels.clone();
        m.handle(Action::Down);
        assert_ne!(m.draw(SIZE).unwrap(), before);
        assert_eq!(m.draw((640, 480)).unwrap().len(), 640 * 480 * 4);
    }

    /// materia-ui's sprite, left of the selected line only.
    #[test]
    fn the_hand() {
        let mut m = menu();
        m.drawn = None;
        m.draw(SIZE);
        let white = |m: &Menu, line: usize| {
            let r = m.doc.get_client_bounding_rect(m.lines[line].0).unwrap();
            let (x, y) = (r.x as usize - 30, (r.y + r.height / 2.0) as usize);
            (0..30).filter(|i| m.pixels[(y * SIZE.0 as usize + x + i) * 4] > 0xb0).count()
        };
        assert!(white(&m, 0) > 5);
        assert_eq!(white(&m, 1), 0);
    }

    #[test]
    fn base64() {
        assert_eq!(from_base64("aGVsbG8="), b"hello");
    }
}
