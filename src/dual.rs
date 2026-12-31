//! Consoles with two screens, the Nintendo DS and 3DS: rfe places the two itself. Their cores always draw one above the
//! other (assets/dual-screen.json has what that takes), and that picture is cut in two here.
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString};
use std::sync::LazyLock;

static DATA: LazyLock<(HashMap<String, Console>, HashMap<String, Rules>)> = LazyLock::new(|| {
    let all: Value = serde_json::from_str(include_str!("../assets/dual-screen.json")).expect("it is checked by a test");
    let entries = |key: &str| all[key].as_object().cloned().unwrap_or_default().into_iter();
    let size = |v: &Value| (v[0].as_f64().expect("a width") as f32, v[1].as_f64().expect("a height") as f32);
    (entries("consoles").map(|(k, v)| (k, Console { top: size(&v["top"]), bottom: size(&v["bottom"]), screens: v["screens"].as_u64().unwrap_or(2) as usize })).collect(), entries("cores").map(|(k, v)| (k, Rules::read(&v))).collect())
});

/// How large its screens are, in its own pixels
#[derive(Debug, PartialEq)]
pub struct Console {
    pub top: (f32, f32),
    pub bottom: (f32, f32),
    /// How many it has. Only two are placed.
    pub screens: usize,
}

/// What the page about its screens is called, for the user
pub fn settings_name(system: &str) -> Option<&'static str> {
    console(system).map(|c| if c.screens > 2 { t!("Multi-screen settings") } else { t!("Dual-screen settings") })
}

/// The systems with more than one, always in the same order
pub fn systems() -> Vec<&'static str> {
    let mut all: Vec<_> = DATA.0.keys().map(String::as_str).collect();
    all.sort_by(|a, b| b.cmp(a));
    all
}

/// None: it has only one screen.
pub fn console(system: &str) -> Option<&'static Console> {
    DATA.0.get(system)
}

/// What keeps a core at the one layout
#[derive(Debug)]
pub struct Rules {
    /// None: as usual
    options: BTreeMap<String, Option<String>>,
    /// A bit for each button
    pub withheld: u16,
    swaps: Option<Swaps>,
    names: BTreeMap<String, String>,
    pub cursor: Option<Cursor>,
    one_picture: BTreeMap<String, Vec<String>>,
}

#[derive(Debug)]
struct Swaps {
    button: u32,
    option: CString,
    value: CString,
    name: String,
}

/// The stylus is drawn for whoever moves it with a stick, but not for a mouse or a finger.
#[derive(Debug)]
pub struct Cursor {
    pub option: CString,
    /// Only if the user has set this
    pub value: CString,
    /// What the core is told then
    pub instead: CString,
    /// How far the stick has to go
    far: i64,
}

impl Cursor {
    pub fn is_moved(&self, (x, y): (i16, i16)) -> bool {
        (x as i64).pow(2) + (y as i64).pow(2) > self.far.pow(2)
    }
}

impl Rules {
    fn read(v: &Value) -> Rules {
        let entries = |key: &str| v[key].as_object().into_iter().flatten();
        let text = |v: &Value| v.as_str().expect("a text").to_string();
        let raw = |v: &Value| CString::new(text(v)).expect("no zeros");
        let s = &v["swaps"];
        Rules {
            options: entries("options").map(|(k, v)| (k.clone(), v.as_str().map(String::from))).collect(),
            withheld: v["withheld"].as_array().into_iter().flatten().map(|b| 1 << b.as_u64().expect("a button")).sum(),
            swaps: s.is_object().then(|| Swaps { button: s["button"].as_u64().expect("a button") as u32, option: raw(&s["option"]), value: raw(&s["value"]), name: text(&s["name"]) }),
            names: entries("names").map(|(k, v)| (k.clone(), text(v))).collect(),
            cursor: v["cursor"].is_object().then(|| { let c = &v["cursor"]; Cursor { option: raw(&c["option"]), value: raw(&c["value"]), instead: raw(&c["instead"]), far: c["percent"].as_i64().expect("a number") * 0x7fff / 100 } }),
            one_picture: entries("one picture").map(|(k, v)| (k.clone(), v.as_array().into_iter().flatten().map(text).collect())).collect(),
        }
    }

    /// Of the core in this file
    pub fn of(library: &std::path::Path) -> Option<&'static Rules> {
        let name = library.file_name()?.to_str()?;
        DATA.1.get(name.split("_libretro").next()?)
    }

    /// Some: this option is not the user's to set. The inner: what it has to be, None for what is usual
    pub fn option(&self, key: &str) -> Option<Option<&str>> {
        self.options.get(key).map(|v| v.as_deref())
    }

    /// What the core is told that an option is while such buttons are held, if that is not what it is
    pub fn while_held(&self, key: &CStr, buttons: u16) -> Option<&CStr> {
        self.swaps.as_ref().filter(|s| s.option.as_c_str() == key && buttons >> s.button & 1 != 0).map(|s| s.value.as_c_str())
    }

    /// What a button is called. None: it is not there for the user.
    pub fn button<'a>(&'a self, id: u32, name: &'a str) -> Option<&'a str> {
        match &self.swaps {
            _ if id < 16 && self.withheld >> id & 1 != 0 => None,
            Some(s) if s.button == id => Some(&s.name),
            _ => Some(self.name(name)),
        }
    }

    /// What something is called that the core calls so
    pub fn name<'a>(&'a self, name: &'a str) -> &'a str {
        self.names.get(name).map_or(name, String::as_str)
    }

    /// Is the picture the two screens now? `value`: what an option is
    pub fn is_split(&self, value: impl Fn(&str) -> String) -> bool {
        !self.one_picture.iter().any(|(k, all)| all.contains(&value(k)))
    }
}

/// How the user wants them. The upper one is named first.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Layout {
    #[default]
    Automatic,
    TopBottom,
    BottomTop,
    LeftRight,
    RightLeft,
    TopOnly,
    BottomOnly,
}

use Layout::*;

const LAYOUTS: [(Layout, &str, &str); 7] = [
    (Automatic, "automatic", mark!("Automatic")),
    (TopBottom, "top/bottom", mark!("Top/Bottom")),
    (BottomTop, "bottom/top", mark!("Bottom/Top")),
    (LeftRight, "left/right", mark!("Left/Right")),
    (RightLeft, "right/left", mark!("Right/Left")),
    (TopOnly, "top only", mark!("Top only")),
    (BottomOnly, "bottom only", mark!("Bottom only")),
];

impl Layout {
    pub fn id(self) -> &'static str {
        LAYOUTS[self as usize].1
    }

    pub fn from_id(id: &str) -> Layout {
        LAYOUTS.iter().find(|l| l.1 == id).map_or(Automatic, |l| l.0)
    }

    pub fn name(self) -> &'static str {
        crate::text::of(LAYOUTS[self as usize].2)
    }

    pub fn about(self) -> &'static str {
        match self {
            Automatic => t!("Uses a second display if there is one, or else suits the shape of the window. A screen that an HTTP gamepad shows is left out"),
            TopOnly | BottomOnly => t!("The other screen is not shown"),
            _ => t!("Both on one display. The console's upper screen is named first"),
        }
    }

    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn all() -> impl Iterator<Item = Layout> {
        LAYOUTS.iter().map(|l| l.0)
    }

    pub fn next(self, up: bool) -> Layout {
        LAYOUTS[(self as usize + if up { 1 } else { LAYOUTS.len() - 1 }) % LAYOUTS.len()].0
    }

    /// Does the ratio matter?
    pub fn has_ratio(self) -> bool {
        matches!(self, TopBottom | BottomTop | LeftRight | RightLeft)
    }
}

/// How much larger the upper screen is than the lower one, as whole numbers without a common divisor
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ratio(pub u32, pub u32);

impl Default for Ratio {
    fn default() -> Ratio {
        Ratio(1, 1)
    }
}

impl std::fmt::Display for Ratio {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}:{}", self.0, self.1)
    }
}

/// From 1:8 to 8:1. The larger one screen is, the coarser the steps: fifths up to 2, thirds up to 3.5, quarters up to 5,
/// halves up to 7, and then only whole numbers.
static RATIOS: LazyLock<Vec<Ratio>> = LazyLock::new(|| {
    fn divisor(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { divisor(b, a % b) }
    }
    let most = |d: u32| match d { 5 => 2 * d, 3 => 7 * d / 2, 4 => 5 * d, 2 => 7 * d, _ => 8 * d };
    let above = move || (1..=5).flat_map(move |d| (d..=most(d)).filter(move |n| divisor(*n, d) == 1).map(move |n| (n, d)));
    let mut all: Vec<Ratio> = above().map(|(n, d)| Ratio(n, d)).chain(above().filter(|r| r.0 != r.1).map(|(n, d)| Ratio(d, n))).collect();
    all.sort_by(|a, b| a.value().total_cmp(&b.value()));
    all
});

impl Ratio {
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn all() -> impl Iterator<Item = Ratio> {
        RATIOS.iter().copied()
    }

    fn value(self) -> f32 {
        self.0 as f32 / self.1 as f32
    }

    /// The nearest that there is, as there used to be more. What is none is taken for 1:1.
    pub fn read(text: &str) -> Ratio {
        let Some((Ok(a), Ok(b))) = text.split_once(':').map(|(a, b)| (a.parse::<u32>(), b.parse::<u32>())) else { return Ratio::default() };
        if a == 0 || b == 0 {
            return Ratio::default();
        }
        let far = |r: &&Ratio| (r.value() / Ratio(a, b).value()).ln().abs();
        RATIOS.iter().min_by(|x, y| far(x).total_cmp(&far(y))).copied().unwrap_or_default()
    }

    /// The next one, up to the ends. None: back to 1:1
    pub fn turned(self, up: Option<bool>) -> Ratio {
        let at = RATIOS.iter().position(|r| *r == self).unwrap_or(0);
        match up {
            None => Ratio::default(),
            Some(true) => RATIOS[(at + 1).min(RATIOS.len() - 1)],
            Some(false) => RATIOS[at.saturating_sub(1)],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Arrangement {
    pub layout: Layout,
    pub ratio: Ratio,
}

/// A display besides the one with the window
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Second {
    /// In pixels
    pub size: (u32, u32),
    /// Than the other
    pub larger: bool,
    /// Some: only one of the two is known to feel fingers, and it is this one, or it is not.
    pub touch: Option<bool>,
}

/// Left and top edge, width and height
pub type Area = (i32, i32, i32, i32);

/// One of the console's screens
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    /// Which part of the core's picture it is, of 1: left and top edge, width and height
    pub part: [f32; 4],
    /// Where it is to be, in pixels
    pub at: Area,
}

pub const WHOLE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// From here on a window is wider than 4:3, which is not taken too exactly.
const WIDE: f32 = 4.0 / 3.0 * 1.05;

impl Console {
    /// Its part of the core's picture, which has the upper screen above the lower one
    pub fn part(&self, top: bool) -> [f32; 4] {
        let (width, height) = (self.top.0.max(self.bottom.0), self.top.1 + self.bottom.1);
        let (own, y) = if top { (self.top, 0.0) } else { (self.bottom, self.top.1) };
        [(width - own.0) / 2.0 / width, y / height, own.0 / width, own.1 / height]
    }

    /// Could a picture of this shape be both screens?
    pub fn fits(&self, width: u32, height: u32) -> bool {
        let shape = self.top.0.max(self.bottom.0) / (self.top.1 + self.bottom.1);
        height > 0 && (width as f32 / height as f32 / shape - 1.0).abs() < 0.02
    }

    fn size(&self, top: bool) -> (f32, f32) {
        if top { self.top } else { self.bottom }
    }

    /// As large as it can be there, in the middle
    fn alone(&self, top: bool, room: Area) -> Placed {
        let (w, h) = self.size(top);
        let scale = (room.2 as f32 / w).min(room.3 as f32 / h);
        self.row([(top, scale), (!top, 0.0)], false, room).swap_remove(0)
    }

    /// Next to each other or one above the other, in this order, each enlarged by so much, in the middle of the room
    fn row(&self, screens: [(bool, f32); 2], across: bool, room: Area) -> Vec<Placed> {
        let sizes = screens.map(|(top, scale)| (self.size(top).0 * scale, self.size(top).1 * scale));
        let along = |s: (f32, f32)| if across { s.0 } else { s.1 };
        let (width, height) = (room.2 as f32, room.3 as f32);
        let mut from = (if across { width } else { height } - along(sizes[0]) - along(sizes[1])) / 2.0;
        screens.iter().zip(sizes).filter(|s| s.0 .1 > 0.0).map(|((top, _), (w, h))| {
            let (x, y) = if across { (from, (height - h) / 2.0) } else { ((width - w) / 2.0, from) };
            from += along((w, h));
            // Both edges, for two to meet without a gap
            let (left, right, upper, lower) = (x.round() as i32, (x + w).round() as i32, y.round() as i32, (y + h).round() as i32);
            Placed { part: self.part(*top), at: (room.0 + left, room.1 + upper, right - left, lower - upper) }
        }).collect()
    }

    /// Both on one display, the upper one `ratio` times as large as the lower one
    fn both(&self, layout: Layout, ratio: f32, room: Area) -> Vec<Placed> {
        let across = matches!(layout, LeftRight | RightLeft);
        let (width, height) = self.extent(across, ratio);
        let scale = (room.2 as f32 / width).min(room.3 as f32 / height);
        let mut order = [(true, ratio * scale), (false, scale)];
        if matches!(layout, BottomTop | RightLeft) {
            order.reverse();
        }
        self.row(order, across, room)
    }

    /// How much room they take if the lower one is as large as in the console
    fn extent(&self, across: bool, ratio: f32) -> (f32, f32) {
        let (top, bottom) = ((self.top.0 * ratio, self.top.1 * ratio), self.bottom);
        if across { (top.0 + bottom.0, top.1.max(bottom.1)) } else { (top.0.max(bottom.0), top.1 + bottom.1) }
    }

    /// Side by side in a wide window: both as high as it is, or if that is too wide, both smaller, the lower one more so
    fn beside(&self, room: Area) -> Vec<Placed> {
        let (width, height) = (room.2 as f32, room.3 as f32);
        // Of the height of the room
        let (top, bottom) = (self.top.0 / self.top.1 * height, self.bottom.0 / self.bottom.1 * height);
        let less = ((top + bottom - width) / (top + 2.0 * bottom)).max(0.0);
        // At least half as large as the upper one
        let (a, b) = if less > 1.0 / 3.0 { (width / (top + bottom / 2.0), 0.5 * width / (top + bottom / 2.0)) } else { (1.0 - less, 1.0 - 2.0 * less) };
        self.row([(true, a * height / self.top.1), (false, b * height / self.bottom.1)], true, room)
    }

    /// Where they go: in this part of the window, and on the second display
    pub fn place(&self, how: Arrangement, room: Area, second: Option<Second>) -> (Vec<Placed>, Option<Placed>) {
        let one = match (how.layout, second) {
            (Automatic, Some(second)) => {
                // The lower screen is where a finger can be, or the upper one where it is larger.
                let top_first = second.touch.unwrap_or(!second.larger);
                return (vec![self.alone(top_first, room)], Some(self.alone(!top_first, (0, 0, second.size.0 as i32, second.size.1 as i32))));
            }
            (Automatic, None) if room.2 as f32 > room.3 as f32 * WIDE => self.beside(room),
            (Automatic, None) => self.both(TopBottom, 1.0, room),
            (TopOnly | BottomOnly, _) => vec![self.alone(how.layout == TopOnly, room)],
            (layout, _) => self.both(layout, how.ratio.value(), room),
        };
        (one, None)
    }

    /// Width by height of all of it. None: whatever the window is
    pub fn shape(&self, how: Arrangement) -> Option<f32> {
        let (w, h) = match how.layout {
            Automatic => return None,
            TopOnly | BottomOnly => self.size(how.layout == TopOnly),
            layout => self.extent(matches!(layout, LeftRight | RightLeft), how.ratio.value()),
        };
        Some(w / h)
    }
}

/// Where a point is in the core's picture, as `input::pointer` gives it, if it is on one of these
pub fn point(screens: &[Placed], x: f32, y: f32) -> Option<(i16, i16)> {
    screens.iter().find_map(|s| {
        let (left, top, width, height) = s.at;
        let within = |at: f32, start: i32, size: i32, from: f32, part: f32| {
            let f = (at - start as f32) / size.max(1) as f32;
            (0.0..=1.0).contains(&f).then_some((((from + f * part) * 2.0 - 1.0) * 32767.0) as i16)
        };
        within(x, left, width, s.part[0], s.part[2]).zip(within(y, top, height, s.part[1], s.part[3]))
    })
}

/// What is around all of them
pub fn around(screens: &[Placed]) -> Area {
    let least = |of: fn(&Area) -> i32| screens.iter().map(|s| of(&s.at)).min().unwrap_or(0);
    let most = |of: fn(&Area) -> i32| screens.iter().map(|s| of(&s.at)).max().unwrap_or(1);
    let (left, top) = (least(|a| a.0), least(|a| a.1));
    (left, top, most(|a| a.0 + a.2) - left, most(|a| a.1 + a.3) - top)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(system: &str, layout: Layout, ratio: (u32, u32), room: (i32, i32)) -> Vec<Area> {
        console(system).unwrap().place(Arrangement { layout, ratio: Ratio(ratio.0, ratio.1) }, (0, 0, room.0, room.1), None).0.iter().map(|p| p.at).collect()
    }

    #[test]
    fn the_data() {
        for (core, rules) in &DATA.1 {
            assert!(crate::cores::by_id(core).is_some(), "{core}");
            assert!(rules.swaps.iter().all(|s| rules.options.contains_key(s.option.to_str().unwrap())), "{core}");
        }
        assert!(console("nds").is_some() && console("3ds").is_some() && console("snes").is_none());
        assert_eq!(console("3ds").unwrap().part(false), [0.1, 0.5, 0.8, 0.5]);
        assert!(console("3ds").unwrap().fits(800, 960) && !console("nds").unwrap().fits(512, 192) && !console("nds").unwrap().fits(256, 474));
    }

    #[test]
    fn the_core_stays_at_one_layout() {
        let of = |name: &str| Rules::of(std::path::Path::new(name)).unwrap();
        let ds = of("/x/melondsds_libretro_android.so");
        assert_eq!((ds.option("melonds_screen_layout1"), ds.option("melonds_screen_layout2"), ds.option("melonds_render_mode")), (Some(Some("top-bottom")), Some(None), None));
        assert_eq!((ds.withheld, ds.button(15, "Next Layout"), ds.button(14, "Microphone")), (1 << 15, None, Some("Microphone")));
        assert_eq!((ds.button(12, "Speedup/Slowdown Pointer+Enable Alternate Controls"), ds.button(13, "Touch Joystick"), ds.name("Pointer X")), (Some("Alt Input"), Some("Touch"), "Stylus X"));
        assert_eq!((of("noods_libretro.so").name("Touch joystick Y"), of("noods_libretro.so").name("Touch joystick")), ("Stylus Y", "Touch"));
        let citra = of("citra_libretro.so");
        assert_eq!((citra.withheld, citra.button(14, "Home/Swap screens")), (0, Some("Home")));
        // The core takes the other one than it is told while the button is held.
        assert_eq!((citra.while_held(c"citra_swap_screen", 1 << 14), citra.while_held(c"citra_swap_screen", 1 << 13), citra.while_held(c"citra_region_value", 1 << 14)), (Some(c"Bottom"), None, None));
        assert!(of("azahar_libretro.so").is_split(|_| "off".into()) && !of("azahar_libretro.so").is_split(|_| "side-by-side".into()));
        assert!(Rules::of(std::path::Path::new("mesen_libretro.so")).is_none());
    }

    #[test]
    fn ratios() {
        let all: Vec<String> = RATIOS.iter().map(|r| r.to_string()).collect();
        assert_eq!((all[0].as_str(), all[all.len() - 1].as_str(), all.len()), ("1:8", "8:1", 61));
        let middle = all.iter().position(|r| r == "1:1").unwrap();
        assert_eq!(all[middle - 3..middle + 10].join(" "), "3:4 4:5 5:6 1:1 6:5 5:4 4:3 7:5 3:2 8:5 5:3 7:4 9:5");
        assert_eq!(all[middle..].join(" "), "1:1 6:5 5:4 4:3 7:5 3:2 8:5 5:3 7:4 9:5 2:1 9:4 7:3 5:2 8:3 11:4 3:1 13:4 10:3 7:2 15:4 4:1 17:4 9:2 19:4 5:1 11:2 6:1 13:2 7:1 8:1");
        // The same the other way round
        assert!(all.iter().zip(all.iter().rev()).all(|(a, b)| a.split_once(':').map(|(x, y)| format!("{y}:{x}")).as_ref() == Some(b)));
        assert_eq!(["17:5", "4:15", "15:2", "", "0:1", "x:2"].map(Ratio::read), [Ratio(10, 3), Ratio(4, 15), Ratio(8, 1), Ratio(1, 1), Ratio(1, 1), Ratio(1, 1)]);
        assert_eq!((Ratio::read("6:5").turned(Some(true)), Ratio::read("1:8").turned(Some(false)), Ratio::read("7:4").turned(None), Ratio::read("12:10")), (Ratio(5, 4), Ratio(1, 8), Ratio(1, 1), Ratio(6, 5)));
    }

    #[test]
    fn automatic_in_one_window() {
        // Up to about 4:3 one above the other, equally large
        assert_eq!(places("nds", Automatic, (3, 1), (1024, 768)), [(256, 0, 512, 384), (256, 384, 512, 384)]);
        assert_eq!(places("nds", Automatic, (1, 1), (512, 1000)), [(0, 116, 512, 384), (0, 500, 512, 384)]);
        assert_eq!(places("nds", Automatic, (1, 1), (1390, 1000))[0].1, 0);
        // Beside each other, as high as the window
        assert_eq!(places("nds", Automatic, (1, 1), (3000, 960)), [(220, 0, 1280, 960), (1500, 0, 1280, 960)]);
        // Not wide enough for that: the lower one gives way more.
        for system in ["nds", "3ds"] {
            for room in [(1410, 1000), (1920, 1200), (1920, 1080), (2400, 1080)] {
                let all = places(system, Automatic, (1, 1), room);
                let [a, b] = all[..] else { panic!() };
                assert!(a.0.abs() <= 1 && (b.0 + b.2 - room.0).abs() <= 1 && a.0 + a.2 == b.0, "{system} {all:?}");
                assert!(a.3 <= room.1 && a.3 > b.3 && room.1 - b.3 >= 2 * (room.1 - a.3) - 3 || 2 * b.3 >= a.3 - 2, "{system} {all:?}");
            }
        }
    }

    #[test]
    fn as_the_user_says() {
        assert_eq!(places("nds", TopBottom, (2, 1), (1000, 576)), [(244, 0, 512, 384), (372, 384, 256, 192)]);
        assert_eq!(places("nds", BottomTop, (2, 1), (1000, 576)), [(372, 0, 256, 192), (244, 192, 512, 384)]);
        assert_eq!(places("3ds", LeftRight, (1, 1), (720, 400)), [(0, 80, 400, 240), (400, 80, 320, 240)]);
        assert_eq!(places("3ds", RightLeft, (1, 2), (1040, 480)), [(0, 0, 640, 480), (640, 120, 400, 240)]);
        assert_eq!(places("nds", TopOnly, (4, 1), (1920, 1080)), [(240, 0, 1440, 1080)]);
        let how = Arrangement { layout: BottomOnly, ratio: Ratio(4, 1) };
        let second = Second { size: (1240, 1080), larger: true, touch: None };
        let (shown, there) = console("3ds").unwrap().place(how, (0, 0, 640, 480), Some(second));
        assert_eq!((shown[0].part, shown[0].at, there), ([0.1, 0.5, 0.8, 0.5], (0, 0, 640, 480), None));
    }

    #[test]
    fn two_displays() {
        let ds = console("nds").unwrap();
        let upper_is_first = |larger, touch| {
            let (one, two) = ds.place(Arrangement::default(), (0, 0, 1920, 1080), Some(Second { size: (1240, 1080), larger, touch }));
            assert_eq!(two.unwrap().at, (0, 75, 1240, 930));
            one[0].part[1] == 0.0
        };
        assert!(upper_is_first(false, None) && !upper_is_first(true, None));
        assert!(upper_is_first(true, Some(true)) && !upper_is_first(false, Some(false)));
    }

    #[test]
    fn points() {
        let ds = console("3ds").unwrap();
        let (all, _) = ds.place(Arrangement { layout: LeftRight, ..Default::default() }, (0, 0, 720, 240), None);
        // The middle of the lower screen is that of the picture's lower half.
        let (x, y) = point(&all, 560.0, 120.0).unwrap();
        assert!(x.abs() < 3 && (y - 16383).abs() < 3, "{x} {y}");
        assert!(point(&all, 400.5, 0.0).is_some_and(|p| (p.0 + 26132).abs() < 99));
        assert_eq!((point(&all, -1.0, 9.0), around(&all)), (None, (0, 0, 720, 240)));
    }
}
