//! Big picture mode's main screen: rows of pictures over a gradient. Left and right go along a row;
//! a category's own row comes up from below, and the row it is in stays partly in sight at the top.
//!
//! Everything with words on it is drawn once, by materia-ui's style sheet in a thread of its own
//! (`Painter`); what moves is only where these sprites go.
use crate::artwork::{self, Picture};
use crate::glyphs::Glyph;
use crate::library::{Boxes, Entry};
use crate::menu::{self, Action, Sprite};
use crate::look;
use crate::romanize::{without_umlauts, Title, Word};
use crate::scheme::{self, Scheme};
use crate::tree::{self, Kind, Node, Tags};
use crate::bios::Need;
use crate::warm::{Whereabouts, Warm};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

// All in parts of `menu::unit`, which is the window's height unless it is upright
/// The most a picture takes, across and down
const TILE: f64 = 0.36;
const STEP: f64 = 0.41;
/// How many tiles beyond either edge of the screen are drawn in advance
const AHEAD: f64 = 6.0;
/// What is free between a row's last picture and its first, which comes after it, in steps
const EDGE: f64 = 1.0;
/// More room on both sides of the selected one
const GAP: f64 = 0.04;
/// How much of the background's lower colour the others get
const TINT: f64 = 0.2;
/// How much of their own colours they lose before that
const GREY: f64 = 0.5;
/// From one row to the next: of the one above, the lower part of its tiles and their names are seen.
const ROWS: f64 = 0.54;
const MIDDLE: f64 = 0.5;
const CAPTION: f64 = 0.09;
/// What the selected line of a game's page does, in a window below them
const NOTE: f64 = 0.12;
const MARGIN: f64 = 0.06;
/// On the corner of a selected game that has to be fetched first
const CLOUD_SIZE: f64 = 0.075;
/// How far they are from the picture on a game's page
const BESIDE: f64 = 0.012;
/// How far the captions are from the pictures, whose shadow is between them
const BELOW: f64 = 0.036;
/// A line at the top right
const CORNER: (f64, f64) = (0.9, 0.075);
/// The box there, with one entry below the other: how large an entry is, what is above and below them, and what is before them
const ENTRY: (f64, f64) = (0.24, 0.052);
const ENTRIES_AROUND: f64 = 0.01;
const BEFORE: f64 = 0.075;
/// With fewer games there is no search in the box, unless some are in categories, and with fewer than that no button for it.
const SEARCHABLE: (usize, usize) = (8, 4);
/// Games between two stops of a turned page
const STOPS: usize = 10;
/// From the box to what is below it
const CORNER_GAP: f64 = 0.015;
/// The row above is this much less opaque, and out of focus.
const ABOVE: f64 = 0.25;
/// A chosen game's page: where its picture goes, where the lines beside it start, how high one is
const PAGE: f64 = 0.13;
const LINES: f64 = 0.68;
/// Where the picture goes at least in an upright window, from the top, and how much all of the page takes there beyond 1
const PAGE_UPRIGHT: f64 = 0.27;
const UPRIGHT_NEEDS: f64 = 0.55;
const LINE: f64 = 0.06;
/// The window around them, above the first and below the last
const AROUND: f64 = 0.016;
/// Of more lines than this, those around the selected one are seen.
const SEEN: usize = 7;
/// The bar for the download of the game on the page, with what is around it
const PART: f64 = 0.035;
/// The bar at the bottom
const SCAN: f64 = 0.016;
/// How long a warning stays
const TOAST: Duration = Duration::from_secs(8);
/// What only says what to do next is gone sooner.
const HINT: Duration = Duration::from_secs(5);

/// How fast things get where they should be: this part of the way is left after a second
const LEFT: f64 = 1e-6;
/// The same for the background's colours, which take longer
const COLOURS_LEFT: f64 = 5e-4;
/// How many seconds a row takes to come up from below the screen, or to go back there
const RISE: f64 = 0.32;
/// The longest that it waits there for its pictures
const PATIENCE: Duration = Duration::from_millis(250);
const FADE: f64 = 0.12;
/// The cartridge that a game is put on: how wide, and how high up the two are once they are one
const CART: f64 = 0.4;
/// How many seconds they take to meet, how long and how far the screen shakes then, and how long they stay
const MEET: f64 = 0.6;
const SHAKE: f64 = 0.3;
const SHAKEN: f64 = 0.012;
const STAY: f64 = 0.15;
/// How many seconds the cartridge's picture takes to rise into the game's from then on, and how soft its edge is
const REVEAL: f64 = 0.5;
const SOFT: f64 = 0.35;
/// From the two as one to their name on a page, and how much of an upright window's height that needs
const CART_BELOW: f64 = 0.015;
const CART_UPRIGHT: f64 = 1.72;
const FRAME: Duration = Duration::from_millis(12);

struct Item {
    kind: Kind,
    name: String,
    /// Those of what it is in, and its own; it stays the same when more games are found.
    id: String,
    children: Vec<usize>,
    games: Vec<usize>,
}

/// How far a row has come up from below the screen (0) to the middle (1), with quadratic easing
#[derive(Clone, Copy, Debug)]
struct Rise {
    from: f64,
    to: f64,
    /// Up to 1
    time: f64,
}

impl Rise {
    const DONE: Rise = Rise { from: 1.0, to: 1.0, time: 1.0 };
    const START: Rise = Rise { from: 0.0, to: 1.0, time: 0.0 };

    fn at(&self) -> f64 {
        self.from + (self.to - self.from) * (1.0 - (1.0 - self.time).powi(2))
    }

    fn turn(&mut self, to: f64) {
        if self.to != to {
            *self = Rise { from: self.at(), to, time: 0.0 };
        }
    }

    /// Is it still on its way?
    fn go_on(&mut self, seconds: f64) -> bool {
        let moving = self.time < 1.0;
        self.time = (self.time + seconds / RISE).min(1.0);
        moving
    }
}

/// A game on its way into the cartridge below it
#[derive(Clone, Copy, Debug, Default)]
struct Insert {
    /// In seconds; None: it is over, or was not begun.
    time: Option<f64>,
    /// How far the two are on their way to each other, up and down
    near: f64,
    /// How far the game is on its way to above the cartridge
    aside: f64,
    /// They met, and nobody was told yet.
    met: bool,
    /// All of it is over, and nobody was told yet.
    done: bool,
}

/// What `Home::inserted` tells once each
#[derive(Debug, PartialEq)]
pub enum Inserted {
    Met,
    Done,
}

struct Level {
    item: usize,
    selected: usize,
    /// Where the highlight is on its way to `selected`
    cursor: f64,
    /// How far the row is moved to the left; None: not placed yet
    scroll: Option<f64>,
    rise: Rise,
}

impl Level {
    fn new(item: usize, selected: usize) -> Level {
        Level { item, selected, cursor: selected as f64, scroll: None, rise: Rise::DONE }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Tile(String),
    Caption(String),
    /// The highlight that goes over a tile
    Glow(String),
    /// These two out of focus
    TileBlur(String),
    GlowBlur(String),
    Head,
    Foot,
    Message,
    Corner,
    /// Of netplay
    Players,
    Update,
    Toast,
    /// The cartridge that a game is put on: what is behind that, and its front
    Cart(bool),
    /// A tile on its way from one picture to another, see `reveal`
    Mixed,
    /// In the place of a tile that is not drawn yet
    Blank,
    /// On a game that is on a server, or only in the cache
    Cloud(Whereabouts),
    /// Below that: what there is of the BIOS files it needs
    Bios(Need),
    /// Below that: it is encrypted. Are there keys that fit?
    Lock(bool),
    /// On a game's page
    Lines,
    Note,
    Path,
    Scan,
    Part,
}

/// A line of a game's page
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    /// In a green bubble after the name, unless it is 0
    pub count: usize,
    pub name: String,
    pub value: String,
    pub note: String,
    /// Left and right change the value, as choosing it does.
    pub turns: bool,
    /// It cannot be chosen now, only read.
    pub grey: bool,
    /// The file that it is about, if that is not the selected game's
    pub path: String,
    /// See `menu::Item::about`, `facts` and `boxed`
    pub about: &'static str,
    pub facts: String,
    pub boxed: Option<(String, bool)>,
    /// Alt sets it back to what is usual.
    pub resets: bool,
}

struct Job {
    key: Key,
    version: String,
    what: What,
}

#[derive(Debug)]
enum What {
    Words { html: String, size: (u32, u32), scale: f32 },
    Tile { picture: Picture, window: bool, blur: bool, side: u32 },
    Cloud { place: Whereabouts, side: u32 },
    Bios { need: Need, side: u32 },
    Lock { opens: bool, side: u32 },
    Blank { side: u32 },
    Cart { label: String, front: bool, size: (u32, u32) },
}

/// What is to be drawn, the last one first
#[derive(Default)]
struct Queue {
    waiting: Vec<Job>,
    /// What is being drawn now: of nothing are two done at once, as the older might be done last.
    drawing: HashSet<Key>,
    over: bool,
}

/// Draws sprites in the background, the newest wish first.
struct Painter {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    done: mpsc::Receiver<(Key, String, Sprite)>,
}

impl Drop for Painter {
    fn drop(&mut self) {
        self.queue().over = true;
        self.queue.1.notify_all();
    }
}

/// The sprites that one job makes
fn draw(artist: &mut menu::Artist, key: Key, what: What) -> Vec<(Key, Sprite)> {
    match (what, key) {
        (What::Words { html, size, scale }, key) => vec![(key, artist.draw(&html, size, scale))],
        (What::Cloud { place, side }, key) => {
            let mut window = artist.draw(r#"<div class="mako-window tile"></div>"#, (side, side), side as f32 / 50.0);
            artwork::cloud(&mut window, place);
            vec![(key, window)]
        }
        (What::Bios { need, side }, key) => {
            let class = if need == Need::Missing { "missing" } else { "available" };
            let text = if need == Need::Hle { "<span>HLE</span>" } else { "" };
            let mut window = artist.draw(&format!(r#"<div class="mako-window tile bios {class}">{text}</div>"#), (side, side), side as f32 / 50.0);
            match need {
                Need::Copy(place) => artwork::cloud(&mut window, place),
                Need::Missing => artwork::cross(&mut window),
                Need::Hle => {}
            }
            vec![(key, window)]
        }
        (What::Lock { opens, side }, key) => {
            let class = if opens { "available" } else { "missing" };
            let mut window = artist.draw(&format!(r#"<div class="mako-window tile bios {class}"></div>"#), (side, side), side as f32 / 50.0);
            artwork::lock(&mut window, opens);
            vec![(key, window)]
        }
        (What::Cart { label, front, size }, key) => vec![(key, artwork::lock_on(&label, front, size))],
        (What::Blank { side }, key) => vec![(key, artist.draw(r#"<div class="mako-window tile"></div>"#, (side, side), side as f32 / 288.0))],
        (What::Tile { picture, window, blur, side }, key) => {
            let window = window.then(|| artist.draw(r#"<div class="mako-window tile"></div>"#, (side, side), side as f32 / 288.0));
            let (tile, glow) = artwork::draw(&picture, window, side);
            let id = if let Key::Tile(id) = &key { id.clone() } else { String::new() };
            let mut all = Vec::new();
            if blur {
                let reach = artwork::blur_reach(side);
                all.extend([(Key::GlowBlur(id.clone()), artwork::blur(&glow, reach)), (Key::TileBlur(id.clone()), artwork::blur(&tile, reach))]);
            }
            all.extend([(Key::Glow(id), glow), (key, tile)]);
            all
        }
    }
}

impl Painter {
    fn new() -> Painter {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let (out, done) = mpsc::channel();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4);
        for _ in 0..threads {
            let (queue, out): (Arc<(Mutex<Queue>, Condvar)>, _) = (queue.clone(), out.clone());
            std::thread::spawn(move || {
                let mut artist = menu::Artist::default();
                loop {
                    let mut q = queue.0.lock().unwrap_or_else(|e| e.into_inner());
                    let job = loop {
                        if q.over {
                            return;
                        }
                        match q.waiting.iter().rposition(|j| !q.drawing.contains(&j.key)) {
                            Some(i) => break q.waiting.remove(i),
                            None => q = queue.1.wait(q).unwrap_or_else(|e| e.into_inner()),
                        }
                    };
                    // Older wishes for the same thing would come later, and replace it.
                    q.waiting.retain(|j| j.key != job.key);
                    q.drawing.insert(job.key.clone());
                    drop(q);
                    let sprites = draw(&mut artist, job.key.clone(), job.what);
                    for (key, sprite) in sprites {
                        if out.send((key, job.version.clone(), sprite)).is_err() {
                            return;
                        }
                    }
                    queue.0.lock().unwrap_or_else(|e| e.into_inner()).drawing.remove(&job.key);
                    queue.1.notify_all();
                }
            });
        }
        Painter { queue, done }
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ask(&self, job: Job) {
        self.queue().waiting.push(job);
        self.queue.1.notify_one();
    }

    /// Has these drawn before all others, the last one first.
    fn prefer(&self, keys: &[Key]) {
        let mut q = self.queue();
        for key in keys {
            if let Some(i) = q.waiting.iter().rposition(|j| j.key == *key) {
                let job = q.waiting.remove(i);
                q.waiting.push(job);
            }
        }
    }
}

/// Both have their colours multiplied by their alpha. `to` is only the rows from `first` on.
/// `tint`: a colour, and how far `from` is on its way to looking unselected, with `TINT` of it
fn blit(to: &mut [u8], width: u32, first: i32, from: &Sprite, x: i32, y: i32, alpha: f64, tint: ([f64; 3], f64)) {
    let much = tint.1.clamp(0.0, 1.0) * TINT;
    let grey = (tint.1.clamp(0.0, 1.0) * GREY * 256.0) as u32;
    let keep = 256 - (much * 256.0) as u32;
    // For alpha it is 255, so that it stays the same.
    let add = [tint.0[0], tint.0[1], tint.0[2], 255.0].map(|c| (c.clamp(0.0, 255.0) * (256 - keep) as f64 / 255.0).round() as u32);
    let alpha = (alpha.clamp(0.0, 1.0) * 256.0) as u32;
    let (w, h, y) = (from.size.0 as i32, from.size.1 as i32, y - first);
    let height = (to.len() / 4 / width.max(1) as usize) as i32;
    let (left, right) = ((-x).clamp(0, w), (width as i32 - x).clamp(0, w));
    if alpha == 0 || left >= right {
        return;
    }
    for row in (-y).clamp(0, h)..(height - y).clamp(0, h) {
        let start = (((row + y) as usize) * width as usize + (left + x) as usize) * 4;
        let source = &from.pixels[((row * w + left) * 4) as usize..((row * w + right) * 4) as usize];
        for (over, under) in source.chunks_exact(4).zip(to[start..].chunks_exact_mut(4)) {
            if over[3] == 0 {
                continue;
            }
            let through = 256 - (over[3] as u32 * alpha / 255);
            // As bright as it looks, by Rec. 709
            let light = (over[0] as u32 * 54 + over[1] as u32 * 183 + over[2] as u32 * 19) >> 8;
            let greyer = |c: usize| (over[c] as u32 * (256 - grey) + light * grey) >> 8;
            let own = [greyer(0), greyer(1), greyer(2), over[3] as u32];
            for c in 0..4 {
                let over = (own[c] * keep + over[3] as u32 * add[c]) >> 8;
                under[c] = ((over * alpha + under[c] as u32 * through) >> 8).min(255) as u8;
            }
        }
    }
}

/// Something that is on the screen: its left and top, how much it is seen, and how much it looks unselected
type Put = (Key, i32, i32, f64, f64);

/// What came of something pressed
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Nothing,
    Moved,
    Opened,
    Closed,
    /// A game: what can be done with it should be shown.
    Chosen,
    /// This line of its page
    Line(usize),
    /// What was chosen in the box at the top right
    Corner(Corner),
    /// The new categories are shown now.
    Updated,
}

/// What is in the box at the top right
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Corner {
    Search,
    Settings,
    Netplay,
    /// Back to the desktop window, if that is where the user came from
    Leave,
}

pub struct Home {
    entries: Vec<Entry>,
    /// The first is the root.
    items: Vec<Item>,
    /// From the root's to the one that is used now
    levels: Vec<Level>,
    /// On their way down, out of sight, with how deep they are
    leaving: Vec<(usize, Level)>,
    /// When the last row was opened, and whether its pictures are there
    opened: Instant,
    ready: bool,
    /// Pictures of the row that may come next
    soon: Vec<String>,
    /// Tiles beyond the edges of the screen
    ahead: Vec<String>,
    /// What can be done with the selected game, which is one of them, and whether that is asked now. It
    /// takes a moment to go.
    lines: Vec<Line>,
    line: usize,
    open: bool,
    /// Where the game was, and where it will be
    /// How much of the game on the page is downloaded, while it is
    part: Option<f64>,
    /// Where the bars for `part` and `scan` are now
    bars: [Option<f64>; 2],
    /// How far the game is on its way to the side
    slide: f64,
    /// Where the lines are: left, top, width, height
    places: Vec<(f64, f64, f64, f64)>,
    /// Where the player was the last time, until those games are found again
    wanted: Option<Vec<String>>,
    /// What was selected last in each category, by the category's id: a game's path, or a category's name
    pub last: HashMap<String, String>,
    pub boxes: Boxes,
    /// Copies of games from servers
    warm: Warm,
    /// The game that was selected last, where it is, and when that was seen
    copy: Option<(PathBuf, (Whereabouts, Option<Need>, Option<bool>), Instant)>,
    /// What a game needs of BIOS files, see `bios::need`
    pub needs: Box<dyn Fn(&Entry) -> Option<Need>>,
    /// Can an encrypted game be played? See `unlock`
    pub opens: Box<dyn Fn(&Entry) -> bool>,
    /// A game on top of a cartridge, see `lockon`
    pub join: Box<dyn Fn(&Entry, &Entry) -> Entry>,
    /// Where in which row two stand as one for the game on top, which is this item otherwise
    joined: Option<(usize, usize, usize)>,
    insert: Insert,
    /// The id of the game whose picture becomes that of two, and since how many seconds
    reveal: Option<(String, f64)>,
    /// Titles of hacks and other files that are shown as one game, by its path
    pub also: HashMap<PathBuf, Vec<String>>,
    /// Games as a search in the background found them, which would change what is on the screen
    pending: Option<Vec<Entry>>,
    /// How far the line about them is folded out
    fold: f64,
    /// The buttons for the box, for search, and with a keyboard for each of its entries
    keys: Keys,
    /// The entry that the cursor is on, while it is in the box
    boxed: Option<Corner>,
    /// `Corner::Leave` is in it.
    pub leaves: bool,
    /// Where the box is: left, top, width, height
    corner: (f64, f64, f64, f64),
    /// What is going on in netplay, instead of its name, and who takes part, with their colours
    netplay: (Option<&'static str>, Vec<(String, [u8; 3])>),
    back: Option<Glyph>,
    prompts: Vec<(Glyph, &'static str)>,
    status: String,
    scan: Option<f64>,
    message: String,
    /// How long each stays, from when it came
    toasts: Vec<(String, Instant, Duration)>,
    painter: Painter,
    /// With when it first came, and what it was made from
    sprites: HashMap<Key, (Sprite, Instant, String)>,
    asked: HashSet<(Key, String)>,
    size: (u32, u32),
    background: Vec<u8>,
    noise: Vec<scheme::Grain>,
    /// The background's colours, which `painted` has if it is done
    colours: Scheme,
    painted: Option<Scheme>,
    /// Of the badges that were looked at
    badges: HashMap<PathBuf, Option<Scheme>>,
    puts: Vec<Put>,
    pixels: Vec<u8>,
    drawn: Option<Instant>,
    /// Something has changed since.
    stale: bool,
    /// The tiles as they were drawn last: level, place in its row, left, top, side
    tiles: Vec<(usize, usize, f64, f64, f64)>,
}

/// What the tree of these games looks like as a list, which the root is the first of
/// What the ids of searches begin with
const SEARCH: &str = "\u{1f}Search ";

/// What was searched for, by the id of the row or of a game in it
fn searched(id: &str) -> Option<&str> {
    id.strip_prefix(SEARCH).map(|rest| rest.split('\u{1f}').next().unwrap_or(rest))
}

/// What the id of a row of games for a cartridge with a slot begins with; then where that is
const LOCK_ON: &str = "\u{1f}LockOn ";

fn slot(id: &str) -> Option<&str> {
    id.strip_prefix(LOCK_ON).map(|rest| rest.split('\u{1f}').next().unwrap_or(rest))
}

/// All that fit into that slot, by their titles
fn fitting(entries: &[Entry]) -> Vec<usize> {
    let mut all: Vec<usize> = (0..entries.len()).filter(|i| entries[*i].system == crate::lockon::SYSTEM && entries[*i].locked_on.is_none()).collect();
    all.sort_by(|a, b| tree::order(&entries[*a].tags.title, &entries[*b].tags.title).then_with(|| entries[*a].path.cmp(&entries[*b].path)));
    all
}

fn items(entries: &[Entry]) -> Vec<Item> {
    let tags: Vec<Tags> = entries.iter().map(|e| e.tags.local()).collect();
    let mut all = Vec::new();
    add(&mut all, entries, &tree::build(&tags), "");
    all
}

fn add(all: &mut Vec<Item>, entries: &[Entry], node: &Node, parent: &str) -> usize {
    let name = match node.kind {
        // Names can be there twice.
        Kind::Game(i) => entries[i].path.to_string_lossy().into_owned(),
        kind => format!("{kind:?} {}", node.name),
    };
    let (at, id) = (all.len(), format!("{parent}\u{1f}{name}"));
    all.push(Item { kind: node.kind, name: node.name.clone(), id: id.clone(), children: Vec::new(), games: if node.kind == Kind::Root { Vec::new() } else { node.games() } });
    let children = node.children.iter().map(|c| add(all, entries, c, &id)).collect();
    all[at].children = children;
    at
}

/// From one picture to another of the same size, from below. `part`: how far that is
fn risen(from: &Sprite, to: &Sprite, part: f64) -> Sprite {
    let (row, high) = ((from.size.0 * 4) as usize, from.size.1.max(1) as f64);
    // Their upper thirds are the same.
    let edge = 1.0 - part * (2.0 / 3.0 + SOFT);
    let mut pixels = from.pixels.clone();
    for (y, (to, from)) in pixels.chunks_exact_mut(row).zip(to.pixels.chunks_exact(row)).enumerate() {
        let near = ((y as f64 / high - edge) / SOFT).clamp(0.0, 1.0);
        let much = (near * near * (3.0 - 2.0 * near) * 256.0) as u32;
        for (a, b) in to.iter_mut().zip(from) {
            *a = ((*a as u32 * (256 - much) + *b as u32 * much) / 256) as u8;
        }
    }
    Sprite { size: from.size, pixels }
}

fn approach(now: &mut f64, to: f64, seconds: f64) -> bool {
    let before = *now;
    *now = to + (*now - to) * LEFT.powf(seconds);
    if (*now - to).abs() < 0.0015 {
        *now = to;
    }
    before != *now
}

/// How opaque a sharp picture is, and the blurred one over it: together as much as one of them
/// would be. `part`: how far it is from sharp to blurred
fn out_of_focus(alpha: f64, part: f64) -> (f64, f64) {
    let blurred = alpha * part * part * (3.0 - 2.0 * part);
    (if blurred < 1.0 { (alpha - blurred) / (1.0 - blurred) } else { 0.0 }, blurred)
}

/// In a row that fits on the screen: how far a picture makes room for the selected one, from -1 to 1,
/// and how far the highlight is from it. That goes out at one end and comes in at the other.
fn round_the_ends(place: f64, cursor: f64, count: f64) -> (f64, f64) {
    let aside = |cursor: f64| (place - cursor).clamp(-1.0, 1.0);
    let (last, period) = (count - 1.0, count + EDGE);
    // On the way from one end to the other all of them move over.
    let (other, part) = if cursor < 0.0 { (cursor + period, -cursor / (1.0 + EDGE)) } else if cursor > last { (cursor - period, (cursor - last) / (1.0 + EDGE)) } else { (cursor, 0.0) };
    (aside(cursor) + (aside(other) - aside(cursor)) * part.min(1.0), (place - cursor).abs().min((place - other).abs()))
}

/// The buttons for what is in the box at the top right
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keys {
    /// Puts the cursor into it
    pub enter: Option<Glyph>,
    pub search: Option<Glyph>,
    pub settings: Option<Glyph>,
    pub netplay: Option<Glyph>,
}

impl Home {
    pub fn new(boxes: Boxes, warm: Warm, wanted: Vec<String>) -> Home {
        let mut home = Home {
            entries: Vec::new(), items: Vec::new(), levels: Vec::new(), leaving: Vec::new(), opened: Instant::now(), ready: false, soon: Vec::new(), ahead: Vec::new(), lines: Vec::new(), line: 0, open: false, part: None, bars: [None; 2], slide: 0.0, places: Vec::new(), wanted: Some(wanted).filter(|w| !w.is_empty()), last: HashMap::new(), boxes, warm, copy: None, needs: Box::new(|_| None), opens: Box::new(|_| false), join: Box::new(|game, _| game.clone()), joined: None, insert: Insert::default(), reveal: None,
            pending: None, also: HashMap::new(), fold: 0.0, keys: Keys::default(), boxed: None, leaves: false, corner: Default::default(), netplay: Default::default(), back: None, puts: Vec::new(), toasts: Vec::new(),
            prompts: Vec::new(), status: String::new(), scan: None, message: String::new(), painter: Painter::new(), sprites: HashMap::new(), asked: HashSet::new(),
            size: (0, 0), background: Vec::new(), noise: Vec::new(), colours: look::now().scheme(), painted: None, badges: HashMap::new(), pixels: Vec::new(), drawn: None, stale: true, tiles: Vec::new(),
        };
        home.set_games(Vec::new());
        home
    }

    /// The player stays where they are as far as that is still there.
    pub fn set_games(&mut self, entries: Vec<Entry>) {
        let place = self.wanted.clone().unwrap_or_else(|| self.place());
        let before = self.selected().map(|e| e.path.clone());
        self.items = items(&entries);
        self.entries = entries;
        self.joined = None;
        self.pending = None;
        self.levels = vec![Level::new(0, 0)];
        for (i, id) in place.iter().enumerate() {
            self.join_as(id);
            let last = self.levels.last_mut().expect("the root's at least");
            let Some(at) = self.items[last.item].children.iter().position(|c| self.items[*c].id == *id) else { break };
            (last.selected, last.cursor) = (at, at as f64);
            let child = self.items[last.item].children[at];
            if i + 1 == place.len() {
                self.wanted = None;
            } else if let Some(term) = searched(&place[i + 1]) {
                let Some(found) = self.find(term) else { break };
                self.levels.push(Level::new(found, 0));
            } else if let Some(cart) = slot(&place[i + 1]) {
                let Some(row) = self.row_for(std::path::Path::new(cart)) else { break };
                self.levels.push(Level::new(row, 0));
            } else if !self.items[child].children.is_empty() {
                self.levels.push(Level::new(child, self.last_in(child)));
            }
        }
        (self.leaving, self.stale) = (Vec::new(), true);
        if self.open {
            // Its series may have been edited.
            let now = before;
            if self.selected().map(|e| &e.path) != now.as_ref() && !now.is_some_and(|p| self.go_to(&p)) {
                (self.open, self.slide) = (false, 0.0);
            }
        }
    }

    /// Where the player was in a category the last time; its start if that is not there any more
    fn last_in(&self, category: usize) -> usize {
        let Item { id, children, .. } = &self.items[category];
        let Some(last) = self.last.get(id) else { return 0 };
        children.iter().position(|c| self.items[*c].id.strip_prefix(id.as_str()).and_then(|n| n.strip_prefix('\u{1f}')) == Some(last)).unwrap_or(0)
    }

    /// Keeps what is selected at this depth for the next time.
    fn remember(&mut self, depth: usize) {
        let Some(level) = self.levels.get(depth) else { return };
        let Item { id, children, .. } = &self.items[level.item];
        let name = children.get(level.selected).and_then(|c| self.items[*c].id.strip_prefix(id.as_str())?.strip_prefix('\u{1f}'));
        // Searches are not categories.
        if let Some(name) = name.filter(|_| level.item != 0 && searched(id).is_none() && self.joined.is_none()) {
            self.last.insert(id.clone(), name.into());
        }
    }

    /// Selects a game, wherever it is.
    fn go_to(&mut self, game: &std::path::Path) -> bool {
        fn way(items: &[Item], entries: &[Entry], at: usize, game: &std::path::Path) -> Option<Vec<usize>> {
            items[at].children.iter().enumerate().find_map(|(i, &child)| match items[child].kind {
                Kind::Game(e) => (entries[e].path == game).then(|| vec![i]),
                _ => way(items, entries, child, game).map(|mut rest| {
                    rest.insert(0, i);
                    rest
                }),
            })
        }
        let Some(way) = way(&self.items, &self.entries, 0, game) else { return false };
        let (mut item, mut levels) = (0, Vec::new());
        for at in way {
            levels.push(Level { selected: at, cursor: at as f64, ..Level::new(item, 0) });
            item = self.items[item].children[at];
        }
        (self.levels, self.leaving, self.stale) = (levels, Vec::new(), true);
        self.remember(self.levels.len() - 1);
        true
    }

    /// Games that nobody waits for: if they change this row or one above it, the player is asked.
    pub fn offer(&mut self, entries: Vec<Entry>) {
        let new = items(&entries);
        let row = |items: &[Item], at: usize| items[at].children.iter().map(|c| items[*c].id.clone()).collect::<Vec<_>>();
        let mut at = 0;
        let same = self.levels.iter().all(|level| {
            // This level's place in the new tree
            let id = &self.items[level.item].id;
            if let Some(term) = searched(id) {
                let paths = self.items[level.item].games.iter().map(|g| &self.entries[*g].path);
                return paths.eq(self.matching(term, &entries).into_iter().map(|g| &entries[g].path));
            }
            if slot(id).is_some() {
                return fitting(&self.entries).iter().map(|g| &self.entries[*g].path).eq(fitting(&entries).iter().map(|g| &entries[*g].path));
            }
            if level.item != 0 {
                let Some(found) = new[at].children.iter().copied().find(|c| new[*c].id == *id) else { return false };
                at = found;
            }
            row(&self.items, level.item) == row(&new, at)
        });
        if same || self.is_empty() {
            self.set_games(entries);
        } else {
            (self.pending, self.stale) = (Some(entries), true);
        }
    }

    /// The games with all these words in their title or in that of one of their hacks, also in another script that is read so
    fn matching(&self, term: &str, entries: &[Entry]) -> Vec<usize> {
        // Also "über" for a title with "ueber"
        let words: Vec<(String, String, Option<Word>)> = term.split_whitespace().map(|w| (tree::plain(w), tree::plain(&without_umlauts(w)), Word::new(w))).filter(|w| !w.0.is_empty()).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let is_in = |title: &str| {
            let (title, read) = (tree::plain(title), Title::new(title));
            words.iter().all(|(plain, long, said)| title.contains(plain) || title.contains(long) || read.as_ref().zip(said.as_ref()).is_some_and(|(t, w)| t.has(w)))
        };
        // Those that begin with it come first.
        let start: String = words.iter().map(|w| w.0.as_str()).collect();
        let said = Word::new(&term.split_whitespace().collect::<String>());
        let is_later = |title: &str| !tree::plain(title).starts_with(&start) && !Title::new(title).zip(said.as_ref()).is_some_and(|(t, w)| t.starts_with(w));
        let found = entries.iter().enumerate().filter(|(_, e)| is_in(&e.tags.title) || self.also.get(&e.path).is_some_and(|a| a.iter().any(|t| is_in(t))));
        let mut all: Vec<(bool, usize)> = found.map(|(i, e)| (is_later(&e.tags.title), i)).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| tree::order(&entries[a.1].tags.title, &entries[b.1].tags.title)));
        all.into_iter().map(|a| a.1).collect()
    }

    /// A row of them. None: there are none.
    fn find(&mut self, term: &str) -> Option<usize> {
        let games = self.matching(term, &self.entries);
        if games.is_empty() {
            return None;
        }
        let id = format!("{SEARCH}{term}");
        let first = self.items.len();
        self.items.extend(games.iter().map(|&g| {
            let entry = &self.entries[g];
            Item { kind: Kind::Game(g), name: entry.tags.title.clone(), id: format!("{id}\u{1f}{}", entry.path.display()), children: Vec::new(), games: vec![g] }
        }));
        self.items.push(Item { kind: Kind::Search, name: term.into(), id, children: (first..self.items.len()).collect(), games });
        Some(self.items.len() - 1)
    }

    /// Opens a row of the games that are called so. False: there are none.
    pub fn search(&mut self, term: &str) -> bool {
        // Also among those that came meanwhile
        if let Some(games) = self.pending.take() {
            self.set_games(games);
        }
        let Some(found) = self.find(term) else { return false };
        // Not one search above another
        if self.levels.last().is_some_and(|l| self.items[l.item].kind == Kind::Search) {
            self.leave(self.levels.len() - 1);
        }
        let mut level = Level { rise: Rise { to: 0.0, ..Rise::START }, ..Level::new(found, 0) };
        level.rise.turn(1.0);
        self.levels.push(level);
        (self.opened, self.ready, self.wanted, self.stale) = (Instant::now(), false, None, true);
        true
    }

    /// A row of what can be put on top of this cartridge. None: it is not there.
    fn row_for(&mut self, cart: &std::path::Path) -> Option<usize> {
        let at = self.entries.iter().position(|e| e.path == cart && e.chip.is_some())?;
        let mut games = fitting(&self.entries);
        // Those that it was made for come first.
        let cart_title = self.entries[at].tags.title.clone();
        games.sort_by_key(|g| !crate::lockon::is_meant(&cart_title, &self.entries[*g].tags.title));
        let id = format!("{LOCK_ON}{}", cart.display());
        let first = self.items.len();
        self.items.extend(games.iter().map(|&g| {
            let entry = &self.entries[g];
            Item { kind: Kind::Game(g), name: entry.tags.title.clone(), id: format!("{id}\u{1f}{}", entry.path.display()), children: Vec::new(), games: vec![g] }
        }));
        self.items.push(Item { kind: Kind::LockOn, name: self.entries[at].tags.title.clone(), id, children: (first..self.items.len()).collect(), games });
        Some(self.items.len() - 1)
    }

    /// From the page of a cartridge with a slot: opens that row. False: it has none.
    pub fn lock_on(&mut self) -> bool {
        let Some(cart) = self.selected().map(|e| e.path.clone()) else { return false };
        let Some(row) = self.row_for(&cart) else { return false };
        let mut level = Level { rise: Rise { to: 0.0, ..Rise::START }, ..Level::new(row, self.last_in(row)) };
        level.rise.turn(1.0);
        self.levels.push(level);
        (self.open, self.opened, self.ready, self.wanted, self.stale) = (false, Instant::now(), false, None, true);
        true
    }

    /// Is the player in such a row?
    pub fn is_locking_on(&self) -> bool {
        self.levels.last().is_some_and(|l| self.items[l.item].kind == Kind::LockOn)
    }

    /// There the selected game goes into the cartridge, before it becomes one with it. See `inserted`
    pub fn insert(&mut self) {
        if self.is_locking_on() {
            (self.insert, self.stale) = (Insert { time: Some(0.0), ..Default::default() }, true);
        }
    }

    pub fn is_inserting(&self) -> bool {
        self.insert.time.is_some() || self.insert.done
    }

    /// What has happened since the last time
    pub fn inserted(&mut self) -> Option<Inserted> {
        if std::mem::take(&mut self.insert.met) {
            return Some(Inserted::Met);
        }
        std::mem::take(&mut self.insert.done).then_some(Inserted::Done)
    }

    /// There the selected game becomes one with the cartridge.
    pub fn join_selected(&mut self) {
        let Some(level) = self.levels.last().filter(|_| self.is_locking_on() && self.joined.is_none()) else { return };
        let (row, at) = (level.item, level.selected);
        let Some(both) = self.joined_at(row, at) else { return };
        self.put_joined(row, at, both);
        self.reveal = self.joined.map(|j| (self.items[j.2].id.clone(), 0.0));
    }

    /// The selected game's picture, once the one that it becomes is drawn
    fn drawn_for_two(&self) -> Option<&Sprite> {
        let (row, at, _) = self.joined?;
        let id = &self.items[*self.items[row].children.get(at)?].id;
        // Until then it has that of the game alone: see `put_joined`.
        self.sprites.get(&Key::Tile(id.clone())).filter(|s| !s.2.is_empty()).map(|s| &s.0)
    }

    fn joined_at(&self, row: usize, at: usize) -> Option<Entry> {
        let cart = self.entries.iter().find(|e| Some(&*e.path.to_string_lossy()) == slot(&self.items[row].id))?;
        let Kind::Game(game) = self.items[*self.items[row].children.get(at)?].kind else { return None };
        Some((self.join)(&self.entries[game], cart))
    }

    fn put_joined(&mut self, row: usize, at: usize, both: Entry) {
        let (game, id) = (self.entries.len(), format!("{}\u{1f}{}", self.items[row].id, both.path.display()));
        let old = self.items[row].children[at];
        // What is there of the game on top stays until the new picture is drawn.
        let before = self.items[old].id.clone();
        for key in [Key::Tile, Key::Glow, Key::Caption] {
            if let Some((sprite, since, _)) = self.sprites.get(&key(before.clone())) {
                let same = (Sprite { size: sprite.size, pixels: sprite.pixels.clone() }, *since, String::new());
                self.sprites.entry(key(id.clone())).or_insert(same);
            }
        }
        self.items.push(Item { kind: Kind::Game(game), name: both.tags.title.clone(), id, children: Vec::new(), games: vec![game] });
        self.entries.push(both);
        self.items[row].children[at] = self.items.len() - 1;
        (self.joined, self.copy, self.stale) = (Some((row, at, old)), None, true);
    }

    /// If this is the id of two games as one, they become that in the row that was opened last.
    fn join_as(&mut self, id: &str) {
        let Some(row) = self.levels.last().map(|l| l.item).filter(|_| self.is_locking_on() && self.joined.is_none()) else { return };
        let Some(path) = id.strip_prefix(&self.items[row].id).and_then(|p| p.strip_prefix('\u{1f}')).map(PathBuf::from) else { return };
        for at in 0..self.items[row].children.len() {
            if let Some(both) = self.joined_at(row, at).filter(|b| b.path == path) {
                return self.put_joined(row, at, both);
            }
        }
    }

    /// The game on top is one of its own again.
    pub fn part(&mut self) {
        let Some((row, at, old)) = self.joined.take() else { return };
        self.reveal = None;
        self.items[row].children[at] = old;
        // They were the last ones to come.
        self.items.pop();
        self.entries.pop();
        (self.copy, self.stale) = (None, true);
    }

    /// Something went wrong that the player should know.
    pub fn warn(&mut self, text: String) {
        self.toast(text, TOAST);
    }

    /// What to do next
    pub fn hint(&mut self, text: String) {
        self.toast(text, HINT);
    }

    fn toast(&mut self, text: String, stays: Duration) {
        self.toasts.push((text, Instant::now(), stays));
        self.stale = true;
    }

    /// What is selected on each level, to be here again the next time
    pub fn place(&self) -> Vec<String> {
        self.levels.iter().filter_map(|l| self.items[l.item].children.get(l.selected)).map(|c| self.items[*c].id.clone()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Who takes part in netplay, and what there is in place of its name
    pub fn set_netplay(&mut self, state: Option<&'static str>, players: Vec<(String, [u8; 3])>) {
        let new = (state, players);
        if self.netplay != new {
            (self.netplay, self.stale) = (new, true);
        }
    }

    /// `buttons`: to choose, to go back. `status`: what goes on. `scan`: how
    /// far that is, up to 1. `message`: instead
    /// of games
    pub fn say(&mut self, [accept, back]: [Glyph; 2], keys: Keys, status: String, scan: Option<f64>, message: String) {
        let mut prompts = Vec::new();
        if !self.is_empty() {
            prompts.push((accept, t!("Select")));
        }
        // While there is something to update, that is what the button is for.
        if self.boxed.is_some() || self.open || self.is_deeper() && self.pending.is_none() {
            prompts.push((back.clone(), t!("Back")));
        }
        let back = Some(back);
        if (&prompts, &status, &message, &keys, &back, scan) != (&self.prompts, &self.status, &self.message, &self.keys, &self.back, self.scan) {
            (self.prompts, self.status, self.message, self.keys, self.back, self.scan, self.stale) = (prompts, status, message, keys, back, scan, true);
        }
    }

    /// The general colour has changed.
    pub fn repaint(&mut self) {
        self.sprites.clear();
        self.asked.clear();
        // What is still being drawn is in the old one.
        self.painter = Painter::new();
        self.stale = true;
    }

    /// Of the games in the cache, how large each is: its largest file
    pub fn cached_sizes(&self) -> Vec<u64> {
        self.entries.iter().filter_map(|e| self.warm.size(&e.path)).collect()
    }

    /// Something else was on the screen. The bars are where they should be at once.
    pub fn show_again(&mut self) {
        self.bars = [None; 2];
        self.redraw();
    }

    pub fn redraw(&mut self) {
        // Whether the game is here may be what is new.
        (self.stale, self.drawn, self.copy) = (true, None, None);
    }

    pub fn is_deeper(&self) -> bool {
        self.levels.len() > 1 || self.open
    }

    /// Another file of the same game stands for it from now on.
    pub fn replace(&mut self, game: &std::path::Path, by: Entry) {
        let Some(at) = self.entries.iter().position(|e| e.path == game) else { return };
        for item in self.items.iter_mut().filter(|i| i.kind == Kind::Game(at)) {
            if let Some((parent, _)) = item.id.rsplit_once('\u{1f}') {
                item.id = format!("{parent}\u{1f}{}", by.path.display());
            }
        }
        let (old, new) = (game.to_string_lossy(), by.path.to_string_lossy());
        self.last.values_mut().filter(|l| **l == old).for_each(|l| *l = new.to_string());
        if let Some(also) = self.also.remove(game) {
            self.also.insert(by.path.clone(), also);
        }
        // The row of what can be put on it
        let (row, now) = (format!("{LOCK_ON}{old}"), format!("{LOCK_ON}{new}"));
        for item in &mut self.items {
            if let Some(rest) = item.id.strip_prefix(&row).filter(|r| r.is_empty() || r.starts_with('\u{1f}')) {
                item.id = format!("{now}{rest}");
            }
        }
        self.entries[at] = by;
        (self.stale, self.copy) = (true, None);
    }

    /// The selected game; None: it is a category.
    pub fn selected(&self) -> Option<&Entry> {
        let level = self.levels.last()?;
        match self.items.get(*self.items.get(level.item)?.children.get(level.selected)?)?.kind {
            Kind::Game(i) => self.entries.get(i),
            _ => None,
        }
    }

    /// What is selected. Publishers say little without their console: "NES (Hudson)"
    fn heading(&self) -> String {
        // What the two will be called
        if let (true, None, Some(game), Some(level)) = (self.is_locking_on(), self.joined, self.selected(), self.levels.last()) {
            return crate::lockon::title(&game.tags.title, &self.items[level.item].name);
        }
        let below = self.levels.last().and_then(|l| self.items[l.item].children.get(l.selected)).copied();
        self.levels.iter().skip(1).map(|l| l.item).chain(below).fold(String::new(), |before, item| {
            let Item { kind, name, .. } = &self.items[item];
            match kind {
                Kind::Publisher if !before.is_empty() => format!("{before} ({name})"),
                _ => name.clone(),
            }
        })
    }

    pub fn is_on_page(&self) -> bool {
        self.open
    }

    /// Shows what can be done with the selected game, or shows it anew.
    pub fn show_lines(&mut self, lines: Vec<Line>, part: Option<f64>) {
        if !self.open && self.slide == 0.0 {
            // Those of the page before would be seen until its own are drawn.
            self.sprites.retain(|key, _| !matches!(key, Key::Lines | Key::Note | Key::Path));
        }
        // Still the same one, though it may have lost its star. When that is gone: the first
        let name = |l: &Line| l.name.trim_end_matches('*').to_string();
        let before = self.lines.get(self.line).filter(|_| self.open).map(name);
        self.line = before.and_then(|b| lines.iter().position(|l| name(l) == b)).unwrap_or(0);
        if !self.open {
            self.bars[0] = None;
        }
        (self.lines, self.part, self.open, self.stale) = (lines, part, true, true);
        // It may just have become one that is kept.
        self.copy = None;
    }

    /// Of the page, in sight
    fn first_line(&self) -> usize {
        self.line.saturating_sub(SEEN / 2).min(self.lines.len().saturating_sub(SEEN))
    }

    pub fn point_at_line(&mut self, line: usize) {
        self.line = line.min(self.lines.len().saturating_sub(1));
    }

    fn act_on_page(&mut self, action: Action) -> Outcome {
        let count = self.lines.len();
        let under = |x: i32, y: i32, places: &[(f64, f64, f64, f64)]| {
            let (x, y) = (x as f64, y as f64);
            places.iter().position(|p| (p.0..p.0 + p.2).contains(&x) && (p.1..p.1 + p.3).contains(&y))
        };
        let before = self.line;
        match action {
            Action::Up => self.line = (self.line + count - 1) % count.max(1),
            Action::Down => self.line = (self.line + 1) % count.max(1),
            Action::Accept | Action::Done if count > 0 => return Outcome::Line(self.line),
            Action::Hover(x, y) => self.line = under(x as i32, y as i32, &self.places).map_or(self.line, |n| self.first_line() + n),
            Action::Click(x, y) => {
                if let Some(line) = under(x as i32, y as i32, &self.places) {
                    let line = self.first_line() + line;
                    self.line = line;
                    return Outcome::Line(line);
                }
            }
            Action::Left | Action::Right if self.lines.get(self.line).is_some_and(|l| l.turns) => return Outcome::Line(self.line),
            Action::Back => {
                self.open = false;
                self.part();
                return Outcome::Closed;
            }
            _ => {}
        }
        if self.line == before { Outcome::Nothing } else { Outcome::Moved }
    }

    fn current(&mut self) -> &mut Level {
        self.levels.last_mut().expect("the root's at least")
    }

    pub fn handle(&mut self, action: Action) -> Outcome {
        // That takes only a second.
        if self.is_inserting() {
            return Outcome::Nothing;
        }
        let outcome = self.act(action);
        if !matches!(outcome, Outcome::Nothing | Outcome::Corner(_)) && self.boxed.is_none() {
            // From here on the player decides.
            (self.wanted, self.stale) = (None, true);
        }
        match outcome {
            Outcome::Moved | Outcome::Chosen if self.boxed.is_none() => self.remember(self.levels.len() - 1),
            Outcome::Opened => self.remember(self.levels.len() - 2),
            _ => {}
        }
        outcome
    }

    fn has_folders(&self) -> bool {
        self.items.iter().skip(1).any(|i| !matches!(i.kind, Kind::Game(_) | Kind::Search | Kind::LockOn))
    }

    /// What is in the box now
    fn in_corner(&self) -> Vec<Corner> {
        let search = !self.open && (self.entries.len() >= SEARCHABLE.0 || self.has_folders());
        search.then_some(Corner::Search).into_iter().chain([Corner::Settings, Corner::Netplay]).chain(self.leaves.then_some(Corner::Leave)).collect()
    }

    /// While the cursor is in the box at the top right
    fn act_in_corner(&mut self, action: Action, at: Corner) -> Outcome {
        let all = self.in_corner();
        let at = all.iter().position(|c| *c == at).unwrap_or(0);
        let to = match action {
            Action::Up => at.saturating_sub(1),
            Action::Down if at + 1 < all.len() => at + 1,
            Action::Accept | Action::Done => {
                self.boxed = None;
                return Outcome::Corner(all[at]);
            }
            // Down from the last one leads out of it, to what is below.
            Action::Back | Action::Alt | Action::Down => {
                (self.boxed, self.stale) = (None, true);
                return Outcome::Closed;
            }
            _ => at,
        };
        self.boxed = Some(all[to]);
        self.stale |= to != at;
        if to == at { Outcome::Nothing } else { Outcome::Moved }
    }

    fn corner_at(&self, x: i32, y: i32) -> Option<Corner> {
        let (left, top, width, height) = self.corner;
        let (x, y) = (x as f64 - left, y as f64 - top);
        let unit = menu::unit(self.size);
        let at = ((y / unit / menu::closer(self.size) - ENTRIES_AROUND) / ENTRY.1).max(0.0) as usize;
        let all = self.in_corner();
        ((0.0..width).contains(&x) && (0.0..height).contains(&y)).then(|| all[at.min(all.len() - 1)])
    }

    fn act(&mut self, action: Action) -> Outcome {
        match action {
            Action::Click(x, y) => {
                if let Some(at) = self.corner_at(x, y) {
                    return self.act_in_corner(Action::Accept, at);
                }
                self.boxed = None;
            }
            Action::Hover(..) => {}
            Action::Type(key @ ('c' | 'C' | 'n' | 'N')) => {
                self.boxed = None;
                return Outcome::Corner(if matches!(key, 'c' | 'C') { Corner::Settings } else { Corner::Netplay });
            }
            // Erase/Delete/Alt2
            Action::Erase | Action::Type('s' | 'S') => {
                self.boxed = None;
                let can = !self.open && self.entries.len() >= SEARCHABLE.1;
                return if can { Outcome::Corner(Corner::Search) } else { Outcome::Nothing };
            }
            _ => {
                if let Some(at) = self.boxed {
                    return self.act_in_corner(action, at);
                }
                if action == Action::Alt {
                    (self.boxed, self.stale) = (Some(Corner::Settings), true);
                    return Outcome::Moved;
                }
            }
        }
        if self.open {
            return self.act_on_page(action);
        }
        if !matches!(action, Action::Hover(..)) {
            self.part();
        }
        let level = self.levels.last().expect("the root's at least");
        let (count, selected) = (self.items[level.item].children.len(), level.selected);
        match action {
            Action::Left | Action::Right if count > 1 => {
                let right = action == Action::Right;
                // Past an end it goes on in the same direction, and the other end comes from there.
                if selected == if right { count - 1 } else { 0 } {
                    let round = if right { -1.0 } else { 1.0 } * (count as f64 + EDGE);
                    let long = self.is_long(count);
                    let level = self.current();
                    level.cursor += round;
                    level.scroll = level.scroll.map(|s| if long { s + round * STEP } else { s });
                }
                self.current().selected = (selected + if right { 1 } else { count - 1 }) % count;
                Outcome::Moved
            }
            Action::PageUp | Action::PageDown if count > 0 => {
                let stops = self.stops(level.item);
                let to = if action == Action::PageUp { stops.into_iter().rev().find(|s| *s < selected) } else { stops.into_iter().find(|s| *s > selected) };
                match to {
                    Some(to) => {
                        self.current().selected = to;
                        Outcome::Moved
                    }
                    None => Outcome::Nothing,
                }
            }
            Action::Accept | Action::Done | Action::Down if count > 0 => {
                let child = self.items[level.item].children[selected];
                match self.items[child].kind {
                    // Down only leads to rows.
                    Kind::Game(_) if action == Action::Down => Outcome::Nothing,
                    Kind::Game(_) => Outcome::Chosen,
                    _ => {
                        // Back to where they were in it, if it has not gone yet
                        let depth = self.levels.len();
                        let back = self.leaving.iter().position(|l| l.0 == depth && l.1.item == child).map(|i| self.leaving.remove(i).1);
                        let mut level = back.unwrap_or_else(|| Level { rise: Rise { to: 0.0, ..Rise::START }, ..Level::new(child, self.last_in(child)) });
                        level.rise.turn(1.0);
                        self.levels.push(level);
                        (self.opened, self.ready) = (Instant::now(), false);
                        Outcome::Opened
                    }
                }
            }
            Action::Back if self.pending.is_some() => {
                let games = self.pending.take().expect("there are some");
                self.set_games(games);
                self.levels = vec![Level::new(0, 0)];
                Outcome::Updated
            }
            // The row of what goes on a cartridge has nothing above it.
            Action::Up if self.is_locking_on() => Outcome::Nothing,
            Action::Back | Action::Up if self.is_deeper() => {
                self.leave(self.levels.len() - 1);
                Outcome::Closed
            }
            Action::Click(x, y) => {
                let (x, y) = (x as f64, y as f64);
                let Some(&(level, place, ..)) = self.tiles.iter().find(|t| (t.2..t.2 + t.4).contains(&x) && (t.3..t.3 + t.4).contains(&y)) else { return Outcome::Nothing };
                if level + 1 < self.levels.len() {
                    self.leave(level + 1);
                    return Outcome::Closed;
                }
                if place == selected {
                    return self.act(Action::Accept);
                }
                self.current().selected = place;
                Outcome::Moved
            }
            _ => Outcome::Nothing,
        }
    }

    /// Where turning a page leads to in the row of this item: the first and the last entry, and where each letter begins. What
    /// is not in the order of the alphabet (games are in that of their dates) has a stop every so often instead.
    fn stops(&self, item: usize) -> Vec<usize> {
        let (children, item_of_row) = (&self.items[item].children, item);
        let letter = |place: usize| {
            let item = &self.items[children[place]];
            let named = self.items[item_of_row].kind == Kind::LockOn || matches!(item.kind, Kind::Series | Kind::Subseries | Kind::License | Kind::Publisher);
            named.then(|| tree::letter(&item.name))
        };
        let mut stops: Vec<usize> = Vec::new();
        for place in 0..children.len() {
            let first = place == 0 || letter(place) != letter(place - 1);
            let far = letter(place).is_none() && stops.last().is_some_and(|s| place - s >= STOPS);
            if first || far || place + 1 == children.len() {
                stops.push(place);
            }
        }
        stops
    }

    /// Lets go of the rows from this one on.
    fn leave(&mut self, first: usize) {
        for (i, mut level) in self.levels.split_off(first).into_iter().enumerate() {
            level.rise.turn(0.0);
            self.leaving.push((first + i, level));
        }
    }

    /// How many rows' heights the one at this depth is above where it was opened
    fn above(&self, depth: usize) -> f64 {
        let all = || self.levels.iter().enumerate().chain(self.leaving.iter().map(|l| (l.0, &l.1)));
        let deepest = all().map(|l| l.0).max().unwrap_or(0);
        (depth + 1..=deepest).map(|d| all().filter(|l| l.0 == d).map(|l| l.1.rise.at()).fold(0.0, f64::max)).sum()
    }

    /// The window's width
    fn wide(&self) -> f64 {
        self.size.0 as f64 / menu::unit(self.size)
    }

    /// Does a row of so many not fit on the screen?
    fn is_long(&self, count: usize) -> bool {
        let wide = self.wide();
        STEP * count.saturating_sub(1) as f64 + TILE + 2.0 * GAP > wide - 2.0 * MARGIN
    }

    /// How far a row should be moved: the selected tile is in the middle if there are more than fit.
    fn target(&self, level: &Level, wide: f64) -> f64 {
        let last = self.items[level.item].children.len().saturating_sub(1);
        let width = STEP * last as f64 + TILE;
        // Those before and after the selected one are further out.
        let (before, after) = (if level.selected > 0 { GAP } else { 0.0 }, if level.selected < last { GAP } else { 0.0 });
        if width + 2.0 * GAP <= wide - 2.0 * MARGIN {
            return (width - wide) / 2.0;
        }
        let (least, most) = (-MARGIN - before, width + after + MARGIN - wide);
        // At an end, a row that only just does not fit may do so after all.
        if most <= least {
            return (least + most) / 2.0;
        }
        (level.selected as f64 * STEP + TILE / 2.0 - wide / 2.0).clamp(least, most)
    }

    /// Moves everything on. Is there anything still moving?
    fn animate(&mut self, seconds: f64) -> bool {
        let wide = self.wide();
        // A row stays below the screen until its pictures are there: they should not only appear halfway.
        let waits = !self.ready && self.opened.elapsed() < PATIENCE;
        let mut moving = false;
        for level in self.levels.iter_mut().chain(self.leaving.iter_mut().map(|l| &mut l.1)) {
            moving |= if waits && level.rise.to == 1.0 && level.rise.time == 0.0 { true } else { level.rise.go_on(seconds) };
        }
        self.leaving.retain(|l| l.1.rise.time < 1.0);
        moving |= approach(&mut self.slide, if self.open { 1.0 } else { 0.0 }, seconds);
        if let Some(time) = &mut self.insert.time {
            let before = *time;
            *time += seconds;
            let (time, all) = (*time, MEET + SHAKE + STAY);
            // First the game goes above the slot, slower and slower, then the two go for each other, faster and faster.
            let part = (time / MEET).min(1.0);
            (self.insert.near, self.insert.aside) = (part.powi(3), 1.0 - (1.0 - part).powi(3));
            self.insert.met |= before < MEET && time >= MEET;
            if time >= all {
                (self.insert.time, self.insert.done) = (None, true);
            }
            moving = true;
        } else if self.slide == 1.0 {
            (self.insert.near, self.insert.aside) = (0.0, 0.0);
        } else if !self.open && !self.insert.done {
            moving |= approach(&mut self.insert.near, 0.0, seconds);
            moving |= approach(&mut self.insert.aside, 0.0, seconds);
        }
        let drawn = self.drawn_for_two().is_some();
        // That begins when the two meet.
        if let Some((_, time)) = self.reveal.as_mut().filter(|_| drawn && self.insert.time.is_none_or(|t| t >= MEET)) {
            *time += seconds;
            if *time >= REVEAL {
                self.reveal = None;
            }
            moving = true;
        }
        moving |= approach(&mut self.fold, if self.pending.is_some() && !self.open { 1.0 } else { 0.0 }, seconds);
        let targets: Vec<f64> = self.levels.iter().map(|l| self.target(l, wide)).collect();
        for (level, target) in self.levels.iter_mut().zip(targets) {
            moving |= approach(level.scroll.get_or_insert(target), target, seconds);
            let selected = level.selected as f64;
            moving |= approach(&mut level.cursor, selected, seconds);
        }
        moving | self.recolour(seconds)
    }

    /// Goes on towards the colours of where the player is. Is it still on its way?
    fn recolour(&mut self, seconds: f64) -> bool {
        let to = self.scheme();
        if self.colours == to {
            return false;
        }
        let left = COLOURS_LEFT.powf(seconds);
        let mut there = true;
        for (now, to) in self.colours.iter_mut().flatten().zip(to.iter().flatten()) {
            *now = to + (*now - to) * left;
            there &= (*now - to).abs() < 0.6;
        }
        if there {
            self.colours = to;
        }
        !there
    }

    /// The colours for the series or licence that the player is in
    pub fn scheme(&mut self) -> Scheme {
        let mut names: Vec<(String, Vec<usize>)> = Vec::new();
        for level in self.levels.iter().rev() {
            let item = &self.items[level.item];
            if !matches!(item.kind, Kind::Series | Kind::Subseries | Kind::License) {
                continue;
            }
            names.push((item.name.clone(), item.games.clone()));
            // The series may have nothing else, and is not shown then.
            if item.kind == Kind::Subseries {
                let tags = self.entries[item.games[0]].tags.local();
                names.extend(tags.subseries.into_iter().filter(|s| tree::same(&s.1, &item.name)).map(|s| (s.0, item.games.clone())));
            }
        }
        for (name, games) in names {
            let badge = |home: &mut Home| {
                let file = home.badge(&name, &games)?;
                *home.badges.entry(file.clone()).or_insert_with(|| scheme::of_picture(&crate::library::open_picture(&file)?))
            };
            if let Some(scheme) = scheme::own(&name).or_else(|| badge(self).map(scheme::settled)) {
                return scheme;
            }
        }
        look::now().scheme()
    }

    /// The badge of a series or licence that these games are in, if it is there
    fn badge(&mut self, name: &str, games: &[usize]) -> Option<PathBuf> {
        let url = games.iter().flat_map(|g| &self.entries[*g].badges).find(|b| tree::same(&tree::local(&b.0), name))?.1.clone();
        self.boxes.picture(&[url])
    }

    fn ask(&mut self, key: Key, what: What) {
        let version = format!("{what:?}");
        if self.sprites.get(&key).is_some_and(|s| s.2 == version) || !self.asked.insert((key.clone(), version.clone())) {
            return;
        }
        self.painter.ask(Job { key, version, what });
    }

    /// `size` in parts of `menu::unit`
    fn ask_for_words(&mut self, key: Key, html: String, size: (f64, f64)) {
        self.ask_for_larger(key, html, size, menu::closer(self.size));
    }

    /// `by`: how much larger the words are than usual
    fn ask_for_larger(&mut self, key: Key, html: String, size: (f64, f64), by: f64) {
        let pixels = |part: f64| (part * menu::unit(self.size)).round().max(1.0) as u32;
        // What is in the middle of an even width begins at a whole pixel: see `menu::sharp`.
        let wide = if menu::is_small() { pixels(size.0).next_multiple_of(2) } else { pixels(size.0) };
        let what = What::Words { html, size: (wide, pixels(size.1)), scale: menu::scale(self.size) * by as f32 };
        self.ask(key, what);
    }

    /// `blur`: can it be in a row above another?
    fn ask_for_tile(&mut self, item: usize, blur: bool) {
        let Item { kind, name, id, games, .. } = &self.items[item];
        let (kind, name, id, games) = (*kind, name.clone(), id.clone(), games.clone());
        let badge = if matches!(kind, Kind::Series | Kind::Subseries | Kind::License) { self.badge(&name, &games) } else { None };
        let few = if badge.is_some() { 0 } else { 12 };
        let mut boxes: Vec<PathBuf> = badge.into_iter().collect();
        // Not all of a large category's are asked for.
        for game in games.iter().take(few) {
            boxes.extend(self.boxes.of(&self.entries[*game]));
            if boxes.len() == 4 {
                break;
            }
        }
        let entry = &self.entries[games[0]];
        let (shape, detail) = match kind {
            Kind::Game(_) => (entry.system.clone(), [entry.tags.publisher.as_ref().unwrap_or(&entry.tags.console), &entry.released()].into_iter().filter(|s| !s.is_empty()).map(|s| menu::escape(s)).collect::<Vec<_>>().join("<br>")),
            Kind::Console => (format!("console-{}", entry.system), tn!("{n} game", "{n} games", games.len())),
            _ => ("folder".into(), tn!("{n} game", "{n} games", games.len())),
        };
        if kind == Kind::Console && artwork::is_there(&shape) {
            boxes.clear();
        }
        let (mut title, mut below) = (name.clone(), None);
        if let (Kind::Game(_), Some(two)) = (kind, entry.locked_on.clone()) {
            title = two.0.tags.title.clone();
            below = Some(Box::new(Picture { boxes: self.boxes.of(&two.1).into_iter().collect(), shape: two.1.system.clone(), title: two.1.tags.title.clone(), below: None }));
        }
        let side = (TILE * menu::unit(self.size)).round().max(1.0) as u32;
        let html = format!(r#"<div class="caption"><div class="name">{}</div><div class="detail">{detail}</div></div>"#, menu::escape(&name));
        self.ask(Key::Tile(id.clone()), What::Tile { picture: Picture { boxes, shape, title, below }, window: !matches!(kind, Kind::Game(_)), blur, side });
        self.ask_for_words(Key::Caption(id), html, (STEP + 2.0 * GAP, CAPTION * menu::closer(self.size)));
    }

    /// Is it still fading in?
    fn put(&mut self, key: Key, x: f64, y: f64, alpha: f64) -> bool {
        self.put_tinted(key, x, y, alpha, 0.0)
    }

    fn put_tinted(&mut self, key: Key, x: f64, y: f64, alpha: f64, tint: f64) -> bool {
        let Some((_, since, _)) = self.sprites.get(&key) else { return false };
        let age = since.elapsed().as_secs_f64() / FADE;
        self.puts.push((key, x.round() as i32, y.round() as i32, alpha * age.min(1.0), tint));
        age < 1.0
    }

    /// The last is for an encrypted game: are there keys that fit?
    fn whereabouts(&mut self, item: usize) -> (Whereabouts, Option<Need>, Option<bool>) {
        let Kind::Game(game) = self.items[item].kind else { return (Whereabouts::Own, None, None) };
        let path = &self.entries[game].path;
        // A search may add copies.
        match &self.copy {
            Some((last, here, since)) if last == path && since.elapsed() < Duration::from_secs(1) => *here,
            _ => {
                let lock = self.entries[game].locked.then(|| (self.opens)(&self.entries[game]));
                let parts = crate::lockon::parts(&self.entries[game]);
                // Of two cartridges, the part that is the furthest away
                let far = parts.iter().map(|p| self.warm.whereabouts(p)).max_by_key(|w| match w {
                    Whereabouts::Own => 0,
                    Whereabouts::Kept => 1,
                    Whereabouts::Cached => 2,
                    Whereabouts::Server => 3,
                });
                let here = (far.unwrap_or_else(|| self.warm.whereabouts(path)), (self.needs)(&self.entries[game]), lock);
                self.copy = Some((path.clone(), here, Instant::now()));
                here
            }
        }
    }

    /// The screen as RGBA, when it has to be drawn anew
    pub fn draw(&mut self, size: (u32, u32)) -> Option<&[u8]> {
        let size = (size.0.clamp(1, 0xffff), size.1.clamp(1, 0xffff));
        if self.size != size {
            (self.size, self.noise, self.painted, self.stale) = (size, scheme::noise(size), None, true);
            self.background.resize(self.noise.len() * 4, 0);
            self.sprites.clear();
            self.asked.clear();
            // Those still being drawn are of the old size.
            self.painter = Painter::new();
            self.levels.iter_mut().for_each(|l| l.scroll = None);
        }
        for (key, version, sprite) in self.painter.done.try_iter() {
            // One that only changes does not fade in.
            let since = self.sprites.get(&key).map_or_else(Instant::now, |s| s.1);
            if !matches!(key, Key::Glow(_) | Key::GlowBlur(_) | Key::TileBlur(_)) {
                self.asked.retain(|a| a.0 != key);
            }
            self.sprites.insert(key, (sprite, since, version));
            self.stale = true;
        }
        self.stale |= self.boxes.news();
        let toasts = self.toasts.len();
        self.toasts.retain(|t| t.1.elapsed() < t.2);
        self.stale |= self.toasts.len() != toasts;
        if !self.stale || self.drawn.is_some_and(|d| d.elapsed() < FRAME) {
            return None;
        }
        // After a rest nothing should jump.
        let seconds = self.drawn.map_or(0.0, |d| d.elapsed().as_secs_f64()).min(0.034);
        self.drawn = Some(Instant::now());
        self.stale = self.animate(seconds);
        for (bar, to) in self.bars.iter_mut().zip([self.part, self.scan]) {
            *bar = to.map(|to| bar.map_or(to, |now| menu::towards(now, to, seconds)));
            self.stale |= *bar != to;
        }
        self.paint();
        Some(&self.pixels)
    }

    fn paint(&mut self) {
        // All is in parts of this, not only what is upright.
        let height = menu::unit(self.size);
        let wide = self.wide();
        let high = self.size.1 as f64 / height;
        let upright = menu::is_upright(self.size);
        // The prompts and what is said beside them, which are below each other there
        let close = menu::closer(self.size);
        let foot = if upright { 0.1 } else { 0.06 } * close;
        let inset = menu::top_inset(self.size) / height;
        // What an upright window has more goes above and below the row, but the row above is not to be behind the corner's window.
        let centre = if upright { ((high - 1.0) / 2.0).max((inset + 0.345).min(high - 0.93)) } else { 0.0 };
        // While a game is chosen for it, the cartridge with the slot is below the row, which makes room for that.
        let cart = self.levels.iter().chain(self.leaving.iter().map(|l| &l.1)).filter(|l| self.items[l.item].kind == Kind::LockOn).map(|l| (l.item, l.rise.at())).last();
        let tall = CART * artwork::LOCK_ON.1 / artwork::LOCK_ON.0;
        let cart_top = if upright { high - foot - 0.02 - tall } else { high + 0.01 - tall };
        let (usual, union, aside_by) = (centre, self.insert.near, self.insert.aside);
        let raise = (centre + MIDDLE + TILE / 2.0 + BELOW + CAPTION * close - cart_top).max(0.0);
        let centre = centre - raise * cart.map_or(0.0, |c| c.1) * (1.0 - self.slide);
        let boxed = self.in_corner();
        let box_size = ((ENTRY.0 + if self.keys.enter.is_none() { 0.02 } else { BEFORE }) * close, (boxed.len() as f64 * ENTRY.1 + 2.0 * ENTRIES_AROUND) * close);
        self.puts.clear();
        self.tiles.clear();
        let mut fading = false;
        if !self.entries.is_empty() {
            let heading = self.heading().to_uppercase();
            // As large as fits: a letter is this wide, in parts of the font's size.
            // On its right is the box, if the window is not upright.
            let room = if upright { wide } else { wide - 2.0 * (box_size.0 + 0.03) };
            let size = ((room * 800.0 - 80.0) / (heading.chars().count().max(1) as f64 * 0.6)).clamp(18.0, 44.0);
            let size = menu::sharp(size as f32, menu::scale(self.size));
            self.ask_for_larger(Key::Head, format!(r#"<div class="heading" style="font-size: {size:.1}px">{}</div>"#, menu::escape(&heading)), (wide, 0.08), 1.0);
        } else if !self.message.is_empty() {
            self.ask_for_words(Key::Message, format!(r#"<div class="message"><div class="mako-window">{}</div></div>"#, self.message), (wide, 0.5));
            fading |= self.put(Key::Message, 0.0, (centre + 0.27) * height, 1.0);
        }
        let shown: Vec<(usize, usize, usize, f64, f64, Rise)> = self.levels.iter().enumerate().chain(self.leaving.iter().map(|l| (l.0, &l.1)))
            .map(|(depth, l)| (depth, l.item, l.selected, l.cursor, l.scroll.unwrap_or_else(|| self.target(l, wide)), l.rise)).collect();
        let here = self.levels.len() - 1;
        let slide = self.slide;
        self.places.clear();
        self.ready = true;
        self.ask(Key::Blank, What::Blank { side: (TILE * height).round().max(1.0) as u32 });
        // Tiles beyond the edges, and those that are seen but not drawn yet
        let (mut ahead, mut missing): (Vec<(f64, usize, bool)>, Vec<Key>) = Default::default();
        // The lines of its page: beside the picture there is no room for larger ones.
        let large = if upright && high > 1.75 { close.min(1.25) } else { 1.0 };
        // Upright, a chosen game's picture goes up instead of aside, and the lines are below it.
        let page = PAGE_UPRIGHT.max(inset + 0.18 + (high - 1.0 - UPRIGHT_NEEDS - if large > 1.0 { 0.2 } else { 0.0 }) / 2.0);
        // How much the cartridge adds to the picture on a page, if there is room for it
        let depth_in = CART * artwork::LOCK_ON_DEPTH / artwork::LOCK_ON.0;
        let stays = !upright || high >= CART_UPRIGHT;
        let more = if cart.is_some() && stays { tall - depth_in } else { 0.0 };
        let page = page - more / 2.0;
        let lift = if upright { (usual + MIDDLE - TILE / 2.0 - page) * slide } else { 0.0 };
        // Both go equally far until they meet.
        let way = (cart_top - (centre + MIDDLE - TILE / 2.0) - TILE + depth_in) / 2.0;
        // On its page the game is higher up than others, as what is below it is higher too.
        let higher = if more > 0.0 && !upright { (high - TILE - more - CART_BELOW - CAPTION) / 2.0 + 0.04 - (usual + MIDDLE - TILE / 2.0) } else { 0.0 };
        // Where the cartridge is, and how opaque. It is before the row above, but behind the game.
        let mut cart = cart.map(|(item, risen)| {
            let size = ((CART * height).round().max(1.0) as u32, (tall * height).round().max(1.0) as u32);
            let label = format!("& {}", crate::lockon::suffix(&self.items[item].name));
            for front in [false, true] {
                self.ask(Key::Cart(front), What::Cart { label: label.clone(), front, size });
            }
            ((wide - CART) / 2.0, cart_top + (1.0 - risen) * (tall + 0.05), if stays { 1.0 } else { ((1.0 - slide) * (1.0 + union)).min(1.0) })
        });
        for (n, (depth, item, selected, cursor, scroll, rise)) in shown.into_iter().enumerate() {
            let above = self.above(depth);
            let middle = centre + MIDDLE - TILE / 2.0;
            // Below the screen, with all that is around a picture
            let below = high + TILE * artwork::AROUND + CLOUD_SIZE * 0.25;
            let top = below + (middle - below) * rise.at() - above * ROWS;
            if top + TILE + CAPTION * close < 0.0 {
                continue;
            }
            // How much this is the row above
            let above = above.clamp(0.0, 1.0);
            let children = self.items[item].children.clone();
            let categories = children.iter().any(|c| !self.items[*c].children.is_empty());
            let (count, long) = (children.len() as f64, self.is_long(children.len()));
            // The selected one is drawn, and so asked for, last: it lies over the others.
            let order = (0..children.len()).filter(|i| *i != selected).chain([selected].into_iter().filter(|i| *i < children.len()));
            // A long row goes on after its end, with the first one again.
            for (i, round) in order.flat_map(|i| (-2..=2).map(move |r| (i, r))).filter(|r| r.1 == 0 || long) {
                let place = i as f64 + round as f64 * (count + EDGE);
                let from_cursor = place - cursor;
                let (aside, near) = if long { (from_cursor.clamp(-1.0, 1.0), from_cursor.abs()) } else { round_the_ends(place, cursor, count) };
                let mut left = place * STEP + aside * GAP - scroll;
                // One that was chosen goes to the side, and all others out of sight.
                let chosen = n == here && i == selected && round == 0;
                let mut top = top;
                if chosen && aside_by > 0.0 {
                    left += ((wide - TILE) / 2.0 - left) * aside_by;
                    top += way * union * (1.0 - slide);
                }
                if chosen {
                    top += higher * slide;
                    left += (if upright { (wide - TILE) / 2.0 } else { PAGE } - left) * slide;
                }
                let child = children[i];
                let beyond = (left - wide - STEP).max(-2.0 * STEP - left);
                if beyond > 0.0 {
                    if beyond < AHEAD * STEP && slide == 0.0 {
                        ahead.push((beyond, child, categories));
                    }
                    continue;
                }
                let focus = (1.0 - near).clamp(0.0, 1.0);
                self.ask_for_tile(child, categories);
                let age = self.sprites.get(&Key::Tile(self.items[child].id.clone())).map(|s| (s.1.elapsed().as_secs_f64() / FADE).min(1.0));
                if age.is_none() {
                    missing.push(Key::Tile(self.items[child].id.clone()));
                }
                if n == here {
                    self.ready &= age.is_some();
                }
                let alpha = (1.0 - ABOVE * above) * if chosen { 1.0 } else { (1.0 - slide) * (1.0 - aside_by) };
                if alpha <= 0.0 {
                    continue;
                }
                let tint = 1.0 - focus;
                let (x, y) = (left * height, (top - if chosen { lift } else { 0.0 }) * height);
                if n <= here {
                    self.tiles.push((depth, i, x, y, TILE * height));
                }
                if let Some(cart) = cart.as_mut().filter(|_| chosen) {
                    if slide > 0.0 {
                        // It goes where the game does, and from there back to its own place.
                        let with = (left + (TILE - CART) / 2.0, y / height + TILE - depth_in);
                        let part = union.max(slide);
                        (cart.0, cart.1) = (cart.0 + (with.0 - cart.0) * part, cart.1 + (with.1 - cart.1) * part);
                    } else {
                        cart.1 -= way * union;
                    }
                    fading |= self.put(Key::Cart(false), cart.0 * height, cart.1 * height, cart.2);
                }
                let id = self.items[child].id.clone();
                let mut shown = Key::Tile(id.clone());
                if let (true, Some((old, time)), Some(to)) = (chosen, &self.reveal, self.drawn_for_two()) {
                    if let Some((from, since, _)) = self.sprites.get(&Key::Tile(old.clone())).filter(|s| s.0.size == to.size) {
                        let mixed = (risen(from, to, time / REVEAL), *since, String::new());
                        shown = Key::Mixed;
                        self.sprites.insert(Key::Mixed, mixed);
                    }
                }
                let around = (TILE * height * artwork::AROUND).round();
                let reach = artwork::blur_reach((TILE * height).round() as u32) as f64;
                // It gives way to the tile as that fades in.
                let blank = (1.0 - age.unwrap_or(0.0)) * alpha;
                if blank > 0.0 {
                    self.put_tinted(Key::Blank, x, y, blank, tint);
                }
                for (sharp, blurred, alpha) in [(shown, Key::TileBlur(id.clone()), alpha), (Key::Glow(id.clone()), Key::GlowBlur(id.clone()), focus * alpha)] {
                    let (first, second) = out_of_focus(alpha, above);
                    if first > 0.0 {
                        fading |= self.put_tinted(sharp, x - around, y - around, first, tint);
                    }
                    if second > 0.0 {
                        fading |= self.put_tinted(blurred, x - around - reach, y - around - reach, second, tint);
                    }
                }
                let (place, need, lock) = if i == selected { self.whereabouts(child) } else { (Whereabouts::Own, None, None) };
                // Over its corner, and beside it once its page is open
                let (corner, mut down) = (x + (TILE - CLOUD_SIZE * 0.75 * (1.0 - slide) + BESIDE * slide) * height, y - CLOUD_SIZE * 0.25 * height);
                if place != Whereabouts::Own {
                    self.ask(Key::Cloud(place), What::Cloud { place, side: (CLOUD_SIZE * height).round().max(1.0) as u32 });
                    fading |= self.put(Key::Cloud(place), corner, down, focus * alpha);
                    down += CLOUD_SIZE * 1.1 * height;
                }
                if let Some(need) = need {
                    self.ask(Key::Bios(need), What::Bios { need, side: (CLOUD_SIZE * height).round().max(1.0) as u32 });
                    fading |= self.put(Key::Bios(need), corner, down, focus * alpha);
                    down += CLOUD_SIZE * 1.1 * height;
                }
                if let Some(opens) = lock {
                    self.ask(Key::Lock(opens), What::Lock { opens, side: (CLOUD_SIZE * height).round().max(1.0) as u32 });
                    fading |= self.put(Key::Lock(opens), corner, down, focus * alpha);
                }
                // Only the selected one has its name below, and in the row above the heading is there.
                if focus > 0.0 && above < 1.0 {
                    fading |= self.put(Key::Caption(id), x - (STEP + 2.0 * GAP - TILE) / 2.0 * height, y + (TILE + BELOW + if chosen && more > 0.0 { (more + CART_BELOW - BELOW) * slide } else { 0.0 }) * height, focus * alpha * (1.0 - above) * (1.0 - aside_by * (1.0 - slide)));
                }
            }
        }
        if let Some((left, top, alpha)) = cart {
            // Its row is on the way out, or has nothing in it.
            if !self.puts.iter().any(|p| p.0 == Key::Cart(false)) {
                fading |= self.put(Key::Cart(false), left * height, top * height, alpha);
            }
            fading |= self.put(Key::Cart(true), left * height, top * height, alpha);
        }
        if !self.entries.is_empty() {
            // Over the row above, and close to its lower end, if there is one
            fading |= self.put(Key::Head, 0.0, (centre + 0.115 + self.above(0).min(1.0) * 0.055 - lift) * height, if upright { 1.0 - slide } else { 1.0 });
        }
        ahead.sort_by(|a, b| b.0.total_cmp(&a.0));
        self.ahead = ahead.iter().map(|a| self.items[a.1].id.clone()).collect();
        for (_, child, categories) in ahead {
            self.ask_for_tile(child, categories);
        }
        self.painter.prefer(&missing);
        if slide > 0.0 {
            let width = if upright { wide - 0.12 } else { wide - LINES - PAGE };
            let (first, count) = (self.first_line(), self.lines.len().min(SEEN) as f64);
            let tall = (count * LINE + 2.0 * AROUND) * large;
            let (top, left) = if upright {
                (page + more + TILE + BELOW + CAPTION * close + (1.0 - slide) * 0.12, 0.06)
            } else {
                (MIDDLE - tall / 2.0, LINES + (1.0 - slide) * 0.12)
            };
            let all = self.lines.len();
            let bar = if all > SEEN {
                let part = |n: usize| n as f64 * 100.0 / all as f64;
                format!(r#"<div class="bar"></div><div class="thumb" style="top: {:.2}%; height: {:.2}%"></div>"#, part(first), part(SEEN))
            } else {
                String::new()
            };
            let mut html = format!(r#"<div class="options"><div class="mako-window"><div class="rows{}"><div class="mako-list">"#, if bar.is_empty() { "" } else { " scrolls" });
            for (i, line) in self.lines.iter().skip(first).take(SEEN).enumerate() {
                let selected = if first + i == self.line { " data-highlighted" } else { "" };
                html += &format!(r#"<div class="mako-list-item"{selected}><span>{}</span>{}<span class="value">{}</span></div>"#, menu::escape(&line.name), if line.count > 0 { menu::count(line.count) } else { String::new() }, if line.turns { format!("&lt; {} &gt;", menu::escape(&line.value)) } else { menu::escape(&line.value) });
                self.places.push((left * height, (top + (AROUND + i as f64 * LINE) * large) * height, width * height, LINE * large * height));
            }
            let note = self.lines.get(self.line).map_or(String::new(), |l| menu::escape(&l.note));
            self.ask_for_larger(Key::Lines, html + "</div>" + &bar + "</div></div></div>", (width, tall), large);
            fading |= self.put(Key::Lines, left * height, top * height, slide);
            self.ask_for_words(Key::Note, if note.is_empty() { String::new() } else { format!(r#"<div class="note"><div class="mako-window">{note}</div></div>"#) }, (width, NOTE * close));
            let mut below = top + tall + 0.012;
            if let Some(part) = self.bars[0] {
                self.ask_for_words(Key::Part, format!(r#"<div class="part"><div class="scan"><div class="mako-gauge-fill--limit" style="width: {:.1}%"></div></div></div>"#, part * 100.0), (width, PART));
                fading |= self.put(Key::Part, left * height, below * height, slide);
                below += PART;
            }
            fading |= self.put(Key::Note, left * height, below * height, slide);
            let path = match self.lines.get(self.line) {
                Some(line) if !line.path.is_empty() => menu::escape(&line.path),
                _ => self.selected().map_or(String::new(), |e| menu::escape(&e.path.to_string_lossy())),
            };
            self.ask_for_words(Key::Path, format!(r#"<div class="path{}"><div>{path}</div></div>"#, if upright { " upright" } else { "" }), (wide, 0.075 * close));
            fading |= self.put(Key::Path, 0.0, (high - foot - 0.015 - 0.075 * close) * height, slide);
        }
        if let Some(part) = self.bars[1] {
            self.ask_for_words(Key::Scan, format!(r#"<div class="scan"><div class="mako-gauge-fill--limit" style="width: {:.1}%"></div></div>"#, part * 100.0), (wide, SCAN));
            fading |= self.put(Key::Scan, 0.0, (high - SCAN) * height, 1.0);
        }
        let prompts: String = self.prompts.iter().map(|(g, what)| format!(r#"<span class="prompt">{} {what}</span>"#, menu::glyph(g))).collect();
        self.ask_for_words(Key::Foot, format!(r#"<div class="foot{}"><div>{prompts}</div><div>{}</div></div>"#, if upright { " upright" } else { "" }, menu::escape(&self.status)), (wide, foot));
        fading |= self.put(Key::Foot, 0.0, (high - foot - 0.01) * height, 1.0);

        let window = |glyph: &Glyph, what: &str| format!(r#"<div class="mako-window">{} {what}</div>"#, menu::glyph(glyph));
        let corner = |windows: String| format!(r#"<div class="corner">{windows}</div>"#);
        let left = (wide - CORNER.0 - 0.03) * height;
        if let Some(html) = self.back.as_ref().filter(|_| self.fold > 0.0).map(|g| corner(window(g, t!("Categories updated")))) {
            self.ask_for_words(Key::Update, html, CORNER);
            // It comes out from under the box.
            fading |= self.put(Key::Update, left, (inset + 0.03 + self.fold * (box_size.1 + CORNER_GAP)) * height, self.fold);
        }
        let keys = &self.keys;
        let entries: String = boxed.iter().map(|what| {
            let (name, key) = match what {
                Corner::Search => (t!("Search"), keys.search.as_ref().filter(|_| self.entries.len() >= SEARCHABLE.1)),
                Corner::Settings => (t!("Settings"), keys.settings.as_ref()),
                Corner::Netplay => (self.netplay.0.unwrap_or(t!("Netplay")), keys.netplay.as_ref()),
                Corner::Leave => (t!("Exit Big Picture"), None),
            };
            let class = if self.boxed == Some(*what) { "entry here" } else { "entry" };
            format!(r#"<div class="{class}">{name}{}</div>"#, key.map(menu::glyph).unwrap_or_default())
        }).collect();
        // The button is beside the entry that it leads to.
        let before = keys.enter.as_ref().map(|g| {
            let rows: String = boxed.iter().map(|what| format!("<div>{}</div>", if *what == Corner::Settings { menu::glyph(g) } else { String::new() })).collect();
            format!(r#"<div class="enter">{rows}</div>"#)
        }).unwrap_or_default();
        self.corner = ((wide - box_size.0 - 0.03) * height, (inset + 0.03) * height, box_size.0 * height, box_size.1 * height);
        self.ask_for_words(Key::Corner, format!(r#"<div class="corner-box mako-window">{before}<div class="entries">{entries}</div></div>"#), box_size);
        fading |= self.put(Key::Corner, self.corner.0, self.corner.1, 1.0);
        if !self.netplay.1.is_empty() {
            let html: String = self.netplay.1.iter().map(|(name, colour)| menu::player_box(name, *colour, "")).collect();
            self.ask_for_words(Key::Players, format!(r#"<div class="players">{html}</div>"#), ((wide - box_size.0 - 0.1).max(0.3), 0.14));
            fading |= self.put(Key::Players, 0.03 * height, (inset + 0.03) * height, 1.0);
        }
        if let Some((text, ..)) = self.toasts.first() {
            let html = format!(r#"<div class="toast"><div class="mako-window">{}</div></div>"#, menu::escape(text));
            self.ask_for_words(Key::Toast, html, ((0.8 * close).min(wide - 0.06), 0.16 * close));
            fading |= self.put(Key::Toast, 0.03 * height, (high - foot - 0.06 - 0.16 * close + if upright { 0.04 * close } else { 0.0 }) * height, 1.0);
        }
        if let Some(since) = self.insert.time.map(|t| t - MEET).filter(|t| (0.0..SHAKE).contains(t)) {
            let far = SHAKEN * height * (1.0 - since / SHAKE);
            let (x, y) = ((far * (since * 95.0).sin()).round() as i32, (far * (since * 120.0).cos()).round() as i32);
            self.puts.iter_mut().for_each(|p| (p.1, p.2) = (p.1 + x, p.2 + y));
        }
        self.prepare(wide);
        self.compose();
        self.stale |= fading;
        self.forget();
    }

    /// Has the pictures drawn that come next if the selected category is opened.
    fn prepare(&mut self, wide: f64) {
        let level = &self.levels[self.levels.len() - 1];
        let child = self.items[level.item].children.get(level.selected).copied();
        self.soon.clear();
        // Only at rest: those on the screen come first.
        let Some(child) = child.filter(|c| self.ready && level.cursor == level.selected as f64 && !self.items[*c].children.is_empty()) else { return };
        let children = self.items[child].children.clone();
        let categories = children.iter().any(|c| !self.items[*c].children.is_empty());
        // Those that will be in sight
        let first = (self.target(&Level::new(child, self.last_in(child)), wide) / STEP).max(0.0) as usize;
        for next in children.into_iter().skip(first).take((wide / STEP).ceil() as usize + 1).rev() {
            self.soon.push(self.items[next].id.clone());
            self.ask_for_tile(next, categories);
        }
    }

    /// Puts it all over the background, in as many strips as there are processors for it.
    fn compose(&mut self) {
        let row = self.size.0 as usize * 4;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
        let strip = (self.size.1 as usize).div_ceil(threads).max(1);
        self.pixels.resize(self.background.len(), 0);
        let (puts, sprites, size, colours) = (&self.puts, &self.sprites, self.size, self.colours);
        let repaint = self.painted != Some(colours);
        self.painted = Some(colours);
        std::thread::scope(|scope| {
            let parts = self.pixels.chunks_mut(strip * row).zip(self.background.chunks_mut(strip * row)).zip(self.noise.chunks(strip * row / 4));
            for (i, ((to, behind), noise)) in parts.enumerate() {
                scope.spawn(move || {
                    if repaint {
                        scheme::paint(behind, noise, &colours);
                    }
                    to.copy_from_slice(behind);
                    for (key, x, y, alpha, tint) in puts {
                        if let Some((sprite, ..)) = sprites.get(key) {
                            blit(to, size.0, (i * strip) as i32, sprite, *x, *y, *alpha, (colours[1], *tint));
                        }
                    }
                });
            }
        });
    }

    /// Pictures of what is no longer near take a lot of memory.
    fn forget(&mut self) {
        const MANY: usize = 260;
        if self.sprites.len() <= MANY {
            return;
        }
        let shown = self.puts.iter().filter_map(|p| match &p.0 {
            Key::Tile(id) | Key::TileBlur(id) => Some(id.clone()),
            _ => None,
        });
        let near: HashSet<String> = shown.chain(self.soon.iter().chain(&self.ahead).cloned()).collect();
        self.sprites.retain(|key, _| !matches!(key, Key::Tile(id) | Key::Glow(id) | Key::TileBlur(id) | Key::GlowBlur(id) | Key::Caption(id) if !near.contains(id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheme::BLUE;
    use crate::tree::tests::game;

    fn dirs() -> crate::cores::Dirs {
        let p = PathBuf::new;
        crate::cores::Dirs {
            cores: p(), system: p(), saves: p(), secrets: p(), layouts: p(), mappings: p(), settings: p(), states: p(), shaders: p(), cache: "/nonexistent".into(), kept: p(), hacks: p(), manuals: p(),
        }
    }

    fn boxes() -> Boxes {
        Boxes::new(&dirs(), false)
    }

    /// Mario (3 games), then By Console with NES (those and 4) and SNES (4)
    fn entries() -> Vec<Entry> {
        let entry = |title: String, console: &str, series: &[&str]| {
            let tags = Tags { series: series.iter().map(|s| s.to_string()).collect(), ..game(&title, console) };
            Entry { path: format!("/games/{title}").into(), tags, ..Default::default() }
        };
        let mut all: Vec<_> = (1..=3).map(|i| entry(format!("Mario {i}"), "NES", &["Mario"])).collect();
        all.extend((1..=4).map(|i| entry(format!("N{i}"), "NES", &[])));
        all.extend((1..=4).map(|i| entry(format!("S{i}"), "SNES", &[])));
        all
    }

    fn home() -> Home {
        let mut home = Home::new(boxes(), Warm::new(&dirs(), 0), Vec::new());
        home.set_games(entries());
        home
    }

    #[test]
    fn rows_that_only_just_fit() {
        let h = home();
        let (last, item) = (h.items[0].children.len() - 1, 0);
        for selected in 0..=last {
            for wide in 50..300 {
                let level = Level::new(item, selected);
                assert!(h.target(&level, wide as f64 / 100.0).is_finite());
            }
        }
    }

    #[test]
    fn turning_pages() {
        use Action::{Accept, PageDown, PageUp, Right};
        let names = ["Aladdin", "Asterix", "The Addams Family", "Batman", "Mario", "Mega Man", "Zelda"];
        let mut all: Vec<Entry> = names.iter().flat_map(|name| (0..2).map(move |n| (name, n))).map(|(name, n)| {
            let title = format!("{name} {n}");
            Entry { path: format!("/{title}").into(), tags: Tags { series: vec![name.to_string()], ..game(&title, "SNES") }, ..Default::default() }
        }).collect();
        all.extend((0..25).map(|n| Entry { path: format!("/{n}").into(), tags: game(&format!("Game {n}"), "NES"), ..Default::default() }));
        let mut h = Home::new(boxes(), Warm::new(&dirs(), 0), Vec::new());
        h.set_games(all);
        let selected = |h: &Home| h.levels.last().unwrap().selected;
        // Three with A, then B, M, Z and all others
        let there: Vec<usize> = (0..5).map(|_| { h.handle(PageDown); selected(&h) }).collect();
        assert_eq!((there, h.handle(PageDown)), (vec![3, 4, 6, 7, 7], Outcome::Nothing));
        let back: Vec<usize> = (0..5).map(|_| { h.handle(PageUp); selected(&h) }).collect();
        assert_eq!(back, [6, 4, 3, 0, 0]);
        // From the middle of a letter to where it begins
        [Right, PageDown, PageDown, Right, PageUp].into_iter().for_each(|a| drop(h.handle(a)));
        assert_eq!(selected(&h), 4);
        // Games are in the order of their dates.
        [PageDown, PageDown, Accept, Accept].into_iter().for_each(|a| drop(h.handle(a)));
        let there: Vec<usize> = (0..4).map(|_| { h.handle(PageDown); selected(&h) }).collect();
        assert_eq!(there, [10, 20, 24, 24]);
    }

    #[test]
    fn going_through_the_tree() {
        use Action::{Accept, Back, Down, Left, Right};
        let mut h = home();
        assert_eq!((h.handle(Back), h.handle(Right), h.handle(Accept)), (Outcome::Nothing, Outcome::Moved, Outcome::Opened));
        assert_eq!((h.handle(Left), h.handle(Down), h.handle(Down)), (Outcome::Moved, Outcome::Opened, Outcome::Nothing)); // round the end, to SNES
        h.handle(Right);
        // More games, and it is still S2.
        let mut more = entries();
        more.insert(0, Entry { path: "/games/A".into(), tags: game("A", "SNES"), ..Default::default() });
        h.set_games(more);
        assert_eq!((h.levels.len(), h.levels[2].selected), (3, 2));
        assert_eq!((h.handle(Accept), h.selected().unwrap().path.as_path()), (Outcome::Chosen, std::path::Path::new("/games/S2")));
        // Its page, which stays with it when it is edited
        h.show_lines(vec![Line::default()], None);
        let all = h.entries.clone();
        let mut edited = all.clone();
        let game = edited.iter_mut().find(|e| e.path.ends_with("S2")).unwrap();
        (game.tags.series, game.tags.title) = (vec!["Alpha".into()], "Zz".into());
        h.set_games(edited);
        assert_eq!((h.is_on_page(), h.selected().unwrap().path.as_path()), (true, std::path::Path::new("/games/S2")));
        h.set_games(all);
        assert_eq!((h.handle(Back), h.selected().unwrap().path.as_path()), (Outcome::Closed, std::path::Path::new("/games/S2")));
        h.show_lines(["Launch", "Set Core"].map(|n| Line { name: n.into(), ..Default::default() }).to_vec(), None);
        assert_eq!((h.handle(Action::Up), h.handle(Accept), h.handle(Down), h.handle(Accept)), (Outcome::Moved, Outcome::Line(1), Outcome::Moved, Outcome::Line(0)));
        h.show_lines(vec![Line { name: "Keep".into(), turns: true, ..Default::default() }], None);
        assert_eq!((h.handle(Left), h.handle(Right)), (Outcome::Line(0), Outcome::Line(0)));
        h.show_lines(vec![Line::default()], None);
        assert_eq!((h.handle(Right), h.handle(Left), h.is_deeper(), h.handle(Back), h.levels.len()), (Outcome::Nothing, Outcome::Nothing, true, Outcome::Closed, 3));
        // The next time it is where it was, even if the games come late.
        let mut again = Home::new(boxes(), Warm::new(&dirs(), 0), h.place());
        again.set_games(entries()[..9].to_vec());
        again.set_games(entries());
        assert_eq!(again.handle(Accept), Outcome::Chosen);
        assert_eq!((again.handle(Back), again.handle(Accept), again.handle(Accept)), (Outcome::Closed, Outcome::Opened, Outcome::Chosen));
        assert_eq!((h.handle(Action::Erase), h.handle(Action::Type('c'))), (Outcome::Corner(Corner::Search), Outcome::Corner(Corner::Settings)));
        // The box: search is its first entry, but Alt leads to the settings
        let depth = h.levels.len();
        assert_eq!((h.handle(Action::Alt), h.handle(Action::Up), h.handle(Accept)), (Outcome::Moved, Outcome::Moved, Outcome::Corner(Corner::Search)));
        assert_eq!((h.handle(Action::Alt), h.handle(Down), h.handle(Accept)), (Outcome::Moved, Outcome::Moved, Outcome::Corner(Corner::Netplay)));
        assert_eq!((h.handle(Action::Alt), h.handle(Action::Up), h.handle(Action::Up), h.handle(Right), h.boxed), (Outcome::Moved, Outcome::Moved, Outcome::Nothing, Outcome::Nothing, Some(Corner::Search)));
        // What moved is also drawn.
        h.stale = false;
        assert_eq!((h.handle(Down), h.stale, h.handle(Action::Up)), (Outcome::Moved, true, Outcome::Moved));
        assert_eq!((h.handle(Down), h.handle(Down), h.handle(Down), h.boxed, h.levels.len()), (Outcome::Moved, Outcome::Moved, Outcome::Closed, None, depth));
        assert_eq!((h.handle(Action::Alt), h.handle(Action::Type('n')), h.boxed), (Outcome::Moved, Outcome::Corner(Corner::Netplay), None));
        assert_eq!((h.handle(Action::Alt), h.handle(Action::Alt), h.handle(Action::Alt), h.handle(Back), h.levels.len()), (Outcome::Moved, Outcome::Closed, Outcome::Moved, Outcome::Closed, depth));
        h.show_lines(vec![Line::default()], None);
        assert_eq!((h.handle(Action::Erase), h.handle(Action::Alt), h.handle(Accept)), (Outcome::Nothing, Outcome::Moved, Outcome::Corner(Corner::Settings)));
        assert!(h.is_on_page());
        // Few games, none of them in a category
        let few = |n: usize| (0..n).map(|i| Entry { path: format!("/{i}").into(), tags: crate::tree::tests::game(&format!("Game {i}"), "NES"), ..Default::default() }).collect::<Vec<_>>();
        let mut h = Home::new(boxes(), Warm::new(&dirs(), 0), Vec::new());
        h.set_games(few(3));
        assert_eq!((h.handle(Action::Erase), h.handle(Action::Up), h.boxed), (Outcome::Nothing, Outcome::Nothing, None));
        h.leaves = true;
        assert_eq!((h.handle(Action::Alt), h.handle(Down), h.handle(Down), h.handle(Accept)), (Outcome::Moved, Outcome::Moved, Outcome::Moved, Outcome::Corner(Corner::Leave)));
        h.leaves = false;
        // Only Alt leads to the box.
        assert_eq!((h.handle(Action::Alt), h.boxed, h.handle(Down), h.handle(Down), h.boxed), (Outcome::Moved, Some(Corner::Settings), Outcome::Moved, Outcome::Closed, None));
    }

    #[test]
    fn each_category_keeps_its_game() {
        use Action::{Accept, Back, Down, Right};
        let at = |h: &Home| h.selected().map(|e| e.path.display().to_string()).unwrap_or_default();
        let mut h = home();
        // Mario 2, then NES in By Console: its third, Mario 3
        [Down, Right, Back, Right, Down, Down, Right, Right].into_iter().for_each(|a| { h.handle(a); });
        assert_eq!(at(&h), "/games/Mario 3");
        [Back, Right, Down].into_iter().for_each(|a| { h.handle(a); });
        assert_eq!(at(&h), "/games/S1");
        // Not only until the rows are gone. (Without games it is as at the start; each `Home` has threads.)
        let restart = |h: &mut Home, games: Vec<Entry>| {
            h.set_games(Vec::new());
            h.set_games(games);
            assert_eq!((h.levels.len(), h.levels[0].selected), (1, 0));
            h.handle(Down);
        };
        restart(&mut h, entries());
        assert_eq!(at(&h), "/games/Mario 2");
        // SNES was open last in By Console.
        [Back, Right, Down, Down].into_iter().for_each(|a| { h.handle(a); });
        assert_eq!(at(&h), "/games/S1");
        [Back, Action::Left, Down].into_iter().for_each(|a| { h.handle(a); });
        assert_eq!(at(&h), "/games/Mario 3");
        // By path: another place in the row does not matter, another file of the game takes over, and
        // one that is missing for a while is not forgotten.
        let mut more = entries();
        more.insert(0, Entry { path: "/games/A".into(), tags: game("A", "NES"), ..Default::default() });
        let japan = std::path::Path::new("/games/Mario 2 (Japan)");
        h.replace(std::path::Path::new("/games/Mario 2"), Entry { path: japan.into(), ..entries()[1].clone() });
        more.iter_mut().find(|e| e.path.ends_with("Mario 2")).unwrap().path = japan.into();
        restart(&mut h, more.clone());
        assert_eq!(at(&h), "/games/Mario 2 (Japan)");
        [Back, Right, Down, Down].into_iter().for_each(|a| { h.handle(a); });
        assert_eq!(at(&h), "/games/Mario 3");
        restart(&mut h, more.iter().filter(|e| e.path != japan).cloned().collect());
        assert_eq!(at(&h), "/games/Mario 1");
        restart(&mut h, more);
        assert_eq!((at(&h).as_str(), h.handle(Accept)), ("/games/Mario 2 (Japan)", Outcome::Chosen));
    }

    #[test]
    fn locking_on() {
        use Action::{Accept, Back, Right};
        let all = || -> Vec<Entry> {
            let of = |title: &str, system: &str, console: &str| Entry { tags: game(title, console), path: format!("/g/{title}.md").into(), system: system.into(), ..Default::default() };
            let mut all = vec![of("Sonic the Hedgehog 3", "megadrive", "Genesis"), of("Sonic & Knuckles", "megadrive", "Genesis"), of("Columns", "megadrive", "Genesis"), of("Mario", "nes", "NES")];
            all[1].chip = Some("/g/c.bin".into());
            all
        };
        let new = |place| {
            let mut h = Home::new(boxes(), Warm::new(&dirs(), 0), place);
            h.join = Box::new(|game, cart| crate::lockon::joined(&dirs(), game, cart));
            h.set_games(all());
            h
        };
        let mut h = new(Vec::new());
        let row = |h: &Home| h.items[h.levels.last().unwrap().item].children.iter().map(|c| h.items[*c].name.clone()).collect::<Vec<_>>();
        assert!(!h.lock_on() && h.search("Knuckles"));
        // As the main screen's loop does it
        let open = |h: &mut Home| {
            assert_eq!(h.handle(Accept), Outcome::Chosen);
            h.join_selected();
            h.show_lines(vec![Line::default()], None);
        };
        open(&mut h);
        assert_eq!((h.lock_on(), h.is_on_page()), (true, false));
        let titles = ["Sonic & Knuckles", "Sonic the Hedgehog 3", "Columns"];
        assert_eq!(row(&h), titles);
        h.handle(Right);
        open(&mut h);
        let both = h.selected().unwrap().clone();
        assert!(h.is_on_page() && both.tags.title == "Sonic the Hedgehog & Knuckles 3" && both.locked_on.is_some());
        // The library is read anew: on the page, and when rfe starts again
        h.set_games(all());
        assert_eq!(h.selected().map(|g| &g.path), Some(&both.path));
        // That of a search does not last until then.
        let mut direct = new(Vec::new());
        while direct.selected().is_none_or(|g| g.chip.is_none()) {
            if direct.handle(Accept) != Outcome::Opened && direct.handle(Right) != Outcome::Moved {
                panic!("not found");
            }
        }
        open(&mut direct);
        assert!(direct.lock_on());
        direct.handle(Right);
        open(&mut direct);
        let again = new(direct.place());
        assert_eq!(again.selected().map(|g| &g.path), Some(&both.path));
        // Back: the row with all as they were, then where it was opened
        assert_eq!(h.handle(Back), Outcome::Closed);
        assert!(!h.is_on_page() && row(&h) == titles && h.entries.len() == 4);
        h.handle(Back);
        assert!(!h.is_locking_on() && h.selected().is_some_and(|g| g.chip.is_some()));
        // The last choice is where it begins the next time.
        open(&mut h);
        assert!(h.lock_on());
        assert_eq!(h.selected().unwrap().tags.title, "Sonic the Hedgehog 3");
    }

    #[test]
    fn into_the_cartridge() {
        let of = |title: &str| Entry { tags: game(title, "Genesis"), path: format!("/g/{title}.md").into(), system: "megadrive".into(), ..Default::default() };
        let mut all = vec![of("Columns"), of("Sonic & Knuckles")];
        all[1].chip = Some("/g/c.bin".into());
        let mut h = Home::new(boxes(), Warm::new(&dirs(), 0), Vec::new());
        h.join = Box::new(|game, cart| crate::lockon::joined(&dirs(), game, cart));
        h.set_games(all);
        h.insert();
        assert!(!h.is_inserting(), "only in that row");
        assert!(h.search("Knuckles"));
        h.handle(Action::Accept);
        h.show_lines(vec![Line::default()], None);
        assert!(h.lock_on());
        h.handle(Action::Right);
        let size = (640, 360);
        let place = |h: &Home, key: fn(&Key) -> bool| h.puts.iter().rfind(|p| key(&p.0)).map(|p| (p.1, p.2, p.3));
        let (front, tile): (fn(&Key) -> bool, fn(&Key) -> bool) = (|k| *k == Key::Cart(true), |k| *k == Key::Mixed || matches!(k, Key::Tile(id) if id.contains("Columns")));
        settle(&mut h, size);
        let rest = place(&h, front).unwrap();
        // In the middle at the bottom, below the game and its name
        assert!((rest.0 * 2 + (CART * 360.0) as i32 - 640).abs() < 4 && rest.1 > 240 && rest.2 == 1.0, "{rest:?}");
        let above = place(&h, tile).unwrap();
        assert_eq!(h.heading(), "Columns & Knuckles");
        assert_eq!(h.handle(Action::Up), Outcome::Nothing);
        assert!(h.is_locking_on());
        assert_eq!(h.handle(Action::Accept), Outcome::Chosen);
        h.join_selected();
        h.insert();
        assert_eq!(h.handle(Action::Right), Outcome::Nothing);
        let (started, mut told) = (Instant::now(), Vec::new());
        while told.len() < 2 && started.elapsed() < Duration::from_secs(20) {
            h.draw(size);
            told.extend(h.inserted());
            if told.is_empty() {
                let (cart, game) = (place(&h, front).unwrap(), place(&h, tile).unwrap());
                assert!(cart.1 > game.1 && ((rest.1 - cart.1) - (game.1 - above.1)).abs() <= 2, "{cart:?} {game:?}");
            }
        }
        assert_eq!(told, [Inserted::Met, Inserted::Done]);
        // The game's lower end is in the slot, and both went equally far.
        let joined = |h: &Home| {
            let (cart, game) = (place(h, front).unwrap(), place(h, tile).unwrap());
            let end = game.1 as f64 + (TILE * artwork::AROUND + TILE) * 360.0;
            (end - cart.1 as f64 - CART * 360.0 * artwork::LOCK_ON_DEPTH / artwork::LOCK_ON.0).abs() < 3.0
        };
        let (cart, game) = (place(&h, front).unwrap(), place(&h, tile).unwrap());
        assert!(joined(&h) && ((rest.1 - cart.1) - (game.1 - above.1)).abs() <= 2 && game.1 > above.1 + 30, "{cart:?} {game:?}");
        // Then to the side, as one game
        h.show_lines(vec![Line::default()], None);
        settle(&mut h, size);
        assert!(joined(&h) && place(&h, front).unwrap().2 == 1.0 && place(&h, front).unwrap().0 < 100 && h.reveal.is_none() && !h.is_inserting() && h.selected().unwrap().locked_on.is_some());
        // Back in the row it waits there again.
        h.handle(Action::Back);
        settle(&mut h, size);
        assert_eq!(place(&h, front), Some(rest));
    }

    #[test]
    fn rises_from_below() {
        let plain = |c: u8| Sprite { size: (2, 60), pixels: vec![c; 480] };
        let at = |part: f64| -> Vec<u8> { risen(&plain(0), &plain(200), part).pixels.chunks_exact(8).map(|r| r[0]).collect() };
        assert!(at(0.0).iter().all(|c| *c == 0) && at(1.0)[20..].iter().all(|c| *c == 200));
        let half = at(0.5);
        assert!(half.is_sorted() && half[20] == 0 && half[59] == 200);
    }

    #[test]
    fn searching() {
        let all = |titles: &[&str]| -> Vec<Entry> { titles.iter().map(|t| Entry { tags: game(t, "SNES"), path: format!("/{t}").into(), system: "snes".into(), ..Default::default() }).collect() };
        let titles = ["Super Metroid", "Metroid II", "Mega Man", "Pokémon Red", "Kirby", "Tetris", "Zelda", "Doom", "Contra", "Metroid Fusion"];
        let mut h = Home::new(boxes(), Warm::new(&dirs(), 0), Vec::new());
        h.set_games(all(&titles));
        h.also.insert("/Super Metroid".into(), vec!["V I T A L I T Y".into()]);
        let row = |h: &Home| h.items[h.levels.last().unwrap().item].children.iter().map(|c| h.items[*c].name.clone()).collect::<Vec<_>>();
        assert!(!h.search("sonic") && !h.search(" - ") && h.levels.len() == 1);
        for (term, first) in [("POKEMON", "Pokémon Red"), ("megaman", "Mega Man"), ("vitality", "Super Metroid"), ("metroid super", "Super Metroid")] {
            assert!(h.search(term) && row(&h) == [first] && h.levels.len() == 2, "{term}");
        }
        let mut others = Home::new(boxes(), Warm::new(&dirs(), 0), Vec::new());
        others.set_games(all(&["Yoshi", "いろは やゆよ", "やゆよ", "ゼルダの伝説", "Đường đua", "三国志", "Über Alles", "Ueberfall"]));
        assert!(others.search("yaYUYo") && row(&others) == ["やゆよ", "いろは やゆよ"]);
        assert!(others.search("densetsu zeruda") && row(&others) == ["ゼルダの伝説"]);
        assert!(others.search("duong dua") && row(&others) == ["Đường đua"] && others.search("sanguo") && row(&others) == ["三国志"]);
        for term in ["über", "ueber"] {
            assert!(others.search(term) && row(&others) == ["Über Alles", "Ueberfall"] || row(&others) == ["Ueberfall", "Über Alles"], "{term}");
        }
        assert!(h.search("metroid"));
        assert_eq!(row(&h), ["Metroid Fusion", "Metroid II", "Super Metroid"]);
        h.handle(Action::Right);
        // It stays when there are other games, and until the next time.
        let mut more = all(&titles);
        more.extend(all(&["Asteroids"]));
        h.offer(more.clone());
        assert_eq!(h.levels.len(), 2);
        let mut again = Home::new(boxes(), Warm::new(&dirs(), 0), h.place());
        again.set_games(more.clone());
        assert_eq!((again.selected().unwrap().tags.title.as_str(), again.levels.len(), again.wanted.is_none()), ("Metroid II", 2, true));
        assert_eq!((again.handle(Action::Accept), again.handle(Action::Back), again.levels.len()), (Outcome::Chosen, Outcome::Closed, 1));
        more.extend(all(&["Metroid Prime"]));
        h.offer(more);
        assert!(h.pending.is_some());
    }

    fn settle(h: &mut Home, size: (u32, u32)) -> Vec<u8> {
        let (started, mut last, mut quiet) = (Instant::now(), Vec::new(), Instant::now());
        while quiet.elapsed() < Duration::from_millis(400) && started.elapsed() < Duration::from_secs(20) {
            if let Some(p) = h.draw(size) {
                last = p.to_vec();
                quiet = Instant::now();
            }
            // On a busy system the pictures may take longer than that.
            if !h.ready {
                quiet = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        last
    }

    #[test]
    fn leaves_while_the_row_above_moves() {
        let size = (640, 360);
        let mut h = home();
        settle(&mut h, size);
        let with_rows = (0..h.items[0].children.len()).find(|c| !h.items[h.items[0].children[*c]].children.is_empty()).unwrap();
        (h.levels[0].selected, h.levels[0].cursor) = (with_rows, with_rows as f64);
        assert_eq!(h.handle(Action::Down), Outcome::Opened);
        settle(&mut h, size);
        assert_eq!(h.handle(Action::Up), Outcome::Closed);
        // Both ways, before it is gone
        assert_eq!([h.handle(Action::Right), h.handle(Action::Left), h.handle(Action::Right)], [Outcome::Moved, Outcome::Moved, Outcome::Moved]);
        let mut tops = Vec::new();
        while !h.leaving.is_empty() {
            assert!(tops.len() < 500);
            let id = h.items[h.items[h.leaving[0].1.item].children[0]].id.clone();
            if h.draw(size).is_some() && !h.leaving.is_empty() {
                let top = h.puts.iter().find(|p| p.0 == Key::Tile(id.clone())).map(|p| p.2);
                // On a busy system the last frame may come when it is below the screen.
                let gone = h.leaving[0].1.rise.time;
                assert!(top.is_some() || gone > 0.8, "it is still seen: {gone}");
                tops.push(top.unwrap_or(size.1 as _));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(tops.len() > 4 && tops.windows(2).all(|w| w[1] >= w[0]) && *tops.last().unwrap() > 300, "{tops:?}");
    }

    #[test]
    fn never_an_empty_place() {
        let size = (640, 360);
        let mut h = Home::new(boxes(), Warm::new(&dirs(), 0), Vec::new());
        h.set_games((0..40).map(|i| Entry { tags: game(&format!("Game {i:02}"), "SNES"), path: format!("/{i}").into(), system: "snes".into(), ..Default::default() }).collect());
        while !h.sprites.contains_key(&Key::Blank) {
            h.draw(size);
            std::thread::sleep(Duration::from_millis(1));
        }
        // Whatever is not drawn yet has something in its place.
        h.stale = true;
        std::thread::sleep(FRAME);
        h.draw(size);
        let there = |h: &Home| h.puts.iter().filter(|p| matches!(p.0, Key::Tile(_) | Key::Blank)).count();
        assert!(there(&h) >= h.tiles.len() && h.tiles.len() > 3, "{} {}", there(&h), h.tiles.len());
        // At rest those beyond the edges are drawn too, and nothing stands in for any.
        settle(&mut h, size);
        assert!(h.ahead.len() >= 6 && h.ahead.iter().all(|id| h.sprites.contains_key(&Key::Tile(id.clone()))), "{:?}", h.ahead);
        h.stale = true;
        std::thread::sleep(FRAME);
        h.draw(size);
        assert!(h.puts.iter().all(|p| p.0 != Key::Blank));
    }

    #[test]
    fn blur_comes_smoothly() {
        let mut before = 0.0;
        for i in 0..=100 {
            let part = i as f64 / 100.0;
            let alpha = 1.0 - ABOVE * part;
            let (sharp, blurred) = out_of_focus(alpha, part);
            assert!((blurred + sharp * (1.0 - blurred) - alpha).abs() < 1e-9);
            // What is seen of it
            assert!((0.0..0.02).contains(&(blurred / alpha - before)), "{part}: {before} to {}", blurred / alpha);
            before = blurred / alpha;
        }
        assert_eq!((before, out_of_focus(1.0, 0.0), out_of_focus(1.0, 1.0)), (1.0, (1.0, 0.0), (0.0, 1.0)));
    }

    #[test]
    fn rows_move() {
        let size = (1280, 720);
        let mut h = home();
        let first = settle(&mut h, size);
        assert_eq!(first.len(), 1280 * 720 * 4);
        assert!(h.leaving.is_empty() && h.draw(size).is_none(), "it does not come to rest");
        let y = h.tiles[0].3;
        assert!((y + h.tiles[0].4 / 2.0 - 360.0).abs() < 1.0);
        // A click on the selected one, which is drawn last
        let t = *h.tiles.last().unwrap();
        assert_eq!(h.handle(Action::Click(t.2 as i32 + 9, t.3 as i32 + 9)), Outcome::Opened);
        settle(&mut h, size);
        let above: Vec<_> = h.tiles.iter().filter(|t| t.0 == 0).collect();
        assert!(above.iter().all(|t| t.3 < 0.0 && t.3 + t.4 > 60.0), "partly in sight: {above:?}");
        assert!((h.tiles.iter().find(|t| t.0 == 1).unwrap().3 - y).abs() < 1.0);
        let t = *above[0];
        assert_eq!(h.handle(Action::Click(t.2 as i32 + 9, 9)), Outcome::Closed);
    }

    #[test]
    fn rows_come_from_below() {
        let size = (1280, 720);
        let mut h = home();
        let started = Instant::now();
        // The next row's pictures are drawn in advance.
        while h.soon.is_empty() || !h.soon.iter().all(|id| h.sprites.contains_key(&Key::Tile(id.clone()))) {
            assert!(started.elapsed() < Duration::from_secs(30));
            h.draw(size);
            std::thread::sleep(Duration::from_millis(4));
        }
        h.handle(Action::Accept);
        // Where the new row's first picture is, frame by frame
        let top = |h: &mut Home| {
            let mut all = Vec::new();
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(3) {
                if h.draw(size).is_some() {
                    let id = h.items[h.items[1].children[0]].id.clone();
                    all.extend(h.puts.iter().find(|p| p.0 == Key::Tile(id.clone())).map(|p| p.2));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            all
        };
        let up = top(&mut h);
        assert!(up[0] >= 719 && up.windows(2).all(|w| w[1] <= w[0]) && up.len() > 8, "{up:?}");
        assert!(*up.last().unwrap() < 250);
        h.handle(Action::Back);
        let down = top(&mut h);
        assert!(down.windows(2).all(|w| w[1] >= w[0]) && *down.last().unwrap() > 640 && h.leaving.is_empty(), "{down:?}");
        // Two at once, and one opened again on its way
        for a in [Action::Accept, Action::Back, Action::Accept] {
            h.handle(a);
        }
        assert_eq!((h.levels.len(), h.leaving.len()), (2, 0));
    }

    #[test]
    fn past_the_end() {
        let mut h = home();
        // A long row, of 11 games
        let all: Vec<_> = (0..11).map(|i| Entry { path: format!("/g/{i}").into(), tags: game(&format!("G{i:02}"), "NES"), ..Default::default() }).collect();
        h.set_games(all);
        let size = (1280, 720);
        settle(&mut h, size);
        while h.items[h.levels.last().unwrap().item].children.len() < 11 {
            h.handle(Action::Accept);
            settle(&mut h, size);
        }
        let level = |h: &Home| (h.levels.last().unwrap().selected, h.levels.last().unwrap().cursor, h.levels.last().unwrap().scroll.unwrap());
        h.handle(Action::Left);
        let (selected, cursor, before) = level(&h);
        assert!(selected == 10 && cursor == 12.0);
        // It only ever goes to the left.
        let mut last = before;
        for _ in 0..200 {
            h.animate(0.016);
            let now = level(&h).2;
            assert!(now <= last);
            last = now;
        }
        assert_eq!(level(&h).1, 10.0);
        h.handle(Action::Right);
        let mut last = level(&h).2;
        assert!(last < 0.0 && level(&h).1 == -2.0);
        for _ in 0..200 {
            h.animate(0.016);
            assert!(level(&h).2 >= last);
            last = level(&h).2;
        }
        assert_eq!(level(&h).1, 0.0);
    }

    #[test]
    fn past_the_end_of_a_short_row() {
        // Nothing jumps at the ends, and when the highlight is sent round.
        for (from, to) in [(-2.0, 0.0), (0.0, 3.0), (3.0, 5.0)] {
            for place in 0..4 {
                let at = |c: f64| round_the_ends(place as f64, c, 4.0);
                for i in 0..200 {
                    let c = from + (to - from) * i as f64 / 200.0;
                    let (a, b) = (at(c), at(c + (to - from) / 200.0));
                    assert!((a.0 - b.0).abs() < 0.05 && (a.1.min(1.0) - b.1.min(1.0)).abs() < 0.05, "{place} {c}: {a:?} {b:?}");
                }
                assert!((at(3.0).0 - at(-2.0).0).abs() < 1e-9 && (at(0.0).0 - at(5.0).0).abs() < 1e-9);
                assert_eq!((at(3.0).1.min(1.0), at(0.0).1.min(1.0)), (at(-2.0).1.min(1.0), at(5.0).1.min(1.0)));
            }
        }
    }

    #[test]
    fn headings() {
        let mut h = home();
        assert_eq!(h.heading(), "Mario");
        h.handle(Action::Accept);
        assert_eq!(h.heading(), "Mario 1");
        h.handle(Action::Back);
        h.handle(Action::Right);
        assert_eq!(h.heading(), "By Console");
        h.handle(Action::Accept);
        assert_eq!(h.heading(), "NES");
        h.handle(Action::Accept);
        assert_eq!(h.heading(), "Mario 1");
        // Publishers are in a console
        let publisher = h.items.len();
        h.items.push(Item { kind: Kind::Publisher, name: "Hudson".into(), id: "x".into(), children: Vec::new(), games: Vec::new() });
        let nes = h.levels.last().unwrap().item;
        h.items[nes].children = vec![publisher];
        assert_eq!(h.heading(), "NES (Hudson)");
    }

    #[test]
    fn colours_of_a_series() {
        let mut h = home();
        assert_eq!(h.scheme(), BLUE);
        h.handle(Action::Accept);
        assert_eq!(Some(h.scheme()), scheme::own("Mario"));
        assert!(h.recolour(0.1) && h.colours != BLUE);
        while h.recolour(0.1) {}
        assert_eq!(Some(h.colours), scheme::own("Mario"));
        for a in [Action::Back, Action::Right, Action::Accept] {
            h.handle(a);
        }
        assert_eq!(h.scheme(), BLUE, "By Console");
    }

    #[test]
    fn cut_off_at_the_edges() {
        let sprite = Sprite { size: (4, 4), pixels: vec![255; 64] };
        let mut to = vec![0; 5 * 5 * 4];
        for (x, y) in [(-2, -2), (3, 3), (-9, 0), (0, 9)] {
            blit(&mut to, 5, 0, &sprite, x, y, 1.0, ([0.0; 3], 0.0));
        }
        assert_eq!(to.chunks(4).filter(|p| p[0] > 250).count(), 8);
        // The last two rows
        let mut strip = vec![0; 5 * 2 * 4];
        blit(&mut strip, 5, 3, &sprite, 3, 3, 1.0, ([0.0; 3], 0.0));
        assert_eq!(strip, to[60..]);
        // White with a fifth of red is still opaque.
        blit(&mut to, 5, 0, &sprite, 0, 0, 1.0, ([255.0, 0.0, 0.0], 1.0));
        assert!(to[0] >= 254 && (200..=206).contains(&to[1]) && to[3] >= 254, "{:?}", &to[..4]);
        // Red is halfway to a grey, but no more.
        let red = Sprite { size: (1, 1), pixels: vec![255, 0, 0, 255] };
        blit(&mut to, 5, 0, &red, 0, 0, 1.0, ([0.0; 3], 1.0));
        assert!((115..130).contains(&to[0]) && (18..25).contains(&to[1]) && to[1] == to[2], "{:?}", &to[..4]);
    }

    #[test]
    fn found_in_the_background() {
        use Action::{Accept, Back};
        let mut h = home();
        let with = |title: &str, console: &str| {
            let mut all = entries();
            all.push(Entry { path: format!("/games/{title}").into(), tags: game(title, console), ..Default::default() });
            all
        };
        // Deeper than what is on the screen: it is just there.
        h.offer(with("N5", "NES"));
        assert!(h.pending.is_none() && h.entries.len() == 12);
        h.set_games(entries());
        // A game beside those on the screen: only when the player wants it, and then from the top
        for a in [Action::Right, Accept, Accept] {
            h.handle(a);
        }
        h.offer(with("N5", "NES"));
        assert!(h.pending.is_some() && h.entries.len() == 11 && h.levels.len() == 3);
        assert_eq!(h.handle(Action::Up), Outcome::Closed);
        assert_eq!((h.handle(Back), h.levels.len(), h.entries.len(), h.levels[0].selected), (Outcome::Updated, 1, 12, 0));
        assert_eq!(h.handle(Back), Outcome::Nothing);
        // The row that the player is in is gone.
        h.handle(Action::Right);
        h.handle(Accept);
        h.offer(entries()[..3].to_vec());
        assert!(h.pending.is_some());
    }
}
