//! Which of the player's buttons does what: on an emulated pad, and in rfe's own menus.
//!
//! What is particular to a gamepad is in a file, mappings.json. The one that comes with rfe is
//! `SHIPPED`; what is in the player's own goes before it. `assets/gamepads/README.md` describes it.
//! Anything a file leaves open is worked out here, and what cannot be done well gets a warning.
use crate::input::{Faces, Kind, Layout, Model, Source, KEYS, TARGETS};
use crate::sdl::{Axis, Button};
use crate::setup::{known_buttons, PadType, Setup, WAYS};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, RwLock};

const SHIPPED: &str = include_str!("../assets/gamepads/mappings.json");

/// One to choose from
#[derive(Clone, Debug, PartialEq)]
pub struct Mapping {
    pub name: String,
    pub layout: Layout,
    /// What is wrong with it, for the player to read
    pub warnings: Vec<String>,
}

/// What the files can say apart from systems: see `PadType::list`
const SPECIAL: [&str; 4] = ["megadrive3", "wiisideways", "wiiclassic", "wiinunchuk"];

/// Where melonDS DS itself has everything
pub const MELONDS: &str = mark!("MelonDS Default");
/// The one a player made in the program (see `setup::Layouts`)
pub const CUSTOM: &str = mark!("custom");
/// What the others that rfe makes are called. They have these names in mappings.json too.
pub const NAMES: [&str; 4] = [mark!("standard"), mark!("nominal"), mark!("positional"), mark!("transposed")];
/// The same, but made for the stylus, see `with_touch`
pub const TOUCH_NAMES: [&str; 4] = [mark!("standard (touch)"), mark!("nominal (touch)"), mark!("positional (touch)"), mark!("transposed (touch)")];

/// Which button says yes in rfe's menus on a PlayStation gamepad; the other one of the two says no.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Confirm {
    /// Cross on a PlayStation 5's. Before that it was Circle in East Asia.
    #[default]
    Auto,
    Circle,
    Cross,
}

impl Confirm {
    pub const ALL: [(Confirm, &'static str); 3] = [(Confirm::Auto, "auto"), (Confirm::Circle, "circle"), (Confirm::Cross, "cross")];

    pub fn id(self) -> &'static str {
        Confirm::ALL[self as usize].1
    }

    pub fn from_id(id: &str) -> Confirm {
        Confirm::ALL.iter().find(|c| c.1 == id).map_or(Confirm::Auto, |c| c.0)
    }

    pub fn name(self) -> &'static str {
        match self {
            Confirm::Auto => t!("Auto"),
            Confirm::Circle => t!("Circle"),
            Confirm::Cross => t!("Cross"),
        }
    }

    pub fn next(self, up: bool) -> Confirm {
        Confirm::ALL[(self as usize + if up { 1 } else { 2 }) % 3].0
    }

    /// Is it Circle on this gamepad? `locale`: the user's
    fn is_circle(self, model: Model, locale: &str) -> bool {
        model.faces == Faces::Shapes && match self {
            Confirm::Auto => model.kind != Kind::Ps5 && is_east_asian(locale),
            set => set == Confirm::Circle,
        }
    }
}

/// "ja_JP.UTF-8"
fn is_east_asian(locale: &str) -> bool {
    let locale = locale.split(['.', '@']).next().unwrap_or_default();
    match locale.split_once('_') {
        Some((_, country)) => ["JP", "TW", "KR", "KP", "CN", "HK", "MO"].contains(&country),
        None => ["ja", "ko", "zh"].contains(&locale),
    }
}

static CONFIRM: AtomicU8 = AtomicU8::new(0);

pub fn set_confirm(how: Confirm) {
    CONFIRM.store(how as u8, Relaxed);
}

fn on_circle(model: Model) -> bool {
    Confirm::ALL[CONFIRM.load(Relaxed) as usize].0.is_circle(model, &crate::text::locale())
}

/// rfe's own menus. Of several, the first is the one to be shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Controls {
    pub confirm: Vec<Source>,
    /// Done with something; the same as confirming where there is nothing to be done with
    pub finish: Vec<Source>,
    pub cancel: Vec<Source>,
    /// Whatever else there is to do, like customizing a layout; with Start, the pause menu
    pub alt: Vec<Source>,
    /// Erase/Delete/Alt2: to delete with, and for the settings on the home screen. Those with too few
    /// buttons have none, and `alt` does it there.
    pub delete: Vec<Source>,
    /// A second `alt`, for testing inputs in the gamepad setup. If nothing is said, those for deleting.
    pub alt2: Vec<Source>,
    /// Up, down, left, right
    pub ways: [Vec<Source>; 4],
    /// Up and down in a text beside a list. Without them, `alt` is held and `ways` do it.
    pub scroll: [Vec<Source>; 2],
}

struct Book {
    /// The player's, then ours
    files: [Map<String, Value>; 2],
    problems: Vec<String>,
}

fn gamepads(text: &str) -> Result<Map<String, Value>, String> {
    let all: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    all.get("gamepads").and_then(Value::as_object).cloned().ok_or_else(|| t!("missing \"gamepads\"").to_string())
}

static BOOK: LazyLock<RwLock<Arc<Book>>> = LazyLock::new(|| RwLock::new(Arc::new(Book::new(Map::new(), Vec::new()))));

fn book() -> Arc<Book> {
    BOOK.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Reads the player's file (again); it is fine if there is none.
pub fn load(path: &Path) {
    let (own, problems) = match std::fs::read_to_string(path) {
        Ok(text) => match gamepads(&text) {
            Ok(own) => {
                let problems = mistakes(&own);
                (own, problems)
            }
            Err(e) => (Map::new(), vec![e]),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => (Map::new(), vec![e.to_string()]),
    };
    let problems: Vec<String> = problems.into_iter().map(|p| format!("mappings.json: {p}")).collect();
    problems.iter().for_each(|p| eprintln!("{p}"));
    *BOOK.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(Book::new(own, problems));
}

/// Like "057e:2019"
fn ids_of(key: &str) -> Option<(u16, u16)> {
    let (vendor, product) = key.split_once(':')?;
    let number = |s: &str| (s.len() == 4).then(|| u16::from_str_radix(s, 16).ok()).flatten();
    Some((number(vendor)?, number(product)?))
}

/// What can be told without knowing the game
fn mistakes(own: &Map<String, Value>) -> Vec<String> {
    let mut found = Vec::new();
    let known = |key: &str| Kind::from_id(key).is_some_and(Kind::is_mapped);
    for (key, pad) in own {
        if !known(key) && ids_of(key).is_none() {
            found.push(t!("unknown gamepad “{key}”", key));
        }
        let Some(pad) = pad.as_object() else {
            found.push(t!("“{key}” must be an object", key));
            continue;
        };
        let base = pad.get("base").map(|b| b.as_str().unwrap_or("?"));
        if base.is_some_and(|b| !known(b) && !(ids_of(b).is_some() && own.contains_key(b))) || base.is_none() && ids_of(key).is_some() {
            found.push(t!("“{key}”: missing “base”", key));
        }
        for part in pad.keys().filter(|k| !matches!(k.as_str(), "base" | "ui" | "positions" | "mappings")) {
            found.push(t!("unknown “{part}” in “{key}”", part, key));
        }
        for (systems, list) in pad.get("mappings").and_then(Value::as_object).into_iter().flatten() {
            for system in names(systems).filter(|s| *s != "*" && !SPECIAL.contains(s) && !gamechecker::systems::SYSTEMS.iter().any(|k| k.id == *s)) {
                found.push(t!("unknown system “{system}”", system));
            }
            for one in each(list) {
                let fine = match one {
                    Value::String(word) => word == "automatic" || NAMES.contains(&word.as_str()),
                    _ => one.get("buttons").is_some_and(Value::is_object),
                };
                if !fine {
                    found.push(t!("invalid mapping: {key}, {systems}", key, systems));
                }
            }
        }
    }
    found
}

fn names(list: &str) -> impl Iterator<Item = &str> {
    list.split(',').map(str::trim)
}

/// The elements of a list; anything else is a list of one.
fn each(value: &Value) -> &[Value] {
    value.as_array().map_or(std::slice::from_ref(value), |v| v.as_slice())
}

/// A place on a gamepad as the files can name it on any
fn place(name: &str) -> Option<Source> {
    Some(match name.to_lowercase().as_str() {
        "bottom" => Source::Button(Button::South),
        "right" => Source::Button(Button::East),
        "left" => Source::Button(Button::West),
        "top" => Source::Button(Button::North),
        "l1" => Source::Button(Button::LeftShoulder),
        "r1" => Source::Button(Button::RightShoulder),
        "l2" => Source::Axis(Axis::TriggerLeft, false),
        "r2" => Source::Axis(Axis::TriggerRight, false),
        "l3" => Source::Button(Button::LeftStick),
        "r3" => Source::Button(Button::RightStick),
        "select" => Source::Button(Button::Back),
        "start" => Source::Button(Button::Start),
        "guide" | "home" => Source::Button(Button::Guide),
        "d-pad up" => Source::Button(Button::DPadUp),
        "d-pad down" => Source::Button(Button::DPadDown),
        "d-pad left" => Source::Button(Button::DPadLeft),
        "d-pad right" => Source::Button(Button::DPadRight),
        _ => return None,
    })
}

/// The places in the order of libretro's buttons, which are those of a Super Nintendo pad and more
const PLACES: [&str; 16] = [
    "bottom", "left", "select", "start", "D-pad up", "D-pad down", "D-pad left", "D-pad right", "right", "top", "L1", "R1", "L2", "R2", "L3", "R3",
];

/// By what is printed on it
fn labelled(model: Model, name: &str) -> Option<Source> {
    model.sources().find(|s| s.label(model).eq_ignore_ascii_case(name))
}

/// Whatever a file calls it. `written_for`: the gamepad it is said of, from which this one may only
/// have copied; then the button in the same place is meant, not the one of the same name.
/// None: there is no such thing. It may still not be on this very pad.
fn source(name: &Value, written_for: Kind, model: Model) -> Option<Source> {
    if let Some(number) = name.as_u64() {
        return Button::ALL.get(number as usize).map(|b| Source::Button(*b));
    }
    let name = name.as_str()?;
    let here = || labelled(model, name);
    let there = || labelled(written_for.into(), name);
    let alike = written_for == model.kind || Model::from(written_for).faces == model.faces;
    if alike { here().or_else(there) } else { there().or_else(here) }.or_else(|| place(name))
}

impl Book {
    fn new(own: Map<String, Value>, problems: Vec<String>) -> Book {
        Book { files: [own, gamepads(SHIPPED).expect("mappings.json")], problems }
    }

    /// This one, and those it is based on
    fn chain(&self, start: &str) -> Vec<String> {
        let mut chain = vec![start.to_string()];
        while let Some(last) = chain.last() {
            let base = self.files.iter().find_map(|f| f.get(last)?.get("base")?.as_str());
            let next = base.unwrap_or("standard").to_string();
            if chain.contains(&next) {
                break;
            }
            chain.push(next);
        }
        chain
    }

    fn kind(&self, key: &str) -> Kind {
        self.chain(key).iter().find_map(|k| Kind::from_id(k)).unwrap_or(Kind::Standard)
    }

    fn chain_of(&self, model: Model) -> Vec<String> {
        let ids = format!("{:04x}:{:04x}", model.ids.0, model.ids.1);
        let by_ids = self.files.iter().flat_map(|f| f.keys()).find(|k| k.eq_ignore_ascii_case(&ids));
        match by_ids.filter(|k| self.kind(k) == model.kind) {
            Some(key) => self.chain(key),
            None => self.chain(model.kind.id()),
        }
    }

    /// The nearest that is said about it: what, and of which gamepad
    fn find<'a, T>(&'a self, model: Model, get: impl Fn(&'a Value) -> Option<T>) -> Option<(T, Kind)> {
        self.chain_of(model).iter().find_map(|key| self.files.iter().find_map(|f| get(f.get(key)?)).map(|v| (v, self.kind(key))))
    }

    /// What this gamepad has in a place
    fn at(&self, model: Model, name: &str) -> Option<Source> {
        match self.find(model, |pad| pad.get("positions")?.get(name)) {
            Some((said, kind)) => each(said).iter().filter_map(|n| source(n, kind, model)).find(|s| model.has(*s)),
            None => place(name).filter(|s| model.has(*s)),
        }
    }

    /// `systems`: the names that the files can have it under, the most particular first
    fn list(&self, model: Model, systems: &[&str]) -> (Vec<Value>, Kind) {
        let list = self.chain_of(model).iter().find_map(|key| {
            let of = |wanted: &[&str]| {
                self.files.iter().find_map(|f| {
                    let all = f.get(key)?.get("mappings")?.as_object()?;
                    wanted.iter().find_map(|w| all.iter().find(|(systems, _)| names(systems).any(|s| s == *w)))
                })
            };
            of(systems).or_else(|| of(&["*"])).map(|(_, list)| (each(list).to_vec(), self.kind(key)))
        });
        list.unwrap_or((Vec::new(), Kind::Standard))
    }

    /// `circle`: see `Confirm`
    fn ui(&self, model: Model, circle: bool) -> Controls {
        // The player's file goes before the settings.
        let own = || self.chain_of(model).iter().any(|key| self.files[0].get(key).and_then(|pad| pad.get("ui")).is_some_and(|ui| ui.get("confirm").or(ui.get("cancel")).is_some()));
        let (yes, no) = if circle && !own() { ("cancel", "confirm") } else { ("confirm", "cancel") };
        let list = |name: &str| -> Option<Vec<Source>> {
            let (said, kind) = self.find(model, |pad| pad.get("ui")?.get(name))?;
            Some(each(said).iter().filter_map(|n| source(n, kind, model)).filter(|s| model.has(*s)).collect())
        };
        let way = |name: &str, cross, axis, negative| list(name).unwrap_or_else(|| vec![Source::Button(cross), Source::Axis(axis, negative)]);
        let delete = list("delete").unwrap_or_default();
        Controls {
            alt2: list("alt2").unwrap_or_else(|| delete.clone()),
            confirm: list(yes).unwrap_or_default(),
            finish: list("finish").unwrap_or_default(),
            cancel: list(no).unwrap_or_default(),
            alt: list("alt").unwrap_or_default(),
            delete,
            ways: [
                way("up", Button::DPadUp, Axis::LeftY, true), way("down", Button::DPadDown, Axis::LeftY, false),
                way("left", Button::DPadLeft, Axis::LeftX, true), way("right", Button::DPadRight, Axis::LeftX, false),
            ],
            // On a touch screen there are no sticks in the menus.
            scroll: ["scroll up", "scroll down"].map(|name| list(name).filter(|_| model.kind != Kind::Touch).unwrap_or_default()),
        }
    }
}

pub fn ui(model: Model) -> Controls {
    book().ui(model, on_circle(model))
}

/// What the player says a device is, by its maker's and its product's number
pub fn kind_for(ids: (u16, u16)) -> Option<Kind> {
    let book = book();
    let key = book.files[0].keys().find(|k| ids_of(k) == Some(ids) && ids != (0, 0))?;
    Some(book.kind(key))
}

/// Is it worth a warning if there is no button for this? Not for what the core has added, nor for
/// what most games did without.
fn matters(system: &str, pad: &PadType, target: usize, name: &str) -> bool {
    // Not all games want a Wii Remote moved, and none is played with Home.
    if system == "wii" && ["Home", "Shake", "Tilt", "Pointer"].iter().any(|n| name.starts_with(n)) {
        return false;
    }
    let lower = name.to_lowercase();
    let extra = [
        "turbo", "difficulty", "solar", "toggle", "color", "black/white", "numpad", "reset", "rotate", "mode switch", "coin", "console", "a+b", "disk", "power",
        "booster", "trigger",
    ];
    let has = |t: usize| pad.targets.iter().any(|p| p.0 == t);
    pad.aims || match system {
        "pce" => !matches!(name, "III" | "IV" | "V" | "VI"),
        "arcade" => !matches!(name, "Button 3" | "Button 4" | "Button 5" | "Button 6"),
        "megadrive" | "segacd" | "32x" => name != "Mode",
        "vb" => !(matches!(target, 12..=15) && has(20)),
        "psp" => target < 20,
        // What is not on a DS: the microphone, the layout of the screens and so on
        "nds" => target < 12,
        // Of Mupen64Plus: it would make the C buttons of others while it is held.
        "n64" => name != "C Buttons Mode",
        _ => true,
    } && !extra.iter().any(|w| lower.contains(w))
}

#[derive(Clone, Copy, PartialEq)]
enum By {
    Name,
    Place,
    /// By place, but the bottom button for the right one and the left one for the top one
    Transposed,
    /// By place, and nothing of rfe's own
    Core,
}

/// What on the gamepad of a touch screen stands for each target: src/android.rs presses it.
const TOUCH: [Source; TARGETS] = {
    use Source::{Axis as A, Button as B};
    [
        B(Button::South), B(Button::West), B(Button::Back), B(Button::Start), B(Button::DPadUp), B(Button::DPadDown), B(Button::DPadLeft), B(Button::DPadRight),
        B(Button::East), B(Button::North), B(Button::LeftShoulder), B(Button::RightShoulder), A(Axis::TriggerLeft, false), A(Axis::TriggerRight, false), B(Button::LeftStick), B(Button::RightStick),
        A(Axis::LeftX, true), A(Axis::LeftX, false), A(Axis::LeftY, true), A(Axis::LeftY, false), A(Axis::RightX, true), A(Axis::RightX, false), A(Axis::RightY, true), A(Axis::RightY, false),
    ]
};

/// The four directions of the crosses and sticks, in the order of `WAYS`
const CROSSES: [[usize; 4]; 3] = [[6, 7, 4, 5], [16, 17, 18, 19], [20, 21, 22, 23]];

/// While it is made, everything has just one.
type Single = [Option<Source>; TARGETS];

struct Builder<'a> {
    book: &'a Book,
    system: &'a str,
    model: Model,
    pad: &'a PadType,
    layout: Single,
    /// L2 and R2, if they are to do what L1 and R1 do whatever else the core has for them
    shared: Option<[Source; 2]>,
    /// What does the same as what is in `layout`, or stands in for it if there is nothing
    also: Vec<(usize, Source)>,
}

impl Builder<'_> {
    fn has(&self, target: usize) -> bool {
        self.pad.targets.iter().any(|t| t.0 == target)
    }

    fn free(&self, source: Source) -> bool {
        self.model.has(source) && !self.layout.contains(&Some(source)) && !self.shared.is_some_and(|s| s.contains(&source)) && !self.also.iter().any(|a| a.1 == source)
    }

    fn at(&self, name: &str) -> Option<Source> {
        self.book.at(self.model, name)
    }

    /// Where the pad has something, by the core's name for it, or else by the usual one
    fn target(&self, name: &str) -> Option<usize> {
        let is = |t: &&(usize, String)| t.1.eq_ignore_ascii_case(name);
        // What arcade cores call buttons depends on the game.
        let by_core = self.pad.targets.iter().find(is).map(|t| t.0).filter(|_| self.system != "arcade");
        by_core.or_else(|| known_buttons(self.system).iter().find(is).map(|t| t.0).filter(|t| self.has(*t)))
    }

    /// What a file says. Returns what is wrong with that.
    fn follow(&mut self, buttons: &Map<String, Value>, written_for: Kind) -> Vec<String> {
        let mut problems = Vec::new();
        let mut single: Vec<(usize, &Value)> = Vec::new();
        for (name, value) in buttons {
            let four = WAYS.map(|way| self.target(&format!("{name} {way}")));
            if let [Some(_), Some(_), Some(_), Some(_)] = four {
                for (way, target) in WAYS.iter().zip(four.into_iter().flatten()) {
                    let sources = each(value).iter().filter_map(Value::as_str).map(|v| source(&format!("{v} {way}").into(), written_for, self.model));
                    self.layout[target] = sources.flatten().find(|s| self.model.has(*s));
                }
            } else if let Some(target) = self.target(name) {
                single.push((target, value));
            } else if !known_buttons(self.system).iter().any(|t| t.1.eq_ignore_ascii_case(name) || t.1.eq_ignore_ascii_case(&format!("{name} left"))) {
                problems.push(t!("unknown {system} button “{name}”", system = gamechecker::systems::name_of(self.system), name));
            }
            for one in each(value).iter().filter(|v| !v.is_null()) {
                let there_is = |model: Model| {
                    let with_way = one.as_str().map(|v| Value::from(format!("{v} left")));
                    source(one, written_for, model).or_else(|| source(&with_way?, written_for, model)).is_some()
                };
                // In a list there can be some that only a few of these gamepads have.
                if !there_is(self.model) && !(value.is_array() && Kind::ALL.into_iter().any(|k| there_is(k.into()))) {
                    problems.push(t!("gamepad has no {one}", one));
                }
            }
        }
        // Before the buttons, so that a list of several can step back for a stick
        self.sticks();
        // The order in a file does not count, so the most important first
        single.sort_by_key(|(target, _)| self.pad.targets.iter().position(|t| t.0 == *target));
        for (target, value) in single {
            let choices = each(value).iter().filter_map(|n| source(n, written_for, self.model)).filter(|s| self.model.has(*s));
            // Something definite counts even if it is in use already.
            let choice = choices.into_iter().find(|s| !value.is_array() || self.free(*s));
            if self.layout[target].is_none() {
                self.layout[target] = choice;
            }
        }
        problems
    }

    /// More buttons for something: all of a list that the gamepad has. To be called after `follow`
    fn follow_also(&mut self, also: &Map<String, Value>, written_for: Kind) -> Vec<String> {
        let mut problems = Vec::new();
        for (name, value) in also {
            let Some(target) = self.target(name) else {
                if !known_buttons(self.system).iter().any(|t| t.1.eq_ignore_ascii_case(name)) {
                    problems.push(t!("unknown {system} button “{name}”", system = gamechecker::systems::name_of(self.system), name));
                }
                continue;
            };
            for source in each(value).iter().filter_map(|n| source(n, written_for, self.model)) {
                if self.free(source) {
                    self.also.push((target, source));
                }
            }
        }
        problems
    }

    /// Cross to cross and stick to stick, as far as there are any
    fn sticks(&mut self) {
        let model = self.model;
        let stick = |x, y| [Source::Axis(x, true), Source::Axis(x, false), Source::Axis(y, true), Source::Axis(y, false)];
        let (left, right) = (stick(Axis::LeftX, Axis::LeftY), stick(Axis::RightX, Axis::RightY));
        let on_pad = |s: &[Source; 4]| s.iter().all(|s| model.has(*s));
        let cross = ["D-pad left", "D-pad right", "D-pad up", "D-pad down"].map(|n| self.at(n));
        let cross: Option<[Source; 4]> = if cross.iter().all(Option::is_some) { Some(cross.map(|s| s.expect("just looked"))) } else { None };
        // Some adapters make a stick of a cross.
        let real = on_pad(&left) && !model.stick_is_cross();
        let cross = cross.or((on_pad(&left) && (!real || !self.has(16))).then_some(left));
        // A cross would tilt a Wii Remote with every press.
        let tilts = self.pad.targets.iter().any(|t| t.0 == 16 && t.1.starts_with("Tilt"));
        self.set_four(CROSSES[1], if real { Some(left) } else { cross.filter(|_| !tilts) });
        let taken = real && cross.is_some_and(|c| c != left && c.iter().any(|s| self.layout.contains(&Some(*s))));
        self.set_four(CROSSES[0], cross.filter(|_| !taken));
        // An N64 pad's C buttons are no stick, even if an adapter says so.
        self.set_four(CROSSES[2], Some(right).filter(|r| on_pad(r) && model.kind != Kind::N64));
    }

    /// Unless any of them is set already
    fn set_four(&mut self, four: [usize; 4], from: Option<[Source; 4]>) {
        if let Some(from) = from.filter(|_| four.iter().all(|t| self.layout[*t].is_none())) {
            four.into_iter().zip(from).filter(|(t, _)| self.pad.targets.iter().any(|p| p.0 == *t)).for_each(|(t, s)| self.layout[t] = Some(s));
        }
    }

    /// Is it unlike a standard gamepad, so that the file says what is where?
    fn odd(&self) -> bool {
        self.book.find(self.model, |pad| pad.get("positions")).is_some()
    }

    fn by_name(&mut self) {
        // These have an L and an R that belong to the triggers, not to the shoulder buttons of that name.
        let triggers = matches!(self.system, "saturn") && !self.odd() || matches!(self.system, "gc" | "dreamcast") && !self.odd() && self.at("L2").is_some();
        for (target, name) in self.pad.targets.iter().filter(|t| t.0 < 16 && !(4..8).contains(&t.0)) {
            if self.layout[*target].is_none() && !(triggers && matches!(target, 12 | 13)) {
                self.layout[*target] = labelled(self.model, name).filter(|s| self.free(*s));
            }
        }
    }

    /// libretro names buttons by where they are on a Super Nintendo pad, and cores put a pad's
    /// buttons where they were on it.
    /// `matter`: just what is needed, or just the rest
    fn by_place(&mut self, transposed: bool, matter: bool) {
        let mut places: [usize; 16] = std::array::from_fn(|i| i);
        if self.system == "gc" {
            // Its big A is at the bottom, with B left of it; Dolphin goes by the names.
            (places[8], places[0], places[9], places[1]) = (0, 1, 8, 9);
        }
        if transposed && (self.has(8) || self.has(9)) {
            places.swap(0, 8);
            places.swap(1, 9);
        } else if transposed {
            // Just two, at the bottom and the left, which become the right and the bottom.
            (places[0], places[1]) = (places[8], places[0]);
        }
        if self.has(12) && !self.has(10) && (self.odd() || self.at("L2").is_none()) {
            // Its only two at the front
            (places[12], places[13]) = (10, 11);
        }
        for (target, name) in self.pad.targets.iter().filter(|t| t.0 < 16 && !(4..8).contains(&t.0)) {
            if self.layout[*target].is_none() && matters(self.system, self.pad, *target, name) == matter {
                self.layout[*target] = self.at(PLACES[places[*target]]).filter(|s| self.free(*s));
            }
        }
    }

    /// What still has no button gets one of those left over.
    fn fill(&mut self) {
        let c_buttons = matches!(self.system, "n64" | "vb") && CROSSES[2].iter().all(|t| self.layout[*t].is_none());
        let spare = |s: &Source| matches!(s, Source::Button(b) if !matches!(b, Button::Start | Button::Guide | Button::Misc1 | Button::Touchpad
            | Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight)) || matches!(s, Source::Axis(Axis::TriggerLeft | Axis::TriggerRight, _));
        for (target, name) in &self.pad.targets {
            let button = *target < 16 && !matches!(target, 3..=7) || c_buttons && *target >= 20;
            if !button || self.layout[*target].is_some() || self.also.iter().any(|a| a.0 == *target) || !matters(self.system, self.pad, *target, name) {
                continue;
            }
            let sides: [&str; 4] = match target {
                11 | 13 => ["R1", "R2", "L1", "L2"],
                10 | 12 => ["L1", "L2", "R1", "R2"],
                _ => ["left", "top", "right", "bottom"],
            };
            let usual = labelled(self.model, name).into_iter().chain(sides.into_iter().chain(["left", "top", "right", "bottom", "L1", "R1", "L2", "R2"]).filter_map(|n| self.at(n)));
            self.layout[*target] = usual.chain(self.model.sources()).find(|s| spare(s) && self.free(*s));
        }
    }

    fn finish(mut self, by: By) -> Layout {
        if self.model.kind == Kind::Keyboard {
            let place = KEYS.map(|k| (k != 0).then_some(Source::Key(k)));
            let mut keys = place;
            if by == By::Transposed && (self.has(8) || self.has(9)) {
                keys.swap(0, 8);
                keys.swap(1, 9);
            } else if by == By::Transposed {
                (keys[0], keys[1]) = (keys[8], keys[0]);
            }
            if self.system == "gc" {
                (keys[8], keys[0], keys[9], keys[1]) = (keys[0], keys[1], keys[8], keys[9]);
            }
            if self.pad.aims {
                CROSSES[1].iter().zip(CROSSES[0]).for_each(|(stick, cross)| keys[*stick] = place[cross]);
            }
            (0..TARGETS).filter(|t| !self.has(*t)).for_each(|t| keys[t] = None);
            return several(keys);
        }
        if self.model.kind == Kind::Touch {
            // It shows what is on the emulated pad, and that is what it is.
            let mut same = TOUCH.map(Some);
            (0..TARGETS).filter(|t| !self.has(*t)).for_each(|t| same[t] = None);
            return several(same);
        }
        // A DS has only two at the front, so all four are those.
        if let ("nds", Some(left), Some(right)) = (self.system, self.at("L2"), self.at("R2")) {
            self.shared = Some([left, right]).filter(|_| by != By::Core && self.free(left) && self.free(right));
        }
        self.sticks();
        if by == By::Name {
            self.by_name();
        }
        self.by_place(by == By::Transposed, true);
        self.fill();
        self.by_place(by == By::Transposed, false);
        self.with_triggers()
    }

    /// If only the shoulder buttons do something and not the triggers behind them, those do the same.
    fn with_triggers(&self) -> Layout {
        let mut layout = several(self.layout);
        self.also.iter().for_each(|(target, source)| layout[*target].push(*source));
        if let Some(shared) = self.shared {
            layout[10..12].iter_mut().zip(shared).for_each(|(l, s)| l.push(s));
            return layout;
        }
        let pairs = [(Button::LeftShoulder, Axis::TriggerLeft), (Button::RightShoulder, Axis::TriggerRight)].map(|(b, a)| (Source::Button(b), Source::Axis(a, false)));
        if !self.odd() && pairs.iter().all(|(shoulder, trigger)| self.layout.contains(&Some(*shoulder)) && self.free(*trigger)) {
            for (shoulder, trigger) in pairs {
                layout.iter_mut().filter(|l| l.contains(&shoulder)).for_each(|l| l.push(trigger));
            }
        }
        layout
    }
}

fn several(single: Single) -> Layout {
    single.map(|s| s.into_iter().collect())
}

/// The same on a DS or 3DS, but with all four shoulder buttons as L and R, and a click on the right stick, which moves the
/// stylus, touches. None: the core has no button for that, or the gamepad lacks one.
fn with_touch(book: &Book, system: &str, model: Model, pad: &PadType, plain: &Layout) -> Option<Layout> {
    if !matches!(system, "nds" | "3ds") || pad.aims || matches!(model.kind, Kind::Touch | Kind::Keyboard) {
        return None;
    }
    let (touch, _) = pad.targets.iter().find(|(t, name)| *t < 16 && ["touch", "stylus"].iter().any(|w| name.to_lowercase().contains(w)))?;
    let [left, right, click] = ["L2", "R2", "R3"].map(|n| book.at(model, n));
    let (left, right, click) = (left?, right?, click?);
    let mut layout = plain.clone();
    layout.iter_mut().for_each(|l| l.retain(|s| ![left, right, click].contains(s)));
    for (target, source) in [(10, left), (11, right), (*touch, click)] {
        layout[target].push(source);
    }
    // Whatever else could touch does not have to.
    layout[*touch] = vec![click];
    Some(layout)
}

/// The mappings to choose from, the first of which is chosen at first, unless there is `custom`. On Android that is one for the stylus.
pub fn mappings(system: &str, model: Model, pad: &PadType, custom: Option<Layout>) -> (Vec<Mapping>, usize) {
    mappings_on(cfg!(target_os = "android"), on_circle(model), system, model, pad, custom)
}

/// `touch_first`: those of `with_touch` go before the others. `circle`: see `Confirm`
fn mappings_on(touch_first: bool, circle: bool, system: &str, model: Model, pad: &PadType, custom: Option<Layout>) -> (Vec<Mapping>, usize) {
    let book = book();
    let builder = || Builder { book: &book, system, model, pad, layout: [None; TARGETS], shared: None, also: Vec::new() };
    let mut all: Vec<Mapping> = Vec::new();
    let mut preferred: Option<Layout> = None;
    let mut add = |name: &str, layout: Layout, mut warnings: Vec<String>| {
        if name == CUSTOM || !all.iter().any(|m| m.layout == layout) {
            warnings.extend(shortcomings(system, model, pad, &layout));
            warnings.splice(0..0, book.problems.first().cloned());
            all.push(Mapping { name: name.into(), layout, warnings });
        }
    };
    let on_pad = |name: &str| pad.targets.iter().any(|t| t.1 == name);
    let on_host = |name: &str| labelled(model, name).is_some();
    let nominal = ["A", "B"].iter().all(|n| on_pad(n) && on_host(n));
    let (list, written_for) = book.list(model, &pad.list(system));
    let mut list = match model.kind {
        // Always the same, and nothing to change about it
        Kind::Touch => vec!["standard".into()],
        Kind::Keyboard => vec!["automatic".into()],
        _ if pad.aims => vec!["automatic".into()],
        _ => list,
    };
    // Those for gamepads with all of some places go before the others, if this is one.
    let suits = |one: &Value| one.get("needs").map(|n| each(n).iter().filter_map(Value::as_str).all(|place| book.at(model, place).is_some()));
    list.retain(|one| suits(one) != Some(false));
    let other = if model.faces == Faces::Bayx { "xbox" } else { "nintendo" };
    list.retain(|one| one.get("for").is_none_or(|f| f != other));
    if list.iter().any(|one| suits(one).is_some()) {
        list.retain(|one| suits(one).is_some());
    }
    let custom = custom.filter(|_| model.kind != Kind::Touch);
    // What goes by where Xbox's letters are is not what a gamepad with Nintendo's should begin with.
    let elsewhere = |one: &Value| nominal && model.faces == Faces::Bayx && one.get("letters").is_some_and(|l| l == "xbox");
    list.sort_by_key(elsewhere);
    for one in &list {
        let words: &[&str] = match one.as_str() {
            Some("automatic") if nominal && !pad.aims => &["nominal", "positional"],
            Some("automatic") => &["standard", "transposed"],
            Some(word) => &[word],
            None => {
                let Some(buttons) = one.get("buttons").and_then(Value::as_object) else { continue };
                let mut b = builder();
                let mut warnings: Vec<String> = one.get("warning").and_then(Value::as_str).map(String::from).into_iter().collect();
                let mut problems = b.follow(buttons, written_for);
                if let Some(also) = one.get("also").and_then(Value::as_object) {
                    problems.extend(b.follow_also(also, written_for));
                }
                warnings.extend(problems.into_iter().map(|p| format!("mappings.json: {p}")));
                let by_name = one.get("rest").is_some_and(|r| r == "nominal");
                let name = if elsewhere(one) { "transposed" } else if by_name && !nominal { "standard" } else { one.get("name").and_then(Value::as_str).unwrap_or(mark!("unnamed")) };
                let layout = b.finish(if by_name { By::Name } else { By::Place });
                if model.faces == Faces::Shapes && one.get("confirm").is_some_and(|c| c == if circle { "right" } else { "bottom" }) {
                    preferred.get_or_insert_with(|| layout.clone());
                }
                add(name, layout, warnings);
                continue;
            }
        };
        for word in words {
            let by = match *word {
                "nominal" if !nominal => continue,
                "transposed" if pad.aims => continue,
                "nominal" => By::Name,
                "transposed" => By::Transposed,
                _ => By::Place,
            };
            add(word, builder().finish(by), Vec::new());
        }
    }
    let mut touching: Vec<Mapping> = Vec::new();
    for plain in &all {
        let Some(layout) = with_touch(&book, system, model, pad, &plain.layout) else { continue };
        if !touching.iter().any(|m| m.layout == layout) {
            touching.push(Mapping { name: format!("{} (touch)", plain.name), warnings: shortcomings(system, model, pad, &layout), layout });
        }
    }
    // Some are so to begin with.
    all.retain(|m| !touching.iter().any(|t| t.layout == m.layout));
    let at = if touch_first { 0 } else { all.len() };
    all.splice(at..at, touching);
    let mut add = |name: &str, layout: Layout| {
        if name == CUSTOM || !all.iter().any(|m| m.layout == layout) {
            all.push(Mapping { name: name.into(), warnings: shortcomings(system, model, pad, &layout), layout });
        }
    };
    if pad.of_melonds && !pad.aims && !matches!(model.kind, Kind::Touch | Kind::Keyboard) {
        add(MELONDS, builder().finish(By::Core));
    }
    if let Some(layout) = custom {
        add(CUSTOM, layout);
        let last = all.len() - 1;
        return (all, last);
    }
    if all.is_empty() {
        all.push(Mapping { name: "standard".into(), layout: builder().finish(By::Place), warnings: Vec::new() });
        let warnings = shortcomings(system, model, pad, &all[0].layout);
        all[0].warnings = warnings;
    }
    let first = preferred.and_then(|p| all.iter().position(|m| m.layout == p)).unwrap_or(0);
    (all, first)
}

/// "Left stick" for "Left stick up"
fn whole(name: &str) -> &str {
    WAYS.iter().find_map(|w| name.strip_suffix(w)).unwrap_or(name).trim()
}

/// What a player should know before they choose this layout
pub fn shortcomings(system: &str, model: Model, pad: &PadType, layout: &Layout) -> Vec<String> {
    let mut out = Vec::new();
    let keyboard = model.kind == Kind::Keyboard;
    let name_of = |target: usize| pad.targets.iter().find(|t| t.0 == target).map_or("", |t| t.1.as_str());
    let matter: Vec<&(usize, String)> = pad.targets.iter().filter(|t| matters(system, pad, t.0, &t.1)).collect();
    let mut missing: Vec<&str> = Vec::new();
    for (target, name) in &matter {
        if !layout[*target].is_empty() {
            continue;
        }
        let four = CROSSES.iter().find(|c| c.contains(target));
        let all = four.is_some_and(|c| c.iter().all(|t| layout[*t].is_empty() && !name_of(*t).is_empty()));
        let name = if all { whole(name) } else { name };
        if !missing.contains(&name) {
            missing.push(name);
        }
    }
    if !missing.is_empty() {
        out.push(t!("No {buttons}", buttons = missing.join(", ")));
    }
    if pad.aims {
        return out;
    }
    for four in &CROSSES[1..] {
        let sources = four.map(|t| &layout[t]);
        let name = whole(name_of(four[0]));
        // An N64's C buttons and a Virtual Boy's second cross are buttons to begin with.
        let digital = name == "C" || name.to_lowercase().contains("d-pad");
        let on_buttons = sources.iter().all(|s| {
            !s.is_empty() && s.iter().all(|s| !matches!(s, Source::Axis(..)) || matches!(s, Source::Axis(Axis::LeftX | Axis::LeftY, _)) && model.stick_is_cross())
        });
        if name.is_empty() || digital || !on_buttons || !matter.iter().any(|t| t.0 == four[0]) {
            continue;
        }
        let shared = CROSSES[0].iter().any(|t| layout[*t].iter().any(|s| sources.iter().any(|all| all.contains(s))));
        out.push(if shared { t!("{name} = D-pad", name) } else { t!("{name} not analog", name) });
    }
    let half: Vec<&str> = [12, 13].into_iter().filter(|t| matches!(system, "gc" | "dreamcast" | "xbox") && !layout[*t].is_empty() && layout[*t].iter().all(|s| match s {
        Source::Axis(Axis::TriggerLeft | Axis::TriggerRight, _) => !model.kind.has_analog_triggers(),
        Source::Axis(..) => false,
        _ => true,
    })).map(name_of).filter(|n| !n.is_empty()).collect();
    if !half.is_empty() {
        out.push(t!("{name} not analog", name = half.join(", ")));
    }
    if keyboard {
        return out;
    }
    let play: Vec<(&str, &Vec<Source>)> = matter.iter().filter(|t| !matches!(t.0, 2..=7 | 14..=19)).map(|t| (t.0, t.1.as_str(), &layout[t.0]))
        // A stick on a stick is as it should be.
        .filter(|t| t.0 < 16 || t.2.iter().all(|s| matches!(s, Source::Button(_)))).map(|t| (t.1, t.2)).collect();
    for (i, (name, sources)) in play.iter().enumerate() {
        if let Some((other, _)) = play[..i].iter().find(|p| p.1.iter().any(|s| sources.contains(s))) {
            out.push(format!("{other} = {name}"));
        }
    }
    out
}

/// Every gamepad's mappings for every system, as they are now, in the format of the file
pub fn everything() -> String {
    let book = book();
    let mut pads = Map::new();
    for kind in Kind::ALL.into_iter().filter(|k| k.is_mapped()) {
        let model: Model = kind.into();
        let labels = |list: &[Source]| -> Vec<&str> { list.iter().map(|s| s.label(model)).collect() };
        let mut systems = Map::new();
        for entry in gamechecker::systems::SYSTEMS.iter().map(|s| s.id.as_str()).chain(["megadrive3"]) {
            let (system, pads) = if entry == "megadrive3" { ("megadrive", vec![vec![(257, "MD Joypad 3 Button".to_string())]]) } else { (entry, Vec::new()) };
            let pad = Setup::new(system, "", &[], &pads).ports[0][0].clone();
            let list: Vec<Value> = mappings(system, model, &pad, None).0.into_iter().map(|m| {
                let mut buttons = Map::new();
                for four in CROSSES.iter().filter(|c| !m.layout[c[0]].is_empty()) {
                    let names: Vec<&str> = labels(&four.iter().filter_map(|t| m.layout[*t].first().copied()).collect::<Vec<_>>());
                    let first = whole(names[0]);
                    if names.len() == 4 && names.iter().zip(WAYS).all(|(n, way)| *n == format!("{first} {way}")) {
                        let name = pad.targets.iter().find(|t| t.0 == four[0]).map_or("", |t| whole(&t.1));
                        buttons.insert(name.into(), first.into());
                    }
                }
                for (target, name) in &pad.targets {
                    if !buttons.contains_key(whole(name)) || *target < 16 && !(4..8).contains(target) {
                        buttons.insert(name.clone(), m.layout[*target].first().map_or(Value::Null, |s| s.label(model).into()));
                    }
                }
                let mut one = json!({ "name": m.name, "buttons": buttons });
                let also: Map<String, Value> = pad.targets.iter().filter(|t| m.layout[t.0].len() > 1).map(|(t, name)| (name.clone(), labels(&m.layout[*t][1..]).into())).collect();
                if !also.is_empty() {
                    one["also"] = also.into();
                }
                if !m.warnings.is_empty() {
                    one["warning"] = m.warnings.join(" · ").into();
                }
                one
            }).collect();
            systems.insert(entry.into(), list.into());
        }
        let ui = book.ui(model, on_circle(model));
        pads.insert(kind.id().into(), json!({
            "ui": { "confirm": labels(&ui.confirm), "finish": labels(&ui.finish), "cancel": labels(&ui.cancel), "alt": labels(&ui.alt), "delete": labels(&ui.delete) },
            "mappings": systems,
        }));
    }
    serde_json::to_string_pretty(&json!({ "gamepads": pads })).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(system: &str) -> PadType {
        Setup::new(system, "", &[], &[]).ports[0][0].clone()
    }

    fn all(system: &str, model: impl Into<Model>) -> Vec<Mapping> {
        mappings(system, model.into(), &pad(system), None).0
    }

    /// What some of the pad's buttons are pressed with
    fn on(system: &str, kind: Kind, mapping: &Mapping, buttons: &[&str]) -> Vec<&'static str> {
        let pad = pad(system);
        let target = |name: &&str| pad.targets.iter().find(|t| t.1 == **name).unwrap().0;
        buttons.iter().map(|n| mapping.layout[target(n)].first().map_or("-", |s| s.label(kind.into()))).collect()
    }

    fn names(all: &[Mapping]) -> Vec<&str> {
        all.iter().map(|m| m.name.as_str()).collect()
    }

    /// With this as the player's file
    fn with(own: &str, model: Model, system: &str) -> (Book, Vec<Value>) {
        let book = Book::new(gamepads(own).unwrap(), Vec::new());
        let list = book.list(model, &[system]).0;
        (book, list)
    }

    /// The examples that the rules were given with
    #[test]
    fn default_mappings() {
        use Kind::*;
        let m = all("snes", Xbox360);
        assert_eq!(names(&m), ["nominal", "positional"]);
        assert_eq!(on("snes", Xbox360, &m[0], &["A", "B", "X", "Y"]), ["A", "B", "X", "Y"]);
        let m = all("megadrive", SwitchPro);
        assert_eq!(on("megadrive", SwitchPro, &m[0], &["A", "B", "X", "Y", "C", "Z"]), ["A", "B", "X", "Y", "L", "R"]);
        for kind in [Standard, Xbox, Xbox360, XboxOne, Steam2, Dreamcast] {
            let m = all("megadrive", kind);
            assert_eq!(names(&m), ["nominal", "nominal (alt)", "positional"], "{kind:?}");
            let shoulders = if kind == Dreamcast { ["L", "R"] } else { [Button::LeftShoulder, Button::RightShoulder].map(|b| Source::Button(b).label(kind.into())) };
            assert_eq!(on("megadrive", kind, &m[0], &["A", "B", "C", "X", "Y", "Z"]), ["A", "B", "Y", "X", shoulders[0], shoulders[1]], "{kind:?}");
            let m = all("saturn", kind);
            assert_eq!(on("saturn", kind, &m[0], &["A", "B", "C", "X", "Y", "Z"]), ["A", "B", "Y", "X", shoulders[0], shoulders[1]], "{kind:?}");
            assert_eq!(names(&m), ["nominal", "nominal (alt)"], "{kind:?}");
        }
        // Nintendo's: also as on an Xbox gamepad
        for kind in [SwitchPro, WiiUPro, Snes, JoyConPair] {
            assert_eq!(names(&all("megadrive", kind)), ["nominal", "positional", "transposed"], "{kind:?}");
        }
        assert_eq!(on("megadrive", SwitchPro, &all("megadrive", SwitchPro)[2], &["A", "B", "X", "Y", "C", "Z"]), ["B", "A", "L", "X", "Y", "R"]);
        assert_eq!(names(&all("saturn", SwitchPro)), ["nominal", "positional"]);
        // PlayStation's: as on an Xbox gamepad
        for system in ["megadrive", "saturn"] {
            let (m, first) = mappings(system, Ps5.into(), &pad(system), None);
            assert_eq!((names(&m), first), (vec!["standard (Asia)", "standard (International)", "positional", "transposed"], 1));
            assert_eq!(on(system, Ps5, &m[first], &["A", "B", "C", "X", "Y", "Z"]), ["Cross", "Circle", "Triangle", "Square", "L1", "R1"]);
        }
        // PlayStation on either side: by place
        let m = all("snes", Ps5);
        assert_eq!((names(&m), on("snes", Ps5, &m[0], &["B"])), (vec!["standard", "transposed"], vec!["Cross"]));
        assert_eq!(on("psx", XboxOne, &all("psx", XboxOne)[0], &["Cross"]), ["A"]);
        assert_eq!(names(&all("snes", SwitchPro)), ["nominal"], "the same either way");
        assert_eq!(on("gc", XboxOne, &all("gc", XboxOne)[1], &["B"]), ["X"]);
    }

    /// As on the console: A, B and C from the left to the right, and above them X, Y and Z
    #[test]
    fn genesis_by_place() {
        use Kind::*;
        let button = |b: Button| Source::Button(b);
        let places = [("A", Button::West), ("B", Button::South), ("C", Button::East), ("X", Button::LeftShoulder), ("Y", Button::North), ("Z", Button::RightShoulder)];
        for kind in [Standard, Xbox360, XboxOne, Steam, Steam2, SteamDeck, SwitchPro, WiiUPro, Snes, JoyConPair, Ps3, Ps4, Ps5] {
            // Those of three buttons have a list of their own.
            let three = Setup::new("megadrive", "", &[], &[vec![(257, "MD Joypad 3 Button".to_string())]]).ports[0].iter().find(|p| !p.targets.iter().any(|t| t.1 == "Y")).unwrap().clone();
            for (system, pad) in [("megadrive", pad("megadrive")), ("segacd", pad("segacd")), ("32x", pad("32x")), ("megadrive", three)] {
                let all = mappings(system, kind.into(), &pad, None).0;
                let by_place: Vec<_> = all.iter().filter(|m| m.name == "positional").collect();
                assert_eq!(by_place.len(), 1, "{system} {kind:?}");
                for (name, place) in places {
                    let Some(target) = pad.targets.iter().find(|t| t.1 == name).map(|t| t.0) else { continue };
                    assert_eq!(by_place[0].layout[target].first(), Some(&button(place)), "{system} {kind:?} {name}");
                }
                assert_eq!(by_place[0].warnings, Vec::<String>::new());
            }
        }
    }

    #[test]
    fn triggers_like_shoulders() {
        use Kind::*;
        let of = |system: &str, kind: Kind, name: &str| {
            let target = pad(system).targets.iter().find(|t| t.1 == name).unwrap().0;
            all(system, kind)[0].layout[target].clone()
        };
        let left = vec![Source::Button(Button::LeftShoulder), Source::Axis(Axis::TriggerLeft, false)];
        for (system, name) in [("snes", "L"), ("gba", "L"), ("nds", "L"), ("megadrive", "Y")] {
            assert_eq!(of(system, Xbox360, name), left, "{system}");
        }
        assert_eq!(of("snes", SwitchPro, "R").len(), 2);
        // Where the triggers have something else to do, or there are none
        assert_eq!((of("psx", Xbox360, "L1").len(), of("psx", Xbox360, "L2").len(), of("n64", N64, "L").len(), of("nes", Xbox360, "A").len()), (1, 1, 1, 1));
    }

    /// Some of the C buttons are on buttons too, wherever there are enough of them.
    #[test]
    fn c_buttons_twice() {
        use Kind::*;
        let of = |model: Model, m: &Mapping, name: &str| -> Vec<&str> { m.layout[pad("n64").targets.iter().find(|t| t.1 == name).unwrap().0].iter().map(|s| s.label(model)).collect() };
        let last = |kind: Model, m: &Mapping| ["A", "B", "Z", "R", "L", "C left", "C down", "C up", "C right"].map(|n| *of(kind, m, n).last().unwrap());
        for (kind, first, second) in [
            (Xbox360, ("nominal", ["A", "B", "LB", "RB", "Back", "Y", "X", "LT", "RT"]), ["A", "X", "LB", "RB", "Back", "Y", "B", "LT", "RT"]),
            (SwitchPro, ("nominal", ["A", "B", "L", "R", "-", "X", "Y", "ZL", "ZR"]), ["B", "Y", "L", "R", "-", "X", "A", "ZL", "ZR"]),
            (Ps3, ("standard", ["Cross", "Circle", "L1", "R1", "Select", "Triangle", "Square", "L2", "R2"]), ["Cross", "Square", "L1", "R1", "Select", "Triangle", "Circle", "L2", "R2"]),
        ] {
            let m = all("n64", kind);
            assert_eq!(names(&m), [first.0, "positional"], "{kind:?}");
            assert_eq!([&m[0], &m[1]].map(|m| last(kind.into(), m)), [first.1, second], "{kind:?}");
            // The stick stays, and only does that.
            assert!(m.iter().all(|m| (20..24).all(|t| m.layout[t].len() == 2 && matches!(m.layout[t][0], Source::Axis(Axis::RightX | Axis::RightY, _))) && m.warnings.is_empty()), "{m:?}");
        }
        // Nintendo's letters on another's pad
        let mut other = Model::from(Standard);
        other.faces = Faces::Bayx;
        assert_eq!(all("n64", other)[0].layout[..2], all("n64", SwitchPro)[0].layout[..2]);
        // Without a right stick, and without the buttons for it
        assert_eq!(all("n64", Ps1)[0].layout[20], [Source::Button(Button::North)]);
        assert_eq!(names(&all("n64", Snes)), ["standard", "nominal"]);
        assert_eq!(names(&all("n64", crate::input::tests::model_with(Standard, "a b x y back start leftshoulder rightshoulder dpup dpdown dpleft dpright leftx lefty"))).len(), 2);
        // As Mupen64Plus names everything
        let mut core = pad("n64");
        core.targets.push((13, "C Buttons Mode".into()));
        let m = &mappings("n64", Xbox360.into(), &core, None).0[0];
        assert!(m.layout[13].is_empty() && m.warnings.is_empty() && m.layout[..13] == all("n64", Xbox360)[0].layout[..13], "{m:?}");
    }

    #[test]
    fn four_shoulders_on_a_ds() {
        let mut pad = pad("nds");
        pad.targets.extend([(12, "Microphone".into()), (13, "Next Layout".into()), (14, "Close Lid".into()), (15, "Something".into())]);
        let [l1, r1] = [Button::LeftShoulder, Button::RightShoulder].map(Source::Button);
        let [l2, r2] = [Axis::TriggerLeft, Axis::TriggerRight].map(|a| Source::Axis(a, false));
        for kind in [Kind::Standard, Kind::Xbox360, Kind::Ps5, Kind::SwitchPro, Kind::Steam2] {
            pad.of_melonds = false;
            let usual = mappings("nds", kind.into(), &pad, None).0;
            pad.of_melonds = true;
            let all = mappings("nds", kind.into(), &pad, None).0;
            let last = all.last().unwrap();
            assert!(all[..all.len() - 1] == usual && last.name == MELONDS, "{kind:?} {:?}", names(&all));
            for m in &usual {
                assert!(m.layout[10] == [l1, l2] && m.layout[11] == [r1, r2] && m.layout[12].is_empty() && m.layout[13].is_empty() && m.warnings.is_empty(), "{kind:?} {m:?}");
            }
            assert_eq!([10, 11, 12, 13].map(|t| last.layout[t].clone()), [l1, r1, l2, r2].map(|s| vec![s]), "{kind:?}");
            // A is on the right.
            assert_eq!([8, 0].map(|t| last.layout[t].clone()), [Button::East, Button::South].map(|b| vec![Source::Button(b)]), "{kind:?}");
        }
    }

    #[test]
    fn made_for_the_stylus() {
        let [l1, r1, r3] = [Button::LeftShoulder, Button::RightShoulder, Button::RightStick].map(Source::Button);
        let [l2, r2] = [Axis::TriggerLeft, Axis::TriggerRight].map(|a| Source::Axis(a, false));
        let mut ds = pad("nds");
        // As melonDS DS has them
        ds.targets.extend([(12, "Alt Input".into()), (13, "Touch".into()), (14, "Microphone".into())]);
        ds.targets.extend(crate::setup::WAYS.iter().enumerate().map(|(i, w)| (20 + i, format!("Stylus {w}"))));
        ds.of_melonds = true;
        let mut other = pad("3ds");
        other.targets.extend([(14, "Home".into()), (15, "Touch".into())]);
        other.targets.extend(crate::setup::WAYS.iter().enumerate().map(|(i, w)| (20 + i, format!("C-Stick / Pointer {w}"))));
        for (system, pad, touch) in [("nds", &ds, 13), ("3ds", &other, 15)] {
            for kind in [Kind::Standard, Kind::Xbox360, Kind::Ps5, Kind::SwitchPro, Kind::Steam2] {
                let list = |first| mappings_on(first, false, system, kind.into(), pad, None).0;
                let (usual, android) = (list(false), list(true));
                let is_touch = |m: &Mapping| m.name.ends_with(" (touch)");
                // The same ones, in another order
                assert!(!is_touch(&usual[0]) && is_touch(&android[0]) && usual.len() == android.len() && android.iter().all(|m| usual.contains(m)), "{system} {kind:?} {:?} {:?}", names(&usual), names(&android));
                assert_eq!(android[0].name, format!("{} (touch)", usual[0].name));
                for m in android.iter().filter(|m| is_touch(m)) {
                    assert!(TOUCH_NAMES.contains(&m.name.as_str()), "{}", m.name);
                    assert_eq!((&m.layout[10], &m.layout[11], &m.layout[touch]), (&vec![l1, l2], &vec![r1, r2], &vec![r3]), "{system} {kind:?}");
                    assert_eq!(m.layout[21], [Source::Axis(Axis::RightX, false)]);
                    assert_eq!(m.layout.iter().flatten().filter(|s| [l2, r2, r3].contains(s)).count(), 3);
                    assert_eq!(m.warnings, if system == "3ds" { vec!["No ZL, ZR"] } else { vec![] });
                }
            }
            // A keyboard and the buttons on a touch screen are as they were, and so are gamepads without a second stick.
            for kind in [Kind::Keyboard, Kind::Touch, Kind::Snes] {
                assert!(mappings_on(true, false, system, kind.into(), pad, None) == mappings_on(false, false, system, kind.into(), pad, None), "{system} {kind:?}");
            }
        }
        assert!(mappings_on(true, false, "psx", Kind::Xbox360.into(), &pad("psx"), None).0.iter().all(|m| !m.name.contains("touch")));
    }

    /// Circle confirms in East Asia, but not on a PlayStation 5's gamepad.
    #[test]
    fn what_confirms_on_a_playstation_gamepad() {
        use Confirm::*;
        let (ps4, ps5) = (Model::from(Kind::Ps4), Model::from(Kind::Ps5));
        for (locale, circle) in [("ja_JP.UTF-8", true), ("ko_KR", true), ("zh_HK.UTF-8", true), ("en_MO", true), ("ja", true), ("en_US.UTF-8", false), ("zh_SG", false), ("th_TH", false), ("C", false), ("", false)] {
            assert_eq!([Auto.is_circle(ps4, locale), Auto.is_circle(Kind::Ps1.into(), locale), Auto.is_circle(ps5, locale)], [circle, circle, false], "{locale}");
            assert!([ps4, ps5].iter().all(|m| Circle.is_circle(*m, locale) && !Cross.is_circle(*m, locale)) && !Circle.is_circle(Kind::Xbox360.into(), locale));
        }
        assert_eq!(Confirm::ALL.map(|c| (Confirm::from_id(c.1), c.0.next(true), c.0.next(false))), [(Auto, Circle, Cross), (Circle, Cross, Auto), (Cross, Auto, Circle)]);
        let (bottom, right) = (vec![Source::Button(Button::South)], vec![Source::Button(Button::East)]);
        let shipped = Book::new(Map::new(), Vec::new());
        for (circle, yes, no) in [(false, &bottom, &right), (true, &right, &bottom)] {
            let ui = shipped.ui(ps4, circle);
            assert_eq!((&ui.confirm, &ui.cancel), (yes, no));
            // A is where that is. The list is the same.
            for system in ["megadrive", "segacd", "32x", "saturn"] {
                let (all, first) = mappings_on(false, circle, system, ps4, &pad(system), None);
                assert_eq!((names(&all), first), (vec!["standard (Asia)", "standard (International)", "positional", "transposed"], !circle as usize));
                let on = |buttons: &[&str]| on(system, Kind::Ps4, &all[first], buttons);
                assert_eq!(on(&["A", "B"]), if circle { ["Circle", "Cross"] } else { ["Cross", "Circle"] });
                assert_eq!(on(&["C", "X", "Y", "Z"]), ["Triangle", "Square", "L1", "R1"]);
            }
        }
        // What the player's file says is not changed.
        let own = Book::new(gamepads(r#"{"gamepads": {"ps4": {"ui": {"confirm": ["Cross"], "cancel": ["Circle"]}}}}"#).unwrap(), Vec::new());
        assert_eq!((own.ui(ps4, true).confirm, own.ui(ps5, true).confirm), (bottom, right));
    }

    #[test]
    fn retro_gamepads() {
        use Kind::*;
        let six = ["A", "B", "C", "X", "Y", "Z"];
        let grid = ["A", "C down", "C right", "B", "C left", "C up"];
        for system in ["megadrive", "saturn"] {
            let m = &all(system, N64)[0];
            assert_eq!((on(system, N64, m, &six), &m.warnings), (grid.to_vec(), &vec![]));
            let m = &all(system, Saturn)[0];
            assert_eq!((on(system, Saturn, m, &six), &m.warnings), (six.to_vec(), &vec![]));
        }
        // By name, only B and what is in its place change places. The same the other way round
        let n64 = ["A", "B", "C down", "C right", "C left", "C up"];
        let by_place = ["A", "X", "B", "C", "Y", "Z"];
        for system in ["megadrive", "segacd", "32x", "saturn"] {
            let m = all(system, N64);
            assert_eq!((names(&m), on(system, N64, &m[1], &six)), (vec!["positional", "nominal"], vec!["A", "B", "C right", "C down", "C left", "C up"]), "{system}");
        }
        for kind in [Genesis, Saturn] {
            let m = all("n64", kind);
            assert_eq!((names(&m), on("n64", kind, &m[0], &n64)), (vec!["positional", "nominal"], by_place.to_vec()), "{kind:?}");
            assert_eq!(on("n64", kind, &m[1], &n64), ["A", "B", "X", "C", "Y", "Z"], "{kind:?}");
        }
        let m = all("megadrive", GameCube);
        let seven = ["A", "B", "C", "X", "Y", "Z", "Mode"];
        assert_eq!((names(&m), on("megadrive", GameCube, &m[0], &seven)), (vec!["standard", "positional"], vec!["A", "B", "Y", "X", "L", "R", "Z"]));
        assert_eq!(on("megadrive", GameCube, &m[1], &seven), ["B", "A", "X", "L", "Y", "R", "Z"]);
        assert_eq!(on("snes", N64, &all("snes", N64)[0], &["Y", "B", "X", "A"]), ["B", "A", "C left", "C down"]);
        assert_eq!(on("nes", Genesis3, &all("nes", Genesis3)[0], &["B", "A", "Select"]), ["B", "C", "A"]);
        assert_eq!(on("nes", Wii, &all("nes", Wii)[0], &["B", "A", "D-pad up"]), ["1", "2", "D-pad right"]);
        assert_eq!(on("n64", WiiNunchuk, &all("n64", WiiNunchuk)[0], &["A", "Z", "C left", "Stick up"]), ["A", "Z", "D-pad left", "Stick up"]);
        // To each its own
        for (system, kind) in [("n64", N64), ("gc", GameCube), ("dreamcast", Dreamcast), ("psx", Ps3), ("saturn", Saturn), ("snes", Snes), ("nes", Nes), ("xbox", Xbox), ("wii", Wii)] {
            let m = &all(system, kind)[0];
            assert_eq!(m.warnings, Vec::<String>::new(), "{system}");
            for (target, name) in pad(system).targets.iter().filter(|t| !matches!(t.0, 14 | 15)) {
                let label = m.layout[*target][0].label(kind.into());
                assert!(label.eq_ignore_ascii_case(name), "{system}: {name} is {label}");
            }
        }
    }

    /// Nintendo's N64 pad through Linux's driver, and one whose adapter makes a stick of the C buttons
    #[test]
    fn other_drivers() {
        use crate::input::tests::model_with;
        let linux = "a b x y back start leftshoulder rightshoulder leftstick dpup dpdown dpleft dpright misc1 leftx lefty lefttrigger righttrigger";
        let stick = "a b start leftshoulder rightshoulder dpup dpdown dpleft dpright leftx lefty rightx righty righttrigger";
        for has in [linux, stick] {
            let model = model_with(Kind::N64, has);
            let m = &mappings("megadrive", model, &pad("megadrive"), None).0[0];
            let label = |t: usize| m.layout[t][0].label(model);
            assert_eq!([1, 0, 8, 10, 9, 11].map(label), ["A", "C down", "C right", "B", "C left", "C up"]);
            assert_eq!(m.warnings, Vec::<String>::new());
        }
        // A cross that arrives as a stick
        let m30 = model_with(Kind::Genesis, "a b x y back start leftshoulder rightshoulder leftx lefty lefttrigger righttrigger");
        let m = &mappings("snes", m30, &pad("snes"), None).0[0];
        assert_eq!((&m.layout[4], &m.warnings), (&vec![Source::Axis(Axis::LeftY, true)], &vec![]));
    }

    #[test]
    fn warnings() {
        use Kind::*;
        let first = |system, kind: Kind| all(system, kind)[0].warnings.join(" ");
        assert_eq!(first("snes", Nes), "No A, X, L, R");
        assert_eq!(first("nes", Snes), "");
        assert!(first("n64", Snes).contains("Stick = D-pad"), "{}", first("n64", Snes));
        assert!(first("gc", N64).contains("No C stick"), "{}", first("gc", N64));
        assert!(first("gc", SwitchPro).contains("L, R not analog"));
        for kind in [Xbox, Xbox360, XboxOne, Ps3, Ps4, Ps5, Steam, Steam2, SteamDeck, Standard] {
            for system in ["nes", "snes", "n64", "gc", "megadrive", "saturn", "dreamcast", "psx", "ps2", "psp", "gba", "xbox", "pce"] {
                assert_eq!(first(system, kind), "", "{system} {kind:?}");
            }
        }
        // One of the player's own
        let own = shortcomings("snes", Snes.into(), &pad("snes"), &Layout::default());
        assert_eq!(own, ["No A, B, X, Y, L, R, Select, Start, D-pad"]);
    }

    /// Everything the shipped file says has to exist, and nothing is given out twice or kept quiet.
    #[test]
    fn every_pair() {
        assert_eq!(mistakes(&book().files[1]), Vec::<String>::new());
        for (key, pad) in &book().files[1] {
            let mut seen: Vec<&str> = pad.get("mappings").and_then(Value::as_object).into_iter().flatten().flat_map(|m| names_in(m.0)).collect();
            let count = seen.len();
            seen.sort();
            seen.dedup();
            assert_eq!(seen.len(), count, "{key} has a system twice");
        }
        for system in gamechecker::systems::SYSTEMS.iter().map(|s| s.id.as_str()) {
            for kind in Kind::ALL {
                let pad = pad(system);
                for m in all(system, kind) {
                    let what = format!("{system} {kind:?} {}: {m:?}", m.name);
                    assert!(!m.warnings.iter().any(|w| w.contains("mappings.json")), "{what}");
                    let used: Vec<_> = pad.targets.iter().filter(|t| t.0 < 16).flat_map(|t| m.layout[t.0].clone()).collect();
                    assert!((1..used.len()).all(|i| !used[..i].contains(&used[i])), "{what}");
                    assert!(m.layout.iter().flatten().all(|s| kind == Kind::Keyboard || Model::from(kind).has(*s)), "{what}");
                    let missing = pad.targets.iter().any(|t| m.layout[t.0].is_empty() && matters(system, &pad, t.0, &t.1));
                    assert_eq!(missing, m.warnings.iter().any(|w| w.starts_with("No ")), "{what}");
                }
            }
        }
    }

    fn names_in(list: &str) -> Vec<&str> {
        names_of(list).collect()
    }

    fn names_of(list: &str) -> impl Iterator<Item = &str> {
        super::names(list)
    }

    #[test]
    fn base_is_by_place() {
        // Said of one with Microsoft's letters, and copied by one with shapes and one with Nintendo's
        let own = r#"{"gamepads": {
            "xbox360": {"ui": {"alt": ["X"]}, "mappings": {"snes, gb": [{"name": "one", "buttons": {"A": "A", "B": "LB"}}, "transposed"]}},
            "ps5": {"base": "xbox360"}, "switchpro": {"base": "xbox360"}
        }}"#;
        let (book, list) = with(own, Kind::Ps5.into(), "gb");
        assert_eq!(list.len(), 2);
        let build = |kind: Kind| {
            let pad = pad("gb");
            let mut b = Builder { book: &book, system: "gb", model: kind.into(), pad: &pad, layout: [None; TARGETS], shared: None, also: Vec::new() };
            let problems = b.follow(list[0]["buttons"].as_object().unwrap(), Kind::Xbox360);
            assert_eq!(problems, Vec::<String>::new());
            [8, 0].map(|t| b.layout[t].unwrap().label(kind.into()))
        };
        assert_eq!((build(Kind::Xbox360), build(Kind::Ps5), build(Kind::SwitchPro)), (["A", "LB"], ["Cross", "L1"], ["B", "L"]));
        assert_eq!(book.ui(Kind::Ps5.into(), false).alt, [Source::Button(Button::West)]);
        // The rest of ui is still ours.
        assert_eq!(book.ui(Kind::Ps5.into(), false).confirm, [Source::Button(Button::South)]);
        assert_eq!(book.ui(Kind::Ps5.into(), false).finish, [Source::Button(Button::Start)]);
    }

    /// Where the buttons of a Wii Remote held sideways are, on other gamepads
    #[test]
    fn sideways_remotes() {
        let types = [(1, "WiiMote (upright)"), (513, "WiiMote (sideways)"), (769, "WiiMote + Nunchuk"), (1025, "WiiMote + Classic Controller"), (1281, "WiiMote + Classic Controller Pro"), (1537, "GameCube Controller"), (2049, "WiiMote + MotionPlus (sideways)")];
        let types: Vec<_> = types.iter().map(|t| (t.0, t.1.to_string())).collect();
        let setup = Setup::new("wii", "", &[], &[types]);
        let on = |kind: Kind, at: usize, names: &[&str]| -> Vec<&'static str> {
            let pad = &setup.ports[0][at];
            let all = mappings("wii", kind.into(), pad, None).0;
            assert!(all.iter().all(|m| !m.warnings.iter().any(|w| w.contains("mappings.json"))), "{kind:?} {at} {:?}", all[0].warnings);
            names.iter().map(|n| all[0].layout[pad.targets.iter().find(|t| t.1 == *n).unwrap().0].first().map_or("-", |s| s.label(kind.into()))).collect()
        };
        for at in [1, 6] {
            assert_eq!(on(Kind::Xbox360, at, &["1", "2", "A", "B"]), ["B", "A", "X", "Y"]);
            for kind in [Kind::SwitchPro, Kind::Snes] {
                assert_eq!(on(kind, at, &["1", "2", "A", "B"]), ["A", "B", "Y", "X"], "{kind:?}");
            }
            assert_eq!(on(Kind::Wii, at, &["1", "2", "A", "B", "D-pad up"]), ["1", "2", "A", "B", "D-pad right"]);
        }
        assert_eq!(on(Kind::Wii, 0, &["1", "2", "A", "B", "D-pad up"]), ["1", "2", "A", "B", "D-pad up"]);
        assert_eq!(on(Kind::WiiNunchuk, 2, &["A", "B", "C", "Z", "1", "-", "Stick up"]), ["A", "B", "C", "Z", "1", "-", "Stick up"]);
        assert_eq!(on(Kind::Xbox360, 3, &["A", "B", "ZL", "L"]), ["A", "B", "LB", "LT"]);
        assert_eq!(on(Kind::GameCube, 5, &["A", "B", "X", "Y"]), ["A", "B", "X", "Y"]);
    }

    #[test]
    fn menus() {
        let ui = |kind: Kind| book().ui(kind.into(), false);
        assert_eq!(ui(Kind::SwitchPro).confirm[0], Source::Button(Button::East));
        assert_eq!((ui(Kind::GameCube).cancel[0], ui(Kind::GameCube).alt[0]), (Source::Button(Button::West), Source::Button(Button::North)));
        assert_eq!(ui(Kind::Wii).ways[0], [Source::Button(Button::DPadRight)]);
        for kind in Kind::ALL.into_iter().filter(|k| k.is_mapped()) {
            let ui = ui(kind);
            assert!(!ui.confirm.is_empty() && ui.finish == [Source::Button(Button::Start)] && !ui.cancel.is_empty() && !ui.alt.is_empty(), "{kind:?}");
            assert!(!ui.confirm.iter().any(|s| ui.cancel.contains(s) || ui.alt.contains(s)) && !ui.cancel.iter().any(|s| ui.alt.contains(s)), "{kind:?}");
        }
        for kind in Kind::ALL.into_iter().filter(|k| k.is_mapped()) {
            let ui = ui(kind);
            let others = [&ui.confirm, &ui.finish, &ui.cancel, &ui.alt].into_iter().chain(&ui.ways);
            assert!(!others.flatten().any(|s| ui.delete.contains(s)), "{kind:?}");
        }
        assert_eq!([Kind::Xbox360, Kind::Ps5, Kind::SwitchPro, Kind::Snes].map(|k| ui(k).delete), [(); 4].map(|_| vec![Source::Button(Button::West)]));
        assert!(ui(Kind::Nes).delete.is_empty() && !ui(Kind::GameCube).delete.is_empty() && !ui(Kind::N64).delete.is_empty() && !ui(Kind::WiiNunchuk).delete.is_empty());
        // Also where the top button is not Y
        let mut nintendo = Model::from(Kind::Standard);
        nintendo.faces = Faces::Bayx;
        for model in [Kind::Standard.into(), nintendo, Kind::SwitchPro.into(), Kind::Snes.into()] {
            let ui = book().ui(model, false);
            assert_eq!((ui.alt[0], ui.delete[0]), (Source::Button(Button::North), Source::Button(Button::West)), "{model:?}");
        }
        assert_eq!(ui(Kind::Ps5).scroll, [true, false].map(|up| vec![Source::Axis(Axis::RightY, up)]));
        assert!([Kind::Nes, Kind::Snes].iter().all(|k| ui(*k).scroll.iter().all(Vec::is_empty)));
        // By number, as SDL counts
        let (book, _) = with(r#"{"gamepads": {"ps4": {"ui": {"confirm": [1, "Options"], "cancel": 0}}}}"#, Kind::Ps4.into(), "nes");
        let ui = book.ui(Kind::Ps4.into(), false);
        assert_eq!((ui.confirm, ui.cancel), (vec![Source::Button(Button::East), Source::Button(Button::Start)], vec![Source::Button(Button::South)]));
    }

    #[test]
    fn finds_mistakes() {
        let own = gamepads(r#"{"gamepads": {"ps9": {}, "1234:abcd": {}, "ps4": {"base": "ps9", "mapings": {}, "mappings": {"snse": ["nominal"], "nes": ["upside down"]}}}}"#).unwrap();
        assert_eq!(mistakes(&own).len(), 6, "{:?}", mistakes(&own));
        assert!(gamepads("{").is_err() && gamepads("[]").is_err());
        // By a device's numbers
        let own = r#"{"gamepads": {"1234:ABCD": {"base": "saturn", "mappings": {"nes": ["nominal"]}}}}"#;
        assert_eq!(mistakes(&gamepads(own).unwrap()), Vec::<String>::new());
        let mut model: Model = Kind::Saturn.into();
        model.ids = (0x1234, 0xabcd);
        assert_eq!(with(own, model, "nes").1, [Value::from("nominal")]);
        let mut b = Builder { book: &book(), system: "nes", model: Kind::Snes.into(), pad: &pad("nes"), layout: [None; TARGETS], shared: None, also: Vec::new() };
        let buttons = json!({"A": "Q", "J": "A", "B": "B"});
        assert_eq!(b.follow(buttons.as_object().unwrap(), Kind::Snes).len(), 2);
    }

    /// What is printed can be put into the file.
    #[test]
    fn printed() {
        let all = gamepads(&everything()).unwrap();
        assert_eq!((mistakes(&all), all.len()), (Vec::new(), Kind::ALL.len() - 2));
        let one = &all["n64"]["mappings"]["megadrive"][0];
        assert_eq!((one["name"].as_str(), one["buttons"]["B"].as_str(), one["buttons"]["D-pad"].as_str()), (Some("positional"), Some("C down"), Some("D-pad")));
    }
}
