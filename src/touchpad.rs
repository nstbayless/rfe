//! The gamepad on a touch screen, for when there is no other: what is on it, where, and how it looks.
//! To the rest of rfe it is a gamepad like any (`Kind::Touch`), which src/android.rs has SDL pretend.
//! In a game it has what the emulated pad has, in the menus only what those use.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]
use crate::glyphs::{self, Glyph};
use crate::setup::PadType;
use crate::video::Layer;
use anyrender::{ImageRenderer, PaintScene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use kurbo::{Affine, BezPath, Circle, Point, Rect, RoundedRect, Shape, Stroke, Vec2};
use peniko::{Color, Fill};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What it says are its maker's and its product's number, which nobody has
pub const IDS: (u16, u16) = (0x7266, 0x7470);
/// The same for one on a page in a browser (webpad.rs)
pub const WEB_IDS: (u16, u16) = (0x7266, 0x7770);

/// What it is for now
#[derive(Clone, Debug, PartialEq)]
pub enum Face {
    Menu,
    /// The emulated pad, and the shape of the game's picture: its width by its height
    Game(PadType, f32),
    /// Nobody plays with it: there is only the way to the pause menu.
    Bare(f32),
    /// There is nothing on it.
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Does {
    /// One of `input::TARGETS`
    Press(usize),
    /// Four of them, from this one on: up, down, left and right of the cross, or left, right, up and down
    Cross(usize),
    /// The same, as far as it is pushed
    Stick(usize),
    /// To the pause menu
    Home,
}

#[derive(Clone, Debug, PartialEq)]
enum Art {
    Glyph(Glyph),
    /// In one piece, in four, or on a disc
    Cross(Cross),
    Stick { yellow: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cross {
    Whole,
    Split,
    Disc,
}

/// Its middle and its size: at first in parts of a button's size, then in pixels
#[derive(Clone, Debug)]
pub struct Key {
    pub does: Does,
    art: Art,
    at: (f64, f64),
    size: (f64, f64),
}

/// All that is on one side, from top to bottom
#[derive(Default)]
struct Side {
    /// The buttons at the front, which come first on both sides or on none
    front: Option<Vec<Key>>,
    /// Each with its height
    rest: Vec<(f64, Vec<Key>)>,
    /// Select and Start: below the others, or in the middle of the lower edge if the screen is upright
    small: Vec<(Does, Glyph)>,
}

/// Between two parts of a side
const GAP: f64 = 0.3;
const FRONT: f64 = 0.75;
/// Select and Start
const SMALL: (f64, f64) = (1.2, 0.6);
/// How wide a side is
const WIDE: f64 = 3.4;

impl Side {
    fn height(&self) -> f64 {
        self.rest.iter().map(|r| r.0).sum::<f64>() + GAP * self.rest.len().saturating_sub(1) as f64
    }
}

/// The whole of it on a screen
#[derive(Clone, Debug, Default)]
pub struct Pad {
    pub keys: Vec<Key>,
    /// What is left of the window for everything else: its left and top edge, width and height
    pub room: (i32, i32, u32, u32),
    /// How large a button is, in pixels
    unit: f64,
}

fn key(does: Does, art: Art, at: (f64, f64), size: f64) -> Key {
    Key { does, art, at, size: (size, size) }
}

/// Where a system has the buttons in front: the target, across, down (from the middle), and how large
fn faces(system: &str, has: &dyn Fn(usize) -> bool) -> Vec<(usize, f64, f64, f64)> {
    // Two rows of three, going up to the right
    let six = |low: [usize; 3], high: [usize; 3], small: f64| {
        let row = |t: [usize; 3], y: f64, size: f64| t.into_iter().enumerate().map(move |(i, t)| (t, (i as f64 - 1.0) * 1.1, y - (i as f64 - 1.0) * 0.22, size));
        row(low, 0.62, 1.0).chain(row(high, -0.55, small)).collect::<Vec<_>>()
    };
    let row = |t: [usize; 3]| t.into_iter().enumerate().map(|(i, t)| (t, (i as f64 - 1.0) * 1.12, (1.0 - i as f64) * 0.3, 1.05)).collect::<Vec<_>>();
    match system {
        "megadrive" | "segacd" | "32x" if has(9) || has(10) => six([1, 0, 8], [10, 9, 11], 0.82),
        "megadrive" | "segacd" | "32x" | "3do" => row([1, 0, 8]),
        "jaguar" => row([1, 0, 8]),
        "saturn" => six([0, 8, 11], [1, 9, 10], 0.82),
        "arcade" if has(10) || has(11) => six([0, 8, 11], [1, 9, 10], 1.0),
        "arcade" if has(9) => vec![(0, -0.6, 0.6, 1.0), (8, 0.6, 0.5, 1.0), (1, -0.6, -0.5, 1.0), (9, 0.6, -0.6, 1.0)],
        "arcade" if has(1) => row([0, 8, 1]),
        "pce" if has(1) || has(9) => six([1, 0, 8], [9, 10, 11], 1.0),
        // A and B, with the yellow ones above them
        "n64" => vec![(0, -0.25, 1.0, 1.05), (1, -1.05, 0.1, 1.05), (20, 0.0, -0.75, 0.72), (21, 1.3, -0.75, 0.72), (22, 0.65, -1.3, 0.72), (23, 0.65, -0.2, 0.72)],
        // Around the big A
        "gc" => vec![(8, 0.0, 0.1, 1.4), (0, -1.1, 0.85, 0.85), (9, 1.2, -0.05, 0.9), (1, -0.15, -1.1, 0.9)],
        _ if !has(8) && !has(1) && !has(9) => vec![(0, 0.0, 0.0, 1.5)],
        _ if has(0) && has(8) && !has(1) && !has(9) => vec![(0, -0.68, 0.32, 1.2), (8, 0.68, -0.32, 1.2)],
        _ => vec![(0, 0.0, 1.0, 1.0), (8, 1.0, 0.0, 1.0), (1, -1.0, 0.0, 1.0), (9, 0.0, -1.0, 1.0)],
    }
}

fn cross_of(system: &str) -> Cross {
    match system {
        "psx" | "ps2" | "psp" => Cross::Split,
        "xbox" | "megadrive" | "segacd" | "32x" | "saturn" => Cross::Disc,
        _ => Cross::Whole,
    }
}

/// What cores have added to a pad for other things, and what would only be in the way
fn is_extra(system: &str, target: usize, name: &str) -> bool {
    let name = name.to_lowercase();
    // These cores also have buttons for their picture's layout, and one stands in for the lower screen, which can be touched here.
    if matches!(system, "nds" | "3ds") && !crate::setup::known_buttons(system).iter().any(|k| k.0 == target) {
        return !name.contains("microphone");
    }
    let disk = system != "fds" && name.contains("disk");
    disk || ["turbo", "difficulty", "solar", "toggle", "color", "black/white", "numpad", "rotate", "mode switch", "a+b", "power", "booster"].iter().any(|w| name.contains(w))
}

/// Side by side
fn in_a_row(all: Vec<(Does, Glyph)>, size: (f64, f64), step: f64) -> Vec<Key> {
    let middle = (all.len() as f64 - 1.0) / 2.0;
    all.into_iter().enumerate().map(|(i, (does, glyph))| Key { does, art: Art::Glyph(glyph), at: ((i as f64 - middle) * step, 0.0), size }).collect()
}

fn sides(face: &Face) -> [Side; 2] {
    let (pad, _) = match face {
        Face::Menu => {
            let button = |target, c, x, y| key(Does::Press(target), Art::Glyph(Glyph::Icon(c)), (x, y), 1.1);
            let left = vec![(3.0, vec![key(Does::Cross(4), Art::Cross(Cross::Whole), (0.0, 0.0), 3.0)])];
            let start = vec![(Does::Press(3), Glyph::Word("START".into()))];
            let right = vec![(3.1, vec![
                button(0, glyphs::OK, 0.0, 1.05), button(8, glyphs::BACK, 1.05, 0.0), button(1, glyphs::SQUARE, -1.05, 0.0), button(9, glyphs::TRIANGLE, 0.0, -1.05),
            ])];
            return [Side { rest: left, small: start, ..Default::default() }, Side { rest: right, ..Default::default() }];
        }
        Face::Game(pad, aspect) => (pad, aspect),
        Face::Bare(_) | Face::Nothing => return Default::default(),
    };
    let system = pad.system.as_str();
    let name = |target: usize| {
        let name = pad.targets.iter().find(|t| t.0 == target).map(|t| t.1.as_str()).filter(|n| !is_extra(system, target, n))?;
        // Some have a second meaning after it, for while another one is held.
        let name = name.split(" / ").next().unwrap_or(name);
        Some(if name.eq_ignore_ascii_case("microphone") { "Mic" } else { name })
    };
    let has = |target: usize| name(target).is_some();
    let glyph = |target: usize| {
        let name = name(target).unwrap_or_default();
        match glyphs::emulated(system, target, name) {
            // A picture with the word below it is hard to read at this size.
            Glyph::Icon(_) if matches!(target, 2 | 3) && name.len() > 2 => Glyph::Framed(name.into()),
            // There is only room for the number.
            Glyph::Framed(text) => Glyph::Framed(text.strip_prefix("Button ").map_or(text.clone(), String::from)),
            other => other,
        }
    };
    let mut placed: Vec<usize> = Vec::new();
    let front_buttons: Vec<Key> = faces(system, &has).into_iter().filter(|f| has(f.0)).map(|(target, x, y, size)| {
        placed.push(target);
        key(Does::Press(target), Art::Glyph(glyph(target)), (x, y), size)
    }).collect();
    let (mut left, mut right) = (Side::default(), Side::default());

    // A WonderSwan's second four are a cross of buttons, above the first.
    let cursor = [10, 11, 13, 12].map(|t| name(t).is_some_and(|n| n.to_lowercase().contains("cursor")));
    if cursor == [true; 4] {
        placed.extend([10, 11, 12, 13]);
        let four = [(10, -0.75, 0.0), (11, 0.75, 0.0), (13, 0.0, -0.62), (12, 0.0, 0.62)];
        left.rest.push((2.0, four.into_iter().map(|(t, x, y)| key(Does::Press(t), Art::Glyph(Glyph::Icon(glyphs::arrow(name(t).unwrap_or_default()))), (x, y), 0.8)).collect()));
    }

    // The outer ones first on the left, last on the right, as if they were seen from above
    let rows = |targets: [usize; 3]| {
        let all: Vec<_> = targets.into_iter().filter(|t| has(*t) && !placed.contains(t)).map(|t| {
            let label = name(t).unwrap_or_default();
            // The pictures of these are of all sizes.
            (Does::Press(t), Glyph::Framed(["-Trigger", "-Shoulder", " Trigger"].iter().find_map(|end| label.strip_suffix(end)).unwrap_or(label).into()))
        }).collect();
        let (wide, step) = if all.len() > 2 { (1.0, 1.08) } else { (1.35, 1.5) };
        in_a_row(all, (wide, FRONT), step)
    };
    let (shoulders_left, shoulders_right) = (rows([12, 10, 14]), rows([15, 11, 13]));
    if !shoulders_left.is_empty() || !shoulders_right.is_empty() {
        (left.front, right.front) = (Some(shoulders_left), Some(shoulders_right));
    }

    let stick = |first: usize, yellow: bool| (2.3, vec![key(Does::Stick(first), Art::Stick { yellow }, (0.0, 0.0), 2.3)]);
    let has_stick = has(16) && !pad.aims || pad.turns;
    // On these the stick is what most games are played with.
    let stick_first = matches!(system, "n64" | "gc" | "dreamcast" | "3ds");
    if has_stick && (stick_first || pad.turns) {
        left.rest.push(stick(16, false));
    }
    if !pad.turns && (4..8).any(has) {
        let size = if has_stick && stick_first { 2.4 } else { 3.0 };
        left.rest.push((size, vec![key(Does::Cross(4), Art::Cross(cross_of(system)), (0.0, 0.0), size)]));
    }
    if has_stick && !stick_first && !pad.turns {
        left.rest.push(stick(16, false));
    }
    left.small = [2, 3].into_iter().filter(|t| has(*t)).map(|t| (Does::Press(t), glyph(t))).collect();

    if !front_buttons.is_empty() {
        right.rest.push((3.0, front_buttons));
    }
    if has(20) && !pad.aims && !placed.contains(&20) {
        // A Virtual Boy has two crosses.
        let is_cross = name(20).is_some_and(|n| n.to_lowercase().contains("d-pad"));
        right.rest.push(if is_cross { (3.0, vec![key(Does::Cross(20), Art::Cross(cross_of(system)), (0.0, 0.0), 3.0)]) } else { stick(20, system == "gc") });
    }
    [left, right]
}

pub fn lay_out(face: &Face, (width, height): (u32, u32)) -> Pad {
    if *face == Face::Nothing {
        return Pad { keys: Vec::new(), room: (0, 0, width, height), unit: 0.0 };
    }
    let (w, h) = (width.max(1) as f64, height.max(1) as f64);
    let upright = height > width;
    let mut sides = sides(face);
    let small = std::mem::take(&mut sides[0].small);
    let mut below = Vec::new();
    if upright {
        // Beside the way to the pause menu, if there is one
        below = in_a_row(small, SMALL, 0.0);
        for k in below.iter_mut().filter(|_| *face != Face::Menu) {
            k.at.0 = if k.does == Does::Press(2) { -1.6 } else { 1.6 };
        }
    } else if !small.is_empty() {
        sides[0].rest.push((SMALL.1, in_a_row(small, SMALL, 1.32)));
    }
    let front = if sides.iter().any(|s| s.front.is_some()) { FRONT + GAP } else { 0.0 };
    let tall = front + sides.iter().map(Side::height).fold(0.0, f64::max);
    let mut keys = Vec::new();
    // Where the middle of either side is, and its top
    let (unit, across, top, room);
    if upright {
        // Below everything else, with room for the small buttons in the middle and what Android has at the edge
        let high = if tall > 0.0 { tall + 0.15 + 1.0 } else { 1.3 };
        let largest = (w / 2.0 / WIDE).min(h * 0.45 / high);
        // A high picture, as of a DS, is as wide as the screen if that does not make the buttons much smaller.
        let left = match face {
            Face::Game(_, aspect) => (h - w / (*aspect as f64).max(0.1)) / high,
            _ => f64::INFINITY,
        };
        unit = largest.min(left.max(largest * 0.8));
        let band = high * unit;
        room = (0, 0, width, (h - band).round().max(1.0) as u32);
        (across, top) = ([w * 0.25, w * 0.75], h - band + 0.15 * unit);
    } else {
        // Beside the picture, which gives way if it leaves too little
        let aspect = match face {
            Face::Menu | Face::Nothing => f64::INFINITY,
            Face::Game(_, aspect) | Face::Bare(aspect) => (*aspect as f64).max(0.1),
        };
        // By itself, the way to the pause menu is not on the picture either.
        let least = if matches!(face, Face::Bare(_)) { (1.3 * 0.11 * h).min(0.2 * w) } else { (WIDE * 0.115 * h).min(0.2 * w) };
        let margin = ((w - h * aspect) / 2.0).max(least);
        unit = if tall > 0.0 { (margin / WIDE).min(h / (tall + 1.6)).min(h * 0.15) } else { h * 0.11 };
        room = (least.round() as i32, 0, (w - 2.0 * least.round()).max(1.0) as u32, height);
        // Below the button in the corner
        let free = h - (tall + 1.2) * unit;
        (across, top) = ([margin / 2.0, w - margin / 2.0], 1.2 * unit + free * 0.45);
    }
    for (side, across) in sides.into_iter().zip(across) {
        let mut put = |all: Vec<Key>, y: f64| keys.extend(all.into_iter().map(|k| {
            Key { at: (across + k.at.0 * unit, y + k.at.1 * unit), size: (k.size.0 * unit, k.size.1 * unit), ..k }
        }));
        let mut y = top;
        if let Some(all) = side.front {
            put(all, y + FRONT / 2.0 * unit);
        }
        y += front * unit;
        // The main parts are at the same height on both sides.
        for (high, all) in side.rest {
            put(all, y + high / 2.0 * unit);
            y += (high + GAP) * unit;
        }
    }
    let edge = h - 0.5 * unit;
    keys.extend(below.into_iter().map(|k| Key { at: (w / 2.0 + k.at.0 * unit, edge), size: (k.size.0 * unit, k.size.1 * unit), ..k }));
    if *face != Face::Menu {
        let size = 0.85 * unit;
        let at = if upright { (w / 2.0, edge) } else { (0.65 * unit, 0.65 * unit) };
        keys.push(Key { does: Does::Home, art: Art::Glyph(Glyph::Icon(glyphs::HOME)), at, size: (size, size) });
    }
    Pad { keys, room, unit }
}

impl Pad {
    /// What a finger there is on, which need not be exact
    fn key_at(&self, (x, y): (f64, f64)) -> Option<usize> {
        let far = |k: &Key| {
            let more = 0.22 * self.unit;
            ((x - k.at.0) / (k.size.0 / 2.0 + more)).hypot((y - k.at.1) / (k.size.1 / 2.0 + more))
        };
        self.keys.iter().enumerate().map(|(i, k)| (i, far(k))).filter(|k| k.1 < 1.15).min_by(|a, b| a.1.total_cmp(&b.1)).map(|k| k.0)
    }

    pub fn is_in_room(&self, (x, y): (f64, f64)) -> bool {
        let (left, top, width, height) = self.room;
        (left as f64..left as f64 + width as f64).contains(&x) && (top as f64..top as f64 + height as f64).contains(&y)
    }
}

/// Up, down, left and right, as bits, of a finger on a cross: also two at once
fn ways(from_middle: Vec2, size: f64) -> u32 {
    let far = from_middle.hypot();
    if far < size * 0.1 {
        return 0;
    }
    // A third of the way round is for each of the slanting ones.
    let slant = 0.42;
    let (x, y) = (from_middle.x / far, from_middle.y / far);
    (y < -slant) as u32 | ((y > slant) as u32) << 1 | ((x < -slant) as u32) << 2 | ((x > slant) as u32) << 3
}

struct Finger {
    id: u64,
    key: Option<usize>,
    at: (f64, f64),
}

/// What is pressed: how far each of `input::TARGETS` is, from 0 to 1
#[derive(Clone, Debug, PartialEq)]
pub struct Held(pub [f32; crate::input::TARGETS]);

/// The pad and the fingers on it
pub struct Touchpad {
    face: Face,
    window: (u32, u32),
    pub pad: Pad,
    fingers: Vec<Finger>,
    /// Pressed since the last `take`, which counts even if it was let go since
    fresh: u32,
    /// The way to the pause menu was pressed.
    pub home: bool,
    sprites: HashMap<String, (u64, (u32, u32), Arc<Vec<u8>>)>,
    count: u64,
}

impl Touchpad {
    pub fn new() -> Touchpad {
        Touchpad { face: Face::Menu, window: (0, 0), pad: Pad::default(), fingers: Vec::new(), fresh: 0, home: false, sprites: HashMap::new(), count: 1 << 40 }
    }

    /// True: it is another one now.
    pub fn set(&mut self, face: &Face, window: (u32, u32)) -> bool {
        if (&self.face, self.window) == (face, window) {
            return false;
        }
        if self.window != window {
            self.sprites.clear();
        }
        (self.face, self.window) = (face.clone(), window);
        self.pad = lay_out(face, window);
        // They are on something else.
        self.fingers.clear();
        self.fresh = 0;
        true
    }

    /// Whether this finger is the pad's
    pub fn down(&mut self, id: u64, at: (f64, f64)) -> bool {
        let key = self.pad.key_at(at);
        if key.is_none() && self.pad.is_in_room(at) {
            return false;
        }
        self.fingers.retain(|f| f.id != id);
        self.fingers.push(Finger { id, key, at });
        self.home |= key.is_some_and(|k| self.pad.keys[k].does == Does::Home);
        self.freshen();
        true
    }

    pub fn moved(&mut self, id: u64, at: (f64, f64)) -> bool {
        let Some(finger) = self.fingers.iter_mut().find(|f| f.id == id) else { return false };
        finger.at = at;
        // From one button to the next; but a cross or a stick is held on to.
        let stays = finger.key.is_some_and(|k| !matches!(self.pad.keys[k].does, Does::Press(_)));
        if !stays {
            finger.key = self.pad.key_at(at).filter(|k| matches!(self.pad.keys[*k].does, Does::Press(_)));
        }
        self.freshen();
        true
    }

    pub fn up(&mut self, id: u64) -> bool {
        let before = self.fingers.len();
        self.fingers.retain(|f| f.id != id);
        before != self.fingers.len()
    }

    pub fn let_go(&mut self) {
        self.fingers.clear();
        self.fresh = 0;
    }

    fn freshen(&mut self) {
        let held = self.held();
        (0..held.0.len()).filter(|t| held.0[*t] > 0.5).for_each(|t| self.fresh |= 1 << t);
    }

    fn held(&self) -> Held {
        let mut held = Held([0.0; crate::input::TARGETS]);
        for finger in &self.fingers {
            let Some(key) = finger.key.map(|k| &self.pad.keys[k]) else { continue };
            let from = Vec2::new(finger.at.0 - key.at.0, finger.at.1 - key.at.1);
            match key.does {
                Does::Press(target) => held.0[target] = 1.0,
                Does::Cross(first) => {
                    let ways = ways(from, key.size.0);
                    // Of the later ones left and right come first.
                    let order = if first == 4 { [4, 5, 6, 7] } else { [first + 2, first + 3, first, first + 1] };
                    order.into_iter().enumerate().filter(|(i, _)| ways >> i & 1 == 1).for_each(|(_, t)| held.0[t] = 1.0);
                }
                Does::Stick(first) => {
                    let push = pushed(from, key.size.0);
                    for (i, by) in [-push.x, push.x, -push.y, push.y].into_iter().enumerate() {
                        held.0[first + i] = by.max(0.0) as f32;
                    }
                }
                Does::Home => {}
            }
        }
        held
    }

    /// What is held now, and what was since the last call
    pub fn take(&mut self) -> Held {
        let mut held = self.held();
        for target in 0..held.0.len() {
            // A stick is where it is.
            if self.fresh >> target & 1 == 1 && target < 16 {
                held.0[target] = 1.0;
            }
        }
        self.fresh = 0;
        held
    }

    /// Everything to be seen of it, in the window
    pub fn layers(&mut self) -> Vec<Layer> {
        let mut layers = Vec::new();
        for (i, key) in self.pad.keys.iter().enumerate() {
            let mut finger = self.fingers.iter().filter(|f| f.key == Some(i)).map(|f| Vec2::new(f.at.0 - key.at.0, f.at.1 - key.at.1));
            let first = finger.next();
            let pressed = match key.does {
                Does::Cross(_) => first.map_or(0, |f| ways(f, key.size.0)),
                _ => first.is_some() as u32,
            };
            let size = ((key.size.0 * 1.06).ceil() as u32 + 2, (key.size.1 * 1.06).ceil() as u32 + 2);
            let mut put = |part: Part, pressed: u32, at: (f64, f64)| {
                let name = format!("{:?} {part:?} {pressed} {size:?}", key.art);
                let (id, size, pixels) = self.sprites.entry(name).or_insert_with(|| {
                    self.count += 1;
                    let mut pixels = Vec::new();
                    let middle = Point::new(size.0 as f64 / 2.0, size.1 as f64 / 2.0);
                    VelloCpuImageRenderer::new(size.0, size.1).render_to_vec(|scene| paint(scene, key, part, pressed, middle), &mut pixels);
                    (self.count, size, Arc::new(pixels))
                });
                layers.push(Layer { id: *id, size: *size, pixels: pixels.clone(), at: ((at.0 - size.0 as f64 / 2.0).round() as i32, (at.1 - size.1 as f64 / 2.0).round() as i32), alpha: 0.88 });
            };
            put(Part::Base, pressed, key.at);
            if matches!(key.art, Art::Stick { .. }) {
                let push = first.map_or(Vec2::ZERO, |f| pushed(f, key.size.0)) * key.size.0 * REACH;
                put(Part::Knob, pressed, (key.at.0 + push.x, key.at.1 + push.y));
            }
        }
        layers
    }
}

/// How far a stick's top goes, in parts of its size
const REACH: f64 = 0.27;

/// From -1 to 1, both ways
fn pushed(from_middle: Vec2, size: f64) -> Vec2 {
    let push = from_middle / (size * REACH * 1.2);
    if push.hypot() > 1.0 { push / push.hypot() } else { push }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Base,
    /// Of a stick, what is moved
    Knob,
}

struct Pen(BezPath);

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x as f64, -y as f64));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x as f64, -y as f64));
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to((a as f64, -b as f64), (x as f64, -y as f64));
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.curve_to((a as f64, -b as f64), (c as f64, -d as f64), (x as f64, -y as f64));
    }
    fn close(&mut self) {
        self.0.close_path();
    }
}

/// These characters side by side, as large as the font has them
fn outline(text: &str) -> BezPath {
    let (mut all, mut x) = (BezPath::new(), 0.0);
    for c in text.chars() {
        let Some((font, glyph)) = glyphs::FONTS.iter().filter_map(|f| FontRef::new(f).ok()).find_map(|f| f.charmap().map(c).map(|g| (f, g))) else { continue };
        let mut pen = Pen(BezPath::new());
        if let Some(outline) = font.outline_glyphs().get(glyph) {
            let _ = outline.draw(DrawSettings::unhinted(Size::new(1000.0), LocationRef::default()), &mut pen);
        }
        all.extend(Affine::translate((x, 0.0)) * pen.0);
        x += font.glyph_metrics(Size::new(1000.0), LocationRef::default()).advance_width(glyph).unwrap_or(0.0) as f64;
    }
    all
}

/// Into the middle of this area, as large as fits
fn fitted(path: BezPath, area: Rect) -> BezPath {
    let bounds = path.bounding_box();
    if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return path;
    }
    let scale = (area.width() / bounds.width()).min(area.height() / bounds.height());
    Affine::translate(area.center().to_vec2()) * Affine::scale(scale) * Affine::translate(-bounds.center().to_vec2()) * path
}

const LIGHT: Color = Color::from_rgb8(0xe6, 0xe8, 0xf0);
const YELLOW: Color = Color::from_rgb8(0xff, 0xd2, 0x3c);
/// Behind the letters, which are holes
const DARK: Color = Color::from_rgb8(0x16, 0x17, 0x1c);

fn darker(colour: Color, pressed: bool) -> Color {
    let [r, g, b, _] = colour.to_rgba8().to_u8_array();
    if pressed { Color::from_rgb8((r as f32 * 0.42) as u8, (g as f32 * 0.42) as u8, (b as f32 * 0.42) as u8) } else { colour }
}

/// `pressed`: for a cross, which of its ways
fn paint(scene: &mut impl PaintScene, key: &Key, part: Part, pressed: u32, middle: Point) {
    let area = Rect::from_center_size(middle, key.size);
    let size = key.size.0;
    let mut fill = |colour: Color, rule: Fill, path: &BezPath| scene.fill(rule, Affine::IDENTITY, colour, None, path, Default::default());
    match &key.art {
        Art::Glyph(glyph) => {
            let (colour, text) = match glyph {
                Glyph::Icon(c) | Glyph::Small(c) => (LIGHT, Err(*c)),
                Glyph::Yellow(c) => (YELLOW, Err(*c)),
                Glyph::Framed(text) | Glyph::Word(text) => (LIGHT, Ok(text)),
            };
            let colour = darker(colour, pressed != 0);
            match text {
                Err(c) => {
                    let path = fitted(outline(&c.to_string()), area);
                    // What is around it, without its holes
                    let bounds = path.bounding_box();
                    let round = if (bounds.width() / bounds.height() - 1.0).abs() < 0.12 { bounds.width() / 2.0 } else { bounds.height().min(bounds.width()) * 0.2 };
                    fill(DARK, Fill::NonZero, &RoundedRect::from_rect(bounds.inset(-1.0), round).to_path(0.1));
                    fill(colour, Fill::NonZero, &path);
                }
                Ok(text) => {
                    // Its letters are cut out of it, as those of the font's own.
                    let square = (key.size.0 / key.size.1 - 1.0).abs() < 0.12;
                    let round = area.height() * if square { 0.5 } else { 0.32 };
                    let shape = RoundedRect::from_rect(area, round).to_path(0.1);
                    fill(DARK, Fill::NonZero, &shape);
                    fill(colour, Fill::NonZero, &shape);
                    let inner = Rect::from_center_size(middle, (area.width() * if square { 0.66 } else { 0.8 }, area.height() * 0.42));
                    fill(DARK, Fill::NonZero, &fitted(outline(&text.to_uppercase()), inner));
                }
            }
        }
        Art::Cross(cross) => {
            let arm = size * if *cross == Cross::Disc { 0.27 } else { 0.31 };
            let far = size * if *cross == Cross::Disc { 0.4 } else { 0.5 };
            if *cross == Cross::Disc {
                fill(darker(LIGHT, true), Fill::NonZero, &Circle::new(middle, size / 2.0).to_path(0.1));
                fill(DARK, Fill::NonZero, &Circle::new(middle, size * 0.475).to_path(0.1));
            }
            if *cross != Cross::Split {
                // All of it in one, or its parts would show where they meet. Those that are pressed go over it.
                let bar = |size: (f64, f64)| RoundedRect::from_rect(Rect::from_center_size(middle, size), arm * 0.12).to_path(0.1);
                let mut whole = bar((arm, far * 2.0));
                whole.extend(bar((far * 2.0, arm)));
                fill(LIGHT, Fill::NonZero, &whole);
            }
            // Up, down, left and right: turned from the one that points up
            for (way, turn) in [0.0f64, 180.0, -90.0, 90.0].into_iter().enumerate() {
                let place = Affine::translate(middle.to_vec2()) * Affine::rotate(turn.to_radians());
                let mut path = BezPath::new();
                let round = arm * 0.2;
                let half = arm / 2.0;
                if *cross == Cross::Split {
                    let point = size * 0.07;
                    path.move_to((0.0, -point));
                    path.line_to((-half, -point - half));
                } else {
                    path.move_to((half, -half));
                    path.line_to((-half, -half));
                }
                path.line_to((-half, -far + round));
                path.quad_to((-half, -far), (-half + round, -far));
                path.line_to((half - round, -far));
                path.quad_to((half, -far), (half, -far + round));
                if *cross == Cross::Split {
                    path.line_to((half, -point_of(size) - half));
                }
                path.close_path();
                let down = pressed >> way & 1 == 1;
                if down || *cross == Cross::Split {
                    fill(darker(LIGHT, down), Fill::NonZero, &(place * path));
                }
                let mut tip = BezPath::new();
                let (top, wide) = (-far + arm * 0.28, arm * 0.24);
                tip.move_to((0.0, top));
                tip.line_to((wide, top + wide * 1.3));
                tip.line_to((-wide, top + wide * 1.3));
                tip.close_path();
                fill(DARK, Fill::NonZero, &(place * tip));
            }
        }
        Art::Stick { yellow } => {
            let colour = if *yellow { YELLOW } else { LIGHT };
            match part {
                Part::Base => {
                    fill(DARK.with_alpha(0.75), Fill::NonZero, &Circle::new(middle, size / 2.0).to_path(0.1));
                    scene.stroke(&Stroke::new(size * 0.03), Affine::IDENTITY, darker(colour, true), None, &Circle::new(middle, size * 0.48), Default::default());
                }
                Part::Knob => {
                    fill(darker(colour, pressed != 0), Fill::NonZero, &Circle::new(middle, size * 0.27).to_path(0.1));
                    scene.stroke(&Stroke::new(size * 0.02), Affine::IDENTITY, DARK, None, &Circle::new(middle, size * 0.2), Default::default());
                }
            }
        }
    }
}

/// How far a part of a cross in four is from its middle
fn point_of(size: f64) -> f64 {
    size * 0.07
}

/// Where the pages of the menus find `preview`'s pictures, with their number at the end
pub const PREVIEWS: &str = "/touchpad/";
static PICTURES: Mutex<Vec<(PadType, Arc<Vec<u8>>)>> = Mutex::new(Vec::new());

/// The address of a picture of what it will be in the game with this pad
pub fn preview(pad: &PadType) -> String {
    let mut all = PICTURES.lock().unwrap_or_else(|e| e.into_inner());
    let at = all.iter().position(|p| p.0 == *pad).unwrap_or_else(|| {
        all.push((pad.clone(), Arc::new(picture(pad))));
        all.len() - 1
    });
    format!("{PREVIEWS}{at}")
}

pub fn preview_file(number: &str) -> Option<Vec<u8>> {
    let all = PICTURES.lock().unwrap_or_else(|e| e.into_inner());
    all.get(number.parse::<usize>().ok()?).map(|p| p.1.to_vec())
}

/// As a PNG
fn picture(pad: &PadType) -> Vec<u8> {
    let (width, height) = (960, 440);
    let aspect = 4.0 / 3.0;
    let laid = lay_out(&Face::Game(pad.clone(), aspect), (width, height));
    let mut pixels = Vec::new();
    VelloCpuImageRenderer::new(width, height).render_to_vec(|scene| {
        let (left, _, wide, high) = laid.room;
        let wide_picture = (high as f64 * aspect as f64).min(wide as f64);
        let screen = Rect::from_center_size((left as f64 + wide as f64 / 2.0, height as f64 / 2.0), (wide_picture - 16.0, wide_picture / aspect as f64 - 16.0));
        scene.fill(Fill::NonZero, Affine::IDENTITY, Color::from_rgba8(0, 0, 0, 110), None, &screen, Default::default());
        scene.stroke(&Stroke::new(3.0), Affine::IDENTITY, darker(LIGHT, true), None, &screen, Default::default());
        for key in &laid.keys {
            let middle = Point::new(key.at.0, key.at.1);
            paint(scene, key, Part::Base, 0, middle);
            if matches!(key.art, Art::Stick { .. }) {
                paint(scene, key, Part::Knob, 0, middle);
            }
        }
    }, &mut pixels);
    png(pixels, (width, height))
}

/// `pixels`: RGBA, multiplied by their alpha, as PNGs are not
pub fn png(mut pixels: Vec<u8>, (width, height): (u32, u32)) -> Vec<u8> {
    for p in pixels.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a > 0 {
            (0..3).for_each(|i| p[i] = (p[i] as u32 * 255 / a).min(255) as u8);
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    if let Some(image) = image::RgbaImage::from_raw(width, height, pixels) {
        let _ = image.write_to(&mut out, image::ImageFormat::Png);
    }
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::Setup;

    const PHONE: (u32, u32) = (1612, 720);
    const SYSTEMS: [&str; 33] = [
        "nes", "fds", "gb", "gba", "nds", "snes", "n64", "vb", "pokemini", "gc", "wii", "3ds", "xbox", "32x", "megadrive", "sms", "gg", "sg1000", "segacd", "a2600", "a7800", "lynx",
        "jaguar", "ws", "ngp", "pce", "psx", "ps2", "psp", "saturn", "dreamcast", "3do", "arcade",
    ];

    fn pad(system: &str) -> PadType {
        Setup::new(system, "", &[], &[]).ports[0][0].clone()
    }

    fn upright((w, h): (u32, u32)) -> (u32, u32) {
        (h, w)
    }

    fn all_faces() -> Vec<(String, Face)> {
        let mut all = vec![("menu".into(), Face::Menu), ("bare".into(), Face::Bare(1.3))];
        for system in SYSTEMS {
            for (name, aspect) in [("", 4.0 / 3.0), (" wide", 16.0 / 9.0), (" high", 0.66)] {
                all.push((format!("{system}{name}"), Face::Game(pad(system), aspect)));
            }
        }
        let three = PadType { targets: pad("megadrive").targets.into_iter().filter(|t| !matches!(t.1.as_str(), "X" | "Y" | "Z" | "Mode")).collect(), ..pad("megadrive") };
        all.push(("megadrive3".into(), Face::Game(three, 1.3)));
        all
    }

    /// As melonDS DS names them
    #[test]
    fn a_core_with_more_buttons() {
        let mut nds = pad("nds");
        for t in &mut nds.targets {
            match t.0 {
                8 => t.1 = "A / ---".into(),
                1 => t.1 = "Y / Close Lid".into(),
                _ => {}
            }
        }
        nds.targets.extend([(12, "Microphone"), (13, "Next Screen Layout"), (15, "Touch Joystick"), (20, "Touch left"), (21, "Touch right")].map(|t| (t.0, t.1.to_string())));
        let laid = lay_out(&Face::Game(nds, 0.66), upright(PHONE));
        let art = |t: usize| laid.keys.iter().find(|k| k.does == Does::Press(t)).map(|k| k.art.clone());
        assert_eq!((art(8), art(1)), (Some(Art::Glyph(Glyph::Icon('\u{21d3}'))), Some(Art::Glyph(Glyph::Icon('\u{21d1}')))));
        assert_eq!((art(12), art(13), art(15)), (Some(Art::Glyph(Glyph::Framed("Mic".into()))), None, None));
        assert!(!laid.keys.iter().any(|k| k.does == Does::Stick(20)));
    }

    /// Nothing lies over anything else, over the picture or beyond the edge, and all that matters is there.
    #[test]
    fn everything_has_its_place() {
        for (name, face) in all_faces() {
            for window in [PHONE, upright(PHONE), (2400, 1080), (1080, 2400), (2048, 1536), (1536, 2048), (1280, 720)] {
                let laid = lay_out(&face, window);
                let area = |k: &Key| Rect::from_center_size((k.at.0, k.at.1), (k.size.0 * 0.96, k.size.1 * 0.96));
                let (left, top, w, h) = laid.room;
                let room = Rect::new(left as f64, top as f64, left as f64 + w as f64, top as f64 + h as f64);
                // Where the picture is in it; the menus fill it.
                let picture = match face {
                    Face::Game(_, shape) | Face::Bare(shape) if window.0 > window.1 => Rect::from_center_size(room.center(), (room.width().min(room.height() * shape as f64), room.height())),
                    _ => room,
                };
                assert!(w as f64 > window.0 as f64 * 0.55 && h as f64 > window.1 as f64 * 0.5, "{name} {window:?}: {:?}", laid.room);
                for (i, k) in laid.keys.iter().enumerate() {
                    let a = area(k);
                    assert!(a.x0 >= 0.0 && a.y0 >= 0.0 && a.x1 <= window.0 as f64 && a.y1 <= window.1 as f64, "{name} {window:?}: {k:?}");
                    if window.0 < window.1 || !matches!(face, Face::Bare(_)) && k.does != Does::Home {
                        assert!(a.intersect(picture).area() < 1.0, "{name} {window:?}: {k:?} on {picture:?}");
                    }
                    for other in &laid.keys[..i] {
                        let b = area(other);
                        let round = k.size.0 == k.size.1 && other.size.0 == other.size.1;
                        let apart = if round { (a.center() - b.center()).hypot() >= (a.width() + b.width()) / 2.0 } else { a.intersect(b).area() < 1.0 };
                        assert!(apart, "{name} {window:?}: {k:?} {other:?}");
                    }
                }
                if let Face::Game(pad, _) = &face {
                    let there = |t: usize| laid.keys.iter().any(|k| match k.does {
                        Does::Press(own) => own == t,
                        Does::Cross(first) | Does::Stick(first) => (first..first + 4).contains(&t),
                        Does::Home => false,
                    });
                    assert!(pad.targets.iter().all(|t| there(t.0)), "{name}: {:?}", pad.targets.iter().filter(|t| !there(t.0)).collect::<Vec<_>>());
                    assert!(laid.keys.iter().any(|k| k.does == Does::Home));
                }
            }
        }
    }

    /// Both screens of a DS are as wide as a phone.
    #[test]
    fn high_pictures() {
        for window in [upright(PHONE), (1080, 2400)] {
            let (_, _, w, h) = lay_out(&Face::Game(pad("nds"), 2.0 / 3.0), window).room;
            assert!(w == window.0 && h as f64 >= w as f64 * 1.5 - 1.0, "{w} {h}");
        }
    }

    #[test]
    fn fingers() {
        let mut t = Touchpad::new();
        t.set(&Face::Game(pad("snes"), 1.33), PHONE);
        let at = |t: &Touchpad, does: Does| t.pad.keys.iter().find(|k| k.does == does).map(|k| k.at).unwrap();
        let held = |h: Held| (0..h.0.len()).filter(|t| h.0[*t] > 0.5).collect::<Vec<_>>();
        let (cross, a) = (at(&t, Does::Cross(4)), at(&t, Does::Press(8)));
        // Up and right at once with one finger, and a button with another
        assert!(t.down(1, (cross.0 + 40.0, cross.1 - 40.0)) && t.down(2, a));
        assert_eq!(held(t.take()), [4, 7, 8]);
        // The cross is held on to far beyond its edge, and a button is not.
        assert!(t.moved(1, (cross.0 - 400.0, cross.1)) && t.moved(2, at(&t, Does::Press(0))));
        t.take();
        assert_eq!(held(t.take()), [0, 6]);
        assert!(t.up(1) && t.up(2) && !t.up(2));
        assert_eq!(held(t.take()), [0usize; 0]);
        // Pressed and let go before anyone looked
        assert!(t.down(3, a) && t.up(3));
        assert_eq!((held(t.take()), held(t.take())), (vec![8], vec![]));
        // The game's own, for its touch screen
        assert!(!t.down(4, (806.0, 360.0)) && !t.moved(4, a));
        assert!(!t.home && t.down(5, at(&t, Does::Home)) && t.home);
        // A stick goes as far as it is pushed.
        t.set(&Face::Game(pad("n64"), 1.33), PHONE);
        let stick = t.pad.keys.iter().find(|k| k.does == Does::Stick(16)).cloned().unwrap();
        t.down(1, (stick.at.0 + stick.size.0 * REACH * 0.6, stick.at.1));
        let h = t.take();
        assert!((h.0[17] - 0.5).abs() < 0.01 && h.0[16] == 0.0 && h.0[18] == 0.0, "{h:?}");
    }

    #[test]
    fn pressed_ones_are_darker() {
        let mut t = Touchpad::new();
        t.set(&Face::Menu, PHONE);
        let light = |t: &mut Touchpad| t.layers().iter().map(|l| l.pixels.iter().map(|p| *p as u64).sum::<u64>()).collect::<Vec<_>>();
        let before = light(&mut t);
        let ok = t.pad.keys.iter().position(|k| k.does == Does::Press(0)).unwrap();
        t.down(1, t.pad.keys[ok].at);
        let after = light(&mut t);
        assert!(after[ok] < before[ok] * 4 / 5);
        assert!((0..before.len()).all(|i| i == ok || before[i] == after[i]));
        t.up(1);
        assert_eq!(light(&mut t), before);
    }

    #[test]
    fn previews() {
        let (snes, nes) = (preview(&pad("snes")), preview(&pad("nes")));
        assert!(snes != nes && preview(&pad("snes")) == snes);
        let file = preview_file(&snes[PREVIEWS.len()..]).unwrap();
        assert_eq!(image::load_from_memory(&file).unwrap().to_rgba8().dimensions(), (960, 440));
        assert!(preview_file("x").is_none());
    }

    /// Not a test: writes pictures of all of them into $RFE_TOUCHPADS, to be looked at.
    #[test]
    #[ignore]
    fn show_all() {
        let folder = std::path::PathBuf::from(std::env::var_os("RFE_TOUCHPADS").expect("a folder"));
        for (name, face) in all_faces().into_iter().filter(|f| !f.0.contains(' ')) {
            for (kind, window) in [("wide", PHONE), ("high", upright(PHONE))] {
                let mut t = Touchpad::new();
                t.set(&face, window);
                let mut image = image::RgbaImage::from_pixel(window.0, window.1, image::Rgba([0, 0, 0, 255]));
                let (x, y, w, h) = t.pad.room;
                (y as u32..y as u32 + h).for_each(|y| (x as u32..x as u32 + w).for_each(|x| image.put_pixel(x, y, image::Rgba([40, 60, 120, 255]))));
                for l in t.layers() {
                    for (i, p) in l.pixels.chunks_exact(4).enumerate() {
                        let (x, y) = (l.at.0 + (i as u32 % l.size.0) as i32, l.at.1 + (i as u32 / l.size.0) as i32);
                        if let Some(to) = image.get_pixel_mut_checked(x.max(0) as u32, y.max(0) as u32) {
                            (0..3).for_each(|c| to[c] = (p[c] as u32 + to[c] as u32 * (255 - p[3] as u32) / 255).min(255) as u8);
                        }
                    }
                }
                image.save(folder.join(format!("{name}-{kind}.png"))).unwrap();
            }
        }
    }
}
