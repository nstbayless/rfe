//! What can be plugged into the game's system, what is on it, and how a player changed what their
//! buttons do there. What they do otherwise is in `mappings`.
use crate::core::{Descriptor, PORTS};
use crate::cores::write_atomic_as;
use crate::glyphs::{self, Glyph};
use crate::input::{Layout, Model, Source, TARGETS};
use crate::multitap::Tap;
use crate::sdl::{Axis, Button};
use serde_json::{Map, Value};
use std::path::PathBuf;

/// Something to plug in: a pad, a light gun, a mouse.
#[derive(Clone, Debug, PartialEq)]
pub struct PadType {
    /// The core's number for it
    pub device: u32,
    pub name: String,
    pub drawing: &'static str,
    /// What can be pressed on it: the target (see `input::TARGETS`) and its name.
    pub targets: Vec<(usize, String)>,
    pub aims: bool,
    /// It has a knob, which going round with a stick turns
    pub turns: bool,
    /// As `Setup::system`
    pub system: String,
    /// The core is melonDS DS, whose own mapping can be chosen as well.
    pub of_melonds: bool,
}

/// What the gamepad setup has to know about the game's system.
#[derive(Clone, Debug)]
pub struct Setup {
    /// gamechecker's name for it
    pub system: String,
    pub title: String,
    /// For each port what fits, the usual one first. Those after `sockets` are on a multitap.
    pub ports: Vec<Vec<PadType>>,
    pub sockets: usize,
    pub taps: Vec<Tap>,
    /// Which of them to begin with
    pub tap: usize,
    /// Can its pads be pulled out? Then the core has to hear which are in. Not so for handhelds
    /// and arcade machines.
    pub plugs: bool,
    /// The game is running already.
    pub in_game: bool,
}

macro_rules! drawing {
    ($name:literal) => {
        include_str!(concat!("../assets/gamepads/emulated/", $name, ".svg"))
    };
}

/// The outline of its pad, and how many can be plugged in (0: none, it is all one piece).
fn pad(system: &str) -> (&'static str, usize) {
    match system {
        "nes" | "fds" => (drawing!("nes"), 2),
        "snes" => (drawing!("snes"), 2),
        "n64" => (drawing!("n64"), 4),
        "gc" => (drawing!("gc"), 4),
        "wii" => (drawing!("wii"), 4),
        "vb" => (drawing!("vb"), 1),
        "gb" => (drawing!("gb"), 0),
        "gba" => (drawing!("gba"), 0),
        "nds" => (drawing!("nds"), 0),
        "3ds" => (drawing!("3ds"), 0),
        "pokemini" => (drawing!("pokemini"), 0),
        "xbox" => (drawing!("xbox"), 4),
        "megadrive" | "segacd" | "32x" => (drawing!("megadrive"), 2),
        "sms" => (drawing!("sms"), 2),
        "gg" => (drawing!("gg"), 0),
        "sg1000" => (drawing!("sg1000"), 2),
        "saturn" => (drawing!("saturn"), 2),
        "dreamcast" => (drawing!("dreamcast"), 4),
        "psx" => (drawing!("psx"), 2),
        "ps2" => (drawing!("ps2"), 2),
        "psp" => (drawing!("psp"), 0),
        "pce" => (drawing!("pce"), 5),
        "ngp" => (drawing!("ngp"), 0),
        "ws" => (drawing!("ws"), 0),
        "lynx" => (drawing!("lynx"), 0),
        "a2600" => (drawing!("a2600"), 2),
        "a7800" => (drawing!("a7800"), 2),
        "jaguar" => (drawing!("jaguar"), 2),
        "3do" => (drawing!("3do"), 2),
        _ => (drawing!("arcade"), 0),
    }
}

/// For cores that do not say what the buttons are called, where they expect them.
pub fn known_buttons(system: &str) -> Vec<(usize, String)> {
    let own: &[(usize, &str)] = match system {
        "sms" | "gg" | "sg1000" => &[(0, "1"), (8, "2"), (3, "Start")],
        "a7800" => &[(0, "1"), (8, "2"), (2, "Select"), (3, "Pause")],
        "a2600" => &[(0, "Fire"), (2, "Select"), (3, "Reset")],
        "pce" => &[(8, "I"), (0, "II"), (1, "III"), (9, "IV"), (10, "V"), (11, "VI"), (2, "Select"), (3, "Run")],
        "ngp" => &[(0, "A"), (8, "B"), (3, "Option")],
        "ws" => &[(8, "A"), (0, "B"), (13, "Y cursor up"), (12, "Y cursor down"), (10, "Y cursor left"), (11, "Y cursor right"), (3, "Start")],
        "vb" => &[(8, "A"), (0, "B"), (10, "L"), (11, "R"), (2, "Select"), (3, "Start")],
        "jaguar" => &[(8, "A"), (0, "B"), (1, "C"), (3, "Option"), (2, "Pause")],
        "gb" | "nes" | "fds" | "pokemini" => &[(8, "A"), (0, "B"), (2, "Select"), (3, "Start")],
        "gba" => &[(8, "A"), (0, "B"), (10, "L"), (11, "R"), (2, "Select"), (3, "Start")],
        "nds" | "snes" => &[(8, "A"), (0, "B"), (9, "X"), (1, "Y"), (10, "L"), (11, "R"), (2, "Select"), (3, "Start")],
        "3ds" => &[(8, "A"), (0, "B"), (9, "X"), (1, "Y"), (10, "L"), (11, "R"), (12, "ZL"), (13, "ZR"), (2, "Select"), (3, "Start")],
        "n64" => &[(0, "A"), (1, "B"), (12, "Z"), (10, "L"), (11, "R"), (3, "Start")],
        "gc" => &[(8, "A"), (0, "B"), (9, "X"), (1, "Y"), (11, "Z"), (12, "L"), (13, "R"), (3, "Start")],
        "wii" => &[(8, "A"), (0, "B"), (9, "1"), (1, "2"), (2, "-"), (3, "+")],
        "dreamcast" => &[(0, "A"), (8, "B"), (1, "X"), (9, "Y"), (12, "L"), (13, "R"), (3, "Start")],
        "xbox" => &[(0, "A"), (8, "B"), (1, "X"), (9, "Y"), (12, "LT"), (13, "RT"), (10, "White"), (11, "Black"), (2, "Back"), (3, "Start"), (14, "L3"), (15, "R3")],
        "psx" | "ps2" => &[
            (0, "Cross"), (8, "Circle"), (1, "Square"), (9, "Triangle"), (10, "L1"), (11, "R1"), (12, "L2"), (13, "R2"), (2, "Select"), (3, "Start"), (14, "L3"), (15, "R3"),
        ],
        "psp" => &[(0, "Cross"), (8, "Circle"), (1, "Square"), (9, "Triangle"), (10, "L"), (11, "R"), (2, "Select"), (3, "Start")],
        "saturn" => &[(0, "A"), (8, "B"), (11, "C"), (1, "X"), (9, "Y"), (10, "Z"), (12, "L"), (13, "R"), (3, "Start")],
        "megadrive" | "segacd" | "32x" => &[(1, "A"), (0, "B"), (8, "C"), (10, "X"), (9, "Y"), (11, "Z"), (2, "Mode"), (3, "Start")],
        "3do" => &[(1, "A"), (0, "B"), (8, "C"), (10, "L"), (11, "R"), (2, "Stop"), (3, "Play")],
        "lynx" => &[(8, "A"), (0, "B"), (10, "Option 1"), (11, "Option 2"), (3, "Pause")],
        _ => &[(0, "Button 1"), (8, "Button 2"), (1, "Button 3"), (9, "Button 4"), (10, "Button 5"), (11, "Button 6"), (2, "Coin"), (3, "Start")],
    };
    let sticks: &[&str] = match system {
        "n64" => &["Stick", "C"],
        "vb" => &["", "Right D-pad"],
        "gc" => &["Stick", "C stick"],
        "ps2" | "psx" | "xbox" => &["Left stick", "Right stick"],
        "dreamcast" | "3ds" | "psp" => &["Stick"],
        _ => &[],
    };
    let mut all: Vec<_> = own.iter().map(|(t, name)| (*t, name.to_string())).collect();
    all.extend(WAYS.iter().zip([6, 7, 4, 5]).map(|(way, t)| (t, format!("D-pad {way}"))));
    for (i, stick) in sticks.iter().enumerate().filter(|s| !s.1.is_empty()) {
        all.extend(WAYS.iter().enumerate().map(|(way, name)| (16 + i * 4 + way, format!("{stick} {name}"))));
    }
    all
}

pub const WAYS: [&str; 4] = ["left", "right", "up", "down"];

/// Without what is not on the pad but the core has put there, for other systems it plays.
fn clean(system: &str, name: &str) -> Option<String> {
    let name = match name.strip_prefix("(FDS) ").filter(|_| system == "fds") {
        Some(disk) => disk,
        None if name.starts_with('(') || name.contains("(ST-V)") => return None,
        None => name.split(" (").next().unwrap_or(name),
    };
    Some(name.strip_suffix(" Button").unwrap_or(name).trim().to_string()).filter(|n| !n.is_empty())
}

fn named_buttons(system: &str, descriptors: &[Descriptor]) -> Vec<(usize, String)> {
    let mut targets: Vec<(usize, String)> = Vec::new();
    let known = known_buttons(system);
    for d in descriptors.iter().filter(|d| d.port == 0) {
        let Some(mut name) = clean(system, &d.name) else { continue };
        // melonDS DS also says what a button does while another one is held: "A / ---", "Y / Close Lid".
        let first = name.split(" / ").next().unwrap_or_default();
        if d.device == 1 && known.iter().any(|(id, known)| *id == d.id as usize && known == first) {
            name = first.into();
        }
        let mut add = |target: usize, name: String| {
            if !targets.iter().any(|t| t.0 == target) {
                targets.push((target, name));
            }
        };
        match (d.device, d.index, d.id) {
            (1, _, id @ 0..=15) => add(id as usize, name),
            (5, stick @ 0..=1, axis @ 0..=1) => {
                let first = (16 + stick * 4 + axis * 2) as usize;
                let stick = name.trim_end_matches([' ', 'X', 'Y']).trim_end_matches("-");
                let ways = if axis == 0 { &WAYS[..2] } else { &WAYS[2..] };
                ways.iter().enumerate().for_each(|(i, way)| add(first + i, format!("{} {way}", if stick.is_empty() { "Stick" } else { stick })));
            }
            _ => {}
        }
    }
    if !targets.iter().any(|t| matches!(t.0, 0 | 1 | 8 | 9)) {
        return known_buttons(system);
    }
    // What is pressed the most comes first, the lettered ones in their order.
    targets.sort_by_key(|(target, name)| match (name.as_str(), target) {
        ("A" | "B" | "C" | "X" | "Y" | "Z", _) => name.as_bytes()[0] as usize - 64,
        (_, 8) => 30,
        (_, 0) => 31,
        (_, 9) => 32,
        (_, 1) => 33,
        (_, 10..=15) => 30 + target,
        (_, 2 | 3) => 50 + target,
        _ => 60 + target,
    });
    targets
}

fn aimed(buttons: &[(usize, &str)]) -> Vec<(usize, String)> {
    buttons.iter().map(|(t, name)| (*t, name.to_string())).chain(WAYS.iter().enumerate().map(|(i, way)| (16 + i, format!("Aim {way}")))).collect()
}

/// `analog`: there is another type for this port that has sticks.
fn pad_type(system: &str, device: u32, name: &str, all: &[(usize, String)], analog: bool) -> PadType {
    let lower = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let mut t = PadType { device, name: name.into(), drawing: pad(system).0, targets: all.to_vec(), aims: false, turns: false, system: system.into(), of_melonds: false };
    if lower.contains("auto") {
        t.name = mark!("Automatic").into();
    } else if has(&["retropad"]) || name.is_empty() {
        t.name = mark!("Controller").into();
    }
    if device & 0xff == 4 || has(&["zapper", "gun", "phaser", "scope", "justifier", "menacer", "stunner"]) {
        t.drawing = drawing!("lightgun");
        t.targets = aimed(if matches!(system, "nes" | "fds" | "sms") { &[(0, TRIGGER)] } else { &[(0, TRIGGER), (8, "Second button"), (1, "Third button"), (3, "Start"), (9, "Reload")] });
        t.aims = true;
    } else if has(&["paddle"]) {
        t.become_paddle();
        t.drawing = drawing!("paddle");
    } else if system == "a2600" && !has(&["driving"]) {
        // The core has the paddle's axis on every pad, which would take the stick from the joystick.
        t.targets.retain(|(target, _)| *target < 16);
        if lower.contains("auto") {
            t.drawing = drawing!("a2600auto");
        }
    } else if system == "wii" && has(&["wiimote", "gamecube"]) {
        t.become_wiis(&lower);
    } else if has(&["mouse"]) {
        t.drawing = drawing!("mouse");
        t.targets = aimed(&[(0, "Left button"), (8, "Right button")]);
        t.aims = true;
    } else if has(&["3 button"]) {
        t.targets.retain(|(_, name)| !matches!(name.as_str(), "X" | "Y" | "Z" | "Mode"));
    } else if has(&["2 button"]) {
        t.drawing = drawing!("sms");
        t.targets.retain(|(target, _)| matches!(target, 0 | 8 | 3..=7));
        t.targets.iter_mut().for_each(|t| if t.0 == 0 { t.1 = "1".into() } else if t.0 == 8 { t.1 = "2".into() });
    } else if analog && device & 0xff == 1 {
        t.targets.retain(|(target, _)| *target < 14);
    } else if system == "psx" && device & 0xff == 5 {
        t.drawing = drawing!("ps2");
    } else if t.drawing == drawing!("megadrive") && t.targets.iter().any(|t| t.1 == "Z") {
        t.drawing = drawing!("megadrive6");
    } else if device & 0xff == 2 {
        // Something else that is turned or moved, like a paddle
        t.aims = true;
        t.targets = aimed(&[(0, "Button")]);
    }
    t
}

impl PadType {
    /// What Dolphin has on each of its Wii pads. It only says that of the one that is plugged in.
    fn become_wiis(&mut self, name: &str) {
        let classic = name.contains("classic");
        let remote = [(15, "Home"), (13, "Shake")];
        let (drawing, buttons, sticks): (_, &[(usize, &str)], &[&str]) = if name.contains("gamecube") {
            self.system = "gc".into();
            (self.targets, self.drawing) = (known_buttons("gc"), drawing!("gc"));
            return;
        } else if classic && name.contains("pro") {
            (drawing!("classicpro"), &[(8, "A"), (0, "B"), (9, "X"), (1, "Y"), (10, "L"), (11, "R"), (12, "ZL"), (13, "ZR"), (2, "-"), (3, "+"), (15, "Home")], &["Left stick", "Right stick"])
        } else if classic {
            (drawing!("classicpro"), &[(8, "A"), (0, "B"), (9, "X"), (1, "Y"), (12, "L"), (13, "R"), (10, "ZL"), (11, "ZR"), (2, "-"), (3, "+"), (15, "Home")], &["Left stick", "Right stick"])
        } else if name.contains("nunchuk") {
            (drawing!("wii"), &[(8, "A"), (0, "B"), (9, "C"), (1, "Z"), (3, "1"), (2, "2"), (10, "-"), (11, "+"), (12, "Shake Nunchuk")], &["Stick", "Pointer"])
        } else if name.contains("sideways") {
            (drawing!("wiisideways"), &[(0, "1"), (8, "2"), (9, "A"), (1, "B"), (2, "-"), (3, "+")], &[])
        } else {
            (drawing!("wiimote"), &[(8, "A"), (0, "B"), (9, "1"), (1, "2"), (2, "-"), (3, "+")], &["Tilt", "Pointer"])
        };
        self.drawing = drawing;
        self.targets = buttons.iter().chain(remote.iter().filter(|_| !classic)).map(|(t, name)| (*t, name.to_string())).collect();
        self.targets.extend(WAYS.iter().zip([6, 7, 4, 5]).map(|(way, t)| (t, format!("D-pad {way}"))));
        for (i, stick) in sticks.iter().enumerate() {
            self.targets.extend(WAYS.iter().enumerate().map(|(way, name)| (16 + i * 4 + way, format!("{stick} {name}"))));
        }
    }

    /// Under which names mappings.json may have it, instead of only that of the system
    pub fn list<'a>(&self, system: &'a str) -> Vec<&'a str> {
        let has = |name: &str| self.targets.iter().any(|t| t.1 == name);
        match system {
            "megadrive" | "segacd" | "32x" if has("C") && !has("X") => vec!["megadrive3", system],
            "wii" if self.drawing == drawing!("wiisideways") => vec!["wiisideways"],
            "wii" if self.drawing == drawing!("classicpro") => vec!["wiiclassic"],
            "wii" if has("Z") && self.system == "wii" => vec!["wiinunchuk", system],
            "wii" if self.system == "gc" => vec!["gc"],
            _ => vec![system],
        }
    }

    fn become_paddle(&mut self) {
        self.turns = true;
        self.targets.retain(|(target, _)| matches!(target, 0 | 2 | 3));
        self.targets.extend([(6, "Turn left".into()), (7, "Turn right".into())]);
    }
}

pub const TRIGGER: &str = "Gun trigger";

/// Of what the core offers: not what holds more pads, nor keyboards and mats.
fn offered(types: &[(u32, String)]) -> Vec<(u32, String)> {
    let mut kept: Vec<(u32, String)> = Vec::new();
    for (device, name) in types {
        let lower = name.to_lowercase();
        let more = ["tap", "play)", "4-", "four player", "team", "quadtari", "adaptor", "adapter", "keyboard", "savekey", "atarivox", "turbo file", "battle box"].iter().any(|w| lower.contains(w));
        // "PlayStation Controller" is no tap, so "play" alone will not do.
        let more = more || lower.contains("wayplay") || lower.contains("empty") || lower == "none";
        if !more && !matches!(device & 0xff, 0 | 3) && !name.is_empty() && !kept.iter().any(|k| k.0 == *device) {
            kept.push((*device, name.clone()));
        }
    }
    // The usual one is libretro's plain pad.
    kept.sort_by_key(|k| k.0 != 1);
    kept
}

impl Setup {
    /// The last two are what the core has said, see `core::State`.
    pub fn new(system: &str, title: &str, descriptors: &[Descriptor], controllers: &[Vec<(u32, String)>]) -> Setup {
        let (_, sockets) = pad(system);
        let count = match (sockets, system) {
            (0, "arcade") => descriptors.iter().filter(|d| d.device == 1 && d.id < 16).map(|d| d.port as usize + 1).max().unwrap_or(2),
            (n, _) => n,
        };
        let buttons = named_buttons(system, descriptors);
        let sockets_used = count.clamp(1, PORTS);
        let ports = (0..sockets_used).map(|port| {
            let mut types = offered(controllers.get(port).map_or(&[][..], |c| c));
            if types.is_empty() {
                types.push((1, mark!("Controller").into()));
            }
            let analog = matches!(system, "psx" | "ps2" | "saturn" | "jaguar") && types.iter().any(|t| t.0 & 0xff == 5);
            types.iter().map(|(device, name)| pad_type(system, *device, name, &buttons, analog)).collect()
        }).collect();
        Setup { system: system.into(), title: title.into(), ports, sockets: sockets_used, taps: Vec::new(), tap: 0, plugs: sockets > 0, in_game: false }
    }

    /// `core`: its id
    pub fn with_core(mut self, core: &str) -> Setup {
        self.ports.iter_mut().flatten().for_each(|t| t.of_melonds = core == "melondsds");
        self
    }

    /// In which ports the core puts paddles for this game, if it is to choose by itself
    pub fn with_paddles(mut self, ports: &[bool]) -> Setup {
        for (types, _) in self.ports.iter_mut().zip(ports).filter(|p| *p.1) {
            types.iter_mut().filter(|t| t.name == "Automatic").for_each(PadType::become_paddle);
        }
        self
    }

    /// `controllers` as for `new`. `tap`: which of them to begin with.
    pub fn with_taps(mut self, taps: Vec<Tap>, tap: usize, controllers: &[Vec<(u32, String)>]) -> Setup {
        let most = taps.iter().map(|t| t.players).max().unwrap_or(0).min(PORTS);
        for port in self.sockets..most {
            // Only plain pads go into a multitap.
            let first = &self.ports[0];
            let mut fits: Vec<PadType> = first.iter().filter(|t| !t.aims && t.drawing != drawing!("sms") || self.system == "sms").cloned().collect();
            let own = offered(controllers.get(port).map_or(&[][..], |c| c));
            if !own.is_empty() {
                // mark!("Automatic") is nothing, for the NES cores.
                let named = own.iter().any(|t| t.1 != "Auto");
                fits = own.iter().filter(|t| t.1 != "Auto" || !named).map(|(device, name)| {
                    let like = first.iter().find(|f| f.device == *device);
                    like.cloned().unwrap_or_else(|| PadType { device: *device, name: name.clone(), ..first[0].clone() })
                }).filter(|t| !t.aims).collect();
            }
            if fits.is_empty() {
                fits.push(first[0].clone());
            }
            self.ports.push(fits);
        }
        (self.taps, self.tap) = (taps, tap);
        self
    }

    /// The Wii's have no cable.
    pub fn cables(&self) -> bool {
        self.plugs && self.system != "wii"
    }
}

/// The lines of a mapping as shown: all of the player's buttons for something, then what they do.
pub fn lines(model: Model, pad: &PadType, layout: &Layout, key_name: &dyn Fn(i32) -> String) -> Vec<(Vec<Glyph>, Glyph)> {
    use Source::{Axis as A, Button as B};
    let host = |source: Source| glyphs::host(model, source, &if let Source::Key(k) = source { key_name(k) } else { String::new() });
    let mut out: Vec<(Vec<Glyph>, Glyph)> = Vec::new();
    let mut add = |from: Glyph, to: Glyph| match out.iter_mut().find(|line| line.1 == to) {
        Some((all, _)) if all.contains(&from) => {}
        Some((all, _)) => all.push(from),
        None => out.push((vec![from], to)),
    };
    // A cross or stick is one line if all of it is on one.
    let cross = |first: usize| -> [usize; 4] { if first == 4 { [6, 7, 4, 5] } else { [first, first + 1, first + 2, first + 3] } };
    let whole = |first: usize| -> Vec<([Source; 4], char)> {
        let has = cross(first).iter().all(|t| pad.targets.iter().any(|p| p.0 == *t));
        if !has {
            return Vec::new();
        }
        let stick = |x, y| [A(x, true), A(x, false), A(y, true), A(y, false)];
        [
            ([B(Button::DPadLeft), B(Button::DPadRight), B(Button::DPadUp), B(Button::DPadDown)], glyphs::whole_dpad(model)),
            (stick(Axis::LeftX, Axis::LeftY), glyphs::LEFT_STICK), (stick(Axis::RightX, Axis::RightY), glyphs::right_stick(model)),
        ].into_iter().filter(|(s, _)| cross(first).iter().zip(s).all(|(t, s)| layout[*t].contains(s))).collect()
    };
    if pad.turns {
        let sticks = [(Axis::LeftX, glyphs::LEFT_STICK), (Axis::RightX, glyphs::right_stick(model))];
        sticks.into_iter().filter(|s| model.has(A(s.0, false))).for_each(|s| add(Glyph::Icon(s.1), Glyph::Framed(t!("Turn").into())));
    }
    for (target, name) in &pad.targets {
        let first = match target {
            4..=7 => 4,
            16..=19 => 16,
            20..=23 => 20,
            _ => usize::MAX,
        };
        let crosses = if first < TARGETS { whole(first) } else { Vec::new() };
        for (_, from) in &crosses {
            // Whichever of the four is listed first
            add(Glyph::Icon(*from), match first {
                4 => Glyph::Icon(glyphs::whole_dpad_of_system(&pad.system)),
                20 if glyphs::c_button(name) => Glyph::Yellow(glyphs::C_BUTTONS),
                _ => Glyph::Framed(WAYS.iter().find_map(|w| name.strip_suffix(w)).unwrap_or(name).trim().into()),
            });
        }
        for source in layout[*target].iter().filter(|s| !crosses.iter().any(|(four, _)| four.contains(s))) {
            add(host(*source), glyphs::emulated(&pad.system, *target, name));
        }
    }
    out
}

/// layouts.json: for each system and type of gamepad, what its player has changed the mapping to.
pub struct Layouts {
    pub path: PathBuf,
}

/// Pads of a system share a layout, but it is no use for a light gun or a paddle.
fn section(system: &str, pad: &PadType) -> String {
    if pad.turns { format!("{system}: Paddles") } else if pad.aims { format!("{system}: {}", pad.name) } else { system.into() }
}

impl Layouts {
    fn load(&self) -> Result<Map<String, Value>, String> {
        match std::fs::read(&self.path) {
            Ok(text) => serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(e) => Err(format!("{}: {e}", self.path.display())),
        }
    }

    pub fn get(&self, system: &str, pad: &PadType, model: Model) -> Option<Layout> {
        let all = self.load().map_err(|e| eprintln!("{e}")).unwrap_or_default();
        let mut layout = Layout::default();
        for (target, sources) in all.get(&section(system, pad))?.get(model.kind.id())?.as_object()? {
            if let Some(place) = target.parse().ok().and_then(|t: usize| layout.get_mut(t)) {
                // One, or a list
                let list = sources.as_array().map_or(std::slice::from_ref(sources), |l| l.as_slice());
                *place = list.iter().filter_map(|s| s.as_str().and_then(Source::from_text)).collect();
            }
        }
        Some(layout)
    }

    /// None: no longer has its own.
    pub fn set(&self, system: &str, pad: &PadType, model: Model, layout: Option<&Layout>) -> Result<(), String> {
        let mut all = self.load()?;
        let entry = all.entry(section(system, pad)).or_insert_with(|| Map::new().into());
        if !entry.is_object() {
            *entry = Map::new().into();
        }
        let entry = entry.as_object_mut().expect("just made one");
        match layout {
            Some(layout) => {
                let sources: Map<String, Value> = layout.iter().enumerate().filter(|(_, s)| !s.is_empty())
                    .map(|(t, s)| (t.to_string(), s.iter().map(|s| s.to_text()).collect::<Vec<_>>().into())).collect();
                entry.insert(model.kind.id().into(), sources.into());
            }
            None => drop(entry.remove(model.kind.id())),
        }
        let text = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        write_atomic_as(&self.path, &text, 0o644).map_err(|e| format!("{}: {e}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Kind;
    use crate::mappings::mappings;

    fn descriptors(names: &[(u32, u32, u32, &str)]) -> Vec<Descriptor> {
        names.iter().map(|&(device, index, id, name)| Descriptor { port: 0, device, index, id, name: name.into() }).collect()
    }

    fn setup(system: &str) -> Setup {
        Setup::new(system, "", &[], &[])
    }

    #[test]
    fn every_system_has_a_drawing() {
        for system in gamechecker::systems::SYSTEMS.iter().map(|s| s.id.as_str()) {
            assert_eq!(pad(system).0 == drawing!("arcade"), system == "arcade", "{system}");
        }
    }

    #[test]
    fn names_from_the_core() {
        let all = descriptors(&[
            (1, 0, 8, "A Button"), (5, 0, 1, "Left Analog Y"), (5, 2, 12, "analog"), (1, 0, 0, "B"), (1, 0, 8, "again"), (1, 0, 10, "(FDS) Disk Side Change"),
        ]);
        let s = Setup::new("nes", "", &all, &[]);
        let names = |s: &Setup| s.ports[0][0].targets.iter().map(|t| (t.0, t.1.clone())).collect::<Vec<_>>();
        assert_eq!(names(&s), [(8, "A".into()), (0, "B".into()), (18, "Left Analog up".into()), (19, "Left Analog down".into())]);
        assert!(names(&Setup::new("fds", "", &all, &[])).contains(&(10, "Disk Side Change".into())));
        assert_eq!((s.ports.len(), s.plugs), (2, true));
        assert_eq!((setup("arcade").ports.len(), setup("gb").ports.len(), setup("gb").plugs), (2, 1, false));
    }

    #[test]
    fn letters_of_melonds() {
        use crate::input::Model;
        let all = descriptors(&[(1, 0, 8, "A / ---"), (1, 0, 0, "B / ---"), (1, 0, 9, "X / ---"), (1, 0, 1, "Y / Close Lid"), (1, 0, 12, "Speedup/Slowdown Pointer"), (1, 0, 14, "This / That")]);
        let pad = Setup::new("nds", "", &all, &[]).ports[0][0].clone();
        let name = |target: usize| pad.targets.iter().find(|t| t.0 == target).unwrap().1.clone();
        assert_eq!([8, 0, 9, 1, 12, 14].map(name), ["A", "B", "X", "Y", "Speedup/Slowdown Pointer", "This / That"]);
        // So it begins with A on A, wherever that is on the gamepad.
        for kind in [Kind::Standard, Kind::Xbox360, Kind::SwitchPro] {
            let model = Model::from(kind);
            let first = &crate::mappings::mappings("nds", model, &pad, None).0[0];
            assert_eq!([8, 0, 9, 1].map(|t| first.layout[t][0].label(model)), ["A", "B", "X", "Y"], "{kind:?}");
        }
    }

    #[test]
    fn types() {
        let c = |types: &[(u32, &str)]| types.iter().map(|(id, name)| (*id, name.to_string())).collect::<Vec<_>>();
        let names = |s: &Setup, port: usize| s.ports[port].iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        let genesis = c(&[(0, "Joypad Port Empty"), (257, "MD Joypad 3 Button"), (1, "Joypad Auto"), (513, "MD Joypad 6 Button"), (1025, "MD Joypad 3 Button + 4-WayPlay"), (260, "MS Light Phaser")]);
        let s = Setup::new("megadrive", "", &[], &[genesis]);
        assert_eq!(names(&s, 0), ["Automatic", "MD Joypad 3 Button", "MD Joypad 6 Button", "MS Light Phaser"]);
        assert_eq!(names(&s, 1), ["Controller"]);
        let has = |t: &PadType, name: &str| t.targets.iter().any(|t| t.1 == name);
        assert!(!has(&s.ports[0][1], "X") && has(&s.ports[0][2], "X") && has(&s.ports[0][1], "C"));
        let six = [0, 1, 2].map(|i| s.ports[0][i].drawing == drawing!("megadrive6"));
        assert_eq!(six, [true, false, true]);
        assert!(s.ports[0][3].aims && has(&s.ports[0][3], TRIGGER));
        // Never a word about libretro's own pad
        assert_eq!(names(&Setup::new("n64", "", &[], &[c(&[(1, "Controller"), (1, "RetroPad")])]), 0), ["Controller"]);
        assert_eq!(names(&Setup::new("n64", "", &[], &[c(&[(1, "RetroPad")])]), 0), ["Controller"]);
        let s = Setup::new("psx", "", &[], &[c(&[(1, "PlayStation Controller"), (517, "DualShock")])]);
        assert!(!has(&s.ports[0][0], "L3") && has(&s.ports[0][1], "L3"));
    }

    #[test]
    fn paddles() {
        let descriptors = [(1, 0, 0, "Fire"), (1, 0, 4, "Up"), (1, 0, 5, "Down"), (1, 0, 6, "Left"), (1, 0, 7, "Right"), (1, 0, 3, "Reset"), (5, 0, 0, "Axis")].map(|(device, index, id, name)| Descriptor { port: 0, device, index, id, name: name.into() });
        let types = vec![(1, "Automatic (from ROM database)".to_string()), (257, "Joystick".into()), (1281, "Paddles".into())];
        let s = Setup::new("a2600", "", &descriptors, &[types.clone(), types]);
        let [auto, joystick, paddles] = &s.ports[0][..] else { panic!() };
        // Nothing takes the stick from the joystick.
        assert!(!auto.turns && !joystick.turns && paddles.turns && [auto, joystick].iter().all(|p| p.targets.iter().all(|t| t.0 < 16)));
        assert!(auto.drawing != joystick.drawing && joystick.drawing == drawing!("a2600") && paddles.drawing == drawing!("paddle"));
        let s = s.with_paddles(&[true, false]);
        assert_eq!((s.ports[0][0].turns, s.ports[0][1].turns, s.ports[1][0].turns), (true, false, false));
        let (all, chosen) = mappings("a2600", Kind::Xbox360.into(), &s.ports[0][0], None);
        let shown = lines(Kind::Xbox360.into(), &s.ports[0][0], &all[chosen].layout, &|_| String::new());
        assert!(shown.iter().any(|(from, to)| from.contains(&Glyph::Icon(glyphs::LEFT_STICK)) && *to == Glyph::Framed("Turn".into())) && all[chosen].warnings.is_empty(), "{shown:?} {:?}", all[chosen].warnings);
    }

    #[test]
    fn shown_lines() {
        let pad = setup("n64").ports[0][0].clone();
        let (all, chosen) = mappings("n64", Kind::Xbox360.into(), &pad, None);
        let shown = lines(Kind::Xbox360.into(), &pad, &all[chosen].layout, &|_| String::new());
        assert_eq!(shown.len(), 6 + 3, "{shown:?}");
        assert!(shown.contains(&(vec![Glyph::Icon(glyphs::right_stick(Kind::Xbox360.into()))], Glyph::Yellow(glyphs::C_BUTTONS))));
        // Another button for the same is on the same line.
        let mut layout = all[chosen].layout.clone();
        layout[0].push(Source::Button(Button::LeftStick));
        let more = lines(Kind::Xbox360.into(), &pad, &layout, &|_| String::new());
        assert!(more.len() == shown.len() && more.iter().any(|line| line.0.len() == 2), "{more:?}");
    }

    #[test]
    fn keeping_layouts() {
        let path = std::env::temp_dir().join(format!("rfe-layouts-{}", std::process::id()));
        let l = Layouts { path: path.clone() };
        let pad = setup("n64").ports[0][0].clone();
        let get = |system, kind| l.get(system, &pad, kind);
        assert_eq!(get("n64", Kind::Ps4.into()), None);
        let mut layout = Layout::default();
        layout[0] = vec![Source::Axis(Axis::RightY, true), Source::Button(Button::West)];
        l.set("n64", &pad, Kind::Ps4.into(), Some(&layout)).unwrap();
        l.set("nes", &pad, Kind::Ps5.into(), Some(&layout)).unwrap();
        assert_eq!((get("n64", Kind::Ps4.into()), get("n64", Kind::Ps5.into())), (Some(layout.clone()), None));
        l.set("n64", &pad, Kind::Ps4.into(), None).unwrap();
        assert_eq!((get("n64", Kind::Ps4.into()), get("nes", Kind::Ps5.into())), (None, Some(layout)));
        assert_eq!(l.get("nes", &PadType { aims: true, ..pad.clone() }, Kind::Ps5.into()), None);
        std::fs::remove_file(path).unwrap();
    }
}
