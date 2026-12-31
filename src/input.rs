//! Host gamepads (and the keyboard): what they are, who has which port, and what their buttons
//! do on the emulated pad.
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use crate::core::Input;
use crate::mappings;
use crate::sdl::{Axis, Button, ButtonLabel, Event, Gamepad, GamepadType, Sdl};

/// SDL's gamepad types, which are those of the gamepads people have, and what we add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Standard,
    /// The first one
    Xbox,
    Xbox360,
    XboxOne,
    Ps1,
    Ps2,
    Ps3,
    Ps4,
    Ps5,
    SwitchPro,
    Switch2Pro,
    JoyConLeft,
    JoyConRight,
    JoyConPair,
    GameCube,
    /// The one of 2015, with a trackpad for a right stick
    Steam,
    /// The one of 2026, which is also the Steam Machine's
    Steam2,
    /// Not a type of its own to SDL, but it looks nothing like the controller.
    SteamDeck,
    Nes,
    Snes,
    N64,
    /// By itself, held sideways
    Wii,
    WiiNunchuk,
    WiiClassic,
    WiiUPro,
    /// With six buttons
    Genesis,
    Genesis3,
    Saturn,
    Dreamcast,
    Keyboard,
    /// Buttons on a touch screen: see touchpad.rs
    Touch,
}

/// What is printed on the diamond of buttons: at the bottom, right, left and top
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Faces {
    Abxy,
    Bayx,
    Axby,
    Shapes,
}

/// What is known of a gamepad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    pub kind: Kind,
    /// Not always as usual for its kind: many of 8BitDo's have Nintendo's letters.
    pub faces: Faces,
    /// What can be pressed on it, as bits: see `bit`.
    has: u32,
    /// The maker's number and the product's; 0 if unknown
    pub ids: (u16, u16),
}

/// What there is to tell a gamepad by, most of it from SDL
struct Facts<'a> {
    sdl: GamepadType,
    described_as: &'a str,
    /// What it says is printed at the bottom and on the right
    labels: (ButtonLabel, ButtonLabel),
    ids: (u16, u16),
    name: &'a str,
    has: u32,
    by_hid: bool,
}

const fn bit(source: Source) -> u32 {
    match source {
        Source::Button(b) => 1 << b as u32,
        Source::Axis(a, _) => 1 << (26 + a as u32),
        Source::Key(_) => 0,
    }
}

const fn bits(buttons: &[Button], axes: &[Axis]) -> u32 {
    let (mut all, mut i) = (0, 0);
    while i < buttons.len() {
        all |= bit(Source::Button(buttons[i]));
        i += 1;
    }
    i = 0;
    while i < axes.len() {
        all |= bit(Source::Axis(axes[i], false));
        i += 1;
    }
    all
}

const CROSS: u32 = bits(&[Button::DPadUp, Button::DPadDown, Button::DPadLeft, Button::DPadRight], &[]);
const FACES: u32 = bits(&[Button::South, Button::East, Button::West, Button::North], &[]);
const SHOULDERS: u32 = bits(&[Button::LeftShoulder, Button::RightShoulder], &[]);
const CLICKS: u32 = bits(&[Button::LeftStick, Button::RightStick], &[]);
const BACK: u32 = bits(&[Button::Back], &[]);
const START: u32 = bits(&[Button::Start], &[]);
const STICK: u32 = bits(&[], &[Axis::LeftX, Axis::LeftY]);
const STICKS: u32 = STICK | bits(&[], &[Axis::RightX, Axis::RightY]);
const TRIGGERS: u32 = bits(&[], &[Axis::TriggerLeft, Axis::TriggerRight]);

/// Nintendo's Mega Drive pad for the Switch, and what only the one with six buttons has of it:
/// X, Y, Z and Mode
const SWITCH_GENESIS: (u16, u16) = (0x057e, 0x201e);
const SIX: u32 = bits(&[Button::West, Button::North, Button::LeftShoulder], &[Axis::TriggerRight]);

/// Pads of the first Xbox, with an adapter for the plug. Linux knows them (from its xpad driver).
fn old_xbox((vendor, product): (u16, u16)) -> bool {
    let products: &[u16] = match vendor {
        0x045e => &[0x0202, 0x0285, 0x0287, 0x0288, 0x0289],
        0x046d => &[0xca84, 0xca88],
        0x05fd => &[0x1007, 0x107a],
        0x062a => &[0x0020],
        0x0738 => &[0x4506, 0x4516, 0x4520, 0x4522, 0x4526, 0x4536, 0x4556, 0x4586],
        0x0c12 => &[0x0005, 0x8801, 0x8802, 0x880a, 0x8810, 0x9902],
        0x0e4c => &[0x1097, 0x2390, 0x3510],
        0x0e6f => &[0x0003, 0x0005, 0x0006, 0x0008],
        0x0e8f => &[0x3008],
        0x0f30 => &[0x0202, 0x8888],
        0x102c => &[0xff0c],
        _ => &[],
    };
    products.contains(&product)
}

/// Is it 8BitDo's Ultimate 2, and which: the Wireless one, which has Xbox's letters, or the Bluetooth
/// one, which has Nintendo's? The names of their buttons are those of 8BitDo's manuals.
fn ultimate2(ids: (u16, u16)) -> Option<bool> {
    match ids {
        (0x2dc8, 0x6012 | 0x310b) => Some(true),
        (0x2dc8, 0x6011) => Some(false),
        _ => None,
    }
}

/// 8BitDo's that have L4 and R4 in front, and maybe PL and PR on the back, where SDL has paddles
fn has_pl_pr((vendor, product): (u16, u16)) -> bool {
    vendor == 0x2dc8 && matches!(product, 0x6009 | 0x6011 | 0x6012 | 0x301b..=0x301d | 0x202f | 0x2067)
}

/// SDL leaves out the white and the black button of most of these, though it has them for one.
const OLD_XBOX: &str = "a:b0,b:b1,x:b3,y:b4,back:b6,start:b7,leftstick:b8,rightstick:b9,leftshoulder:b5,rightshoulder:b2,\
    dpup:h0.1,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,leftx:a0,lefty:a1,lefttrigger:a2,rightx:a3,righty:a4,righttrigger:a5,type:xbox,";

macro_rules! picture {
    ($name:literal) => {
        ($name, include_bytes!(concat!("../assets/gamepads/host/", $name, ".png")) as &[u8])
    };
}

impl Kind {
    pub const ALL: [Kind; 31] = {
        use Kind::*;
        [
            Standard, Xbox, Xbox360, XboxOne, Ps1, Ps2, Ps3, Ps4, Ps5, SwitchPro, Switch2Pro, JoyConLeft, JoyConRight, JoyConPair, GameCube, Steam, Steam2, SteamDeck,
            Nes, Snes, N64, Wii, WiiNunchuk, WiiClassic, WiiUPro, Genesis, Genesis3, Saturn, Dreamcast, Keyboard, Touch,
        ]
    };

    /// Its name in files
    pub fn id(self) -> &'static str {
        match self {
            Kind::Standard => "standard",
            Kind::Xbox => "xbox",
            Kind::Xbox360 => "xbox360",
            Kind::XboxOne => "xboxone",
            Kind::Ps1 => "ps1",
            Kind::Ps2 => "ps2",
            Kind::Ps3 => "ps3",
            Kind::Ps4 => "ps4",
            Kind::Ps5 => "ps5",
            Kind::SwitchPro => "switchpro",
            Kind::Switch2Pro => "switch2pro",
            Kind::JoyConLeft => "joyconleft",
            Kind::JoyConRight => "joyconright",
            Kind::JoyConPair => "joyconpair",
            Kind::GameCube => "gamecube",
            Kind::Steam => "steam",
            Kind::Steam2 => "steam2",
            Kind::SteamDeck => "steamdeck",
            Kind::Nes => "nes",
            Kind::Snes => "snes",
            Kind::N64 => "n64",
            Kind::Wii => "wii",
            Kind::WiiNunchuk => "wiinunchuk",
            Kind::WiiClassic => "wiiclassic",
            Kind::WiiUPro => "wiiupro",
            Kind::Genesis => "genesis",
            Kind::Genesis3 => "genesis3",
            Kind::Saturn => "saturn",
            Kind::Dreamcast => "dreamcast",
            Kind::Keyboard => "keyboard",
            Kind::Touch => "touch",
        }
    }

    /// Is it something whose buttons can be given to those of the emulated pads? The buttons on a touch screen are those.
    pub fn is_mapped(self) -> bool {
        !matches!(self, Kind::Keyboard | Kind::Touch)
    }

    pub fn from_id(id: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.id() == id)
    }

    fn of(sdl: GamepadType) -> Kind {
        match sdl {
            GamepadType::XBOX360 => Kind::Xbox360,
            GamepadType::XBOXONE => Kind::XboxOne,
            GamepadType::PS3 => Kind::Ps3,
            GamepadType::PS4 => Kind::Ps4,
            GamepadType::PS5 => Kind::Ps5,
            GamepadType::NINTENDO_SWITCH_PRO => Kind::SwitchPro,
            GamepadType::NINTENDO_SWITCH_JOYCON_LEFT => Kind::JoyConLeft,
            GamepadType::NINTENDO_SWITCH_JOYCON_RIGHT => Kind::JoyConRight,
            GamepadType::NINTENDO_SWITCH_JOYCON_PAIR => Kind::JoyConPair,
            GamepadType::GAMECUBE => Kind::GameCube,
            GamepadType::STEAM => Kind::Steam,
            GamepadType::NES => Kind::Nes,
            GamepadType::SNES => Kind::Snes,
            GamepadType::N64 => Kind::N64,
            GamepadType::WII => Kind::Wii,
            GamepadType::SEGA_GENESIS => Kind::Genesis,
            _ => Kind::Standard,
        }
    }

    /// SDL's mappings have finer types than it tells.
    fn described(as_type: &str) -> Option<Kind> {
        Some(match as_type {
            "xbox" => Kind::Xbox,
            "psx" => Kind::Ps1,
            "ps2" => Kind::Ps2,
            "wiiclassic" => Kind::WiiClassic,
            "wiiu" | "wiiupro" => Kind::WiiUPro,
            "saturn" => Kind::Saturn,
            "dreamcast" => Kind::Dreamcast,
            _ => return None,
        })
    }

    /// For pads and adapters that SDL has no type for, but which say what they are.
    fn named(name: &str) -> Option<Kind> {
        let name = name.to_lowercase();
        let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let has = |phrase: &[&str]| words.windows(phrase.len()).any(|w| w == phrase);
        let any = |phrases: &[&[&str]]| phrases.iter().any(|p| has(p));
        // The "pro" ones have sticks, and are closer to a standard gamepad.
        if any(&[&["wii", "u"], &["wiiu"], &["wii", "remote", "pro"]]) {
            Some(Kind::WiiUPro)
        } else if has(&["brawler64"]) {
            Some(Kind::N64)
        } else if has(&["pro"]) {
            None
        } else if any(&[&["snes"], &["super", "nintendo"], &["super", "nes"], &["super", "famicom"], &["sfc"]]) {
            Some(Kind::Snes)
        } else if any(&[&["nes"], &["famicom"]]) {
            Some(Kind::Nes)
        } else if any(&[&["n64"], &["nintendo", "64"]]) {
            Some(Kind::N64)
        } else if any(&[&["gamecube"], &["game", "cube"]]) {
            Some(Kind::GameCube)
        } else if any(&[&["classic", "controller"]]) && has(&["wii"]) {
            Some(Kind::WiiClassic)
        } else if has(&["dreamcast"]) {
            Some(Kind::Dreamcast)
        } else if has(&["saturn"]) {
            Some(Kind::Saturn)
        } else if any(&[&["ps2"], &["playstation", "2"], &["playstation2"]]) {
            Some(Kind::Ps2)
        } else if any(&[&["psx"], &["ps1"], &["playstation"]]) && !any(&[&["3"], &["4"], &["5"], &["ps3"]]) {
            Some(Kind::Ps1)
        } else {
            None
        }
    }

    fn usual_faces(self) -> Faces {
        match self {
            Kind::Ps1 | Kind::Ps2 | Kind::Ps3 | Kind::Ps4 | Kind::Ps5 => Faces::Shapes,
            Kind::Nes | Kind::Snes | Kind::SwitchPro | Kind::Switch2Pro | Kind::JoyConLeft | Kind::JoyConRight | Kind::JoyConPair | Kind::WiiClassic | Kind::WiiUPro => Faces::Bayx,
            // SDL calls these two the other way round than its drivers have them.
            Kind::Wii | Kind::WiiNunchuk => Faces::Bayx,
            Kind::GameCube => Faces::Axby,
            _ => Faces::Abxy,
        }
    }

    fn usually_has(self) -> u32 {
        let ab = bits(&[Button::South, Button::East], &[]);
        match self {
            Kind::Nes => ab | BACK | START | CROSS,
            Kind::Snes => FACES | SHOULDERS | BACK | START | CROSS,
            Kind::Ps1 => FACES | SHOULDERS | TRIGGERS | BACK | START | CROSS,
            Kind::N64 => FACES | SHOULDERS | bits(&[Button::Misc2], &[Axis::TriggerLeft]) | BACK | START | CROSS | STICK,
            Kind::GameCube => FACES | bits(&[Button::RightShoulder], &[]) | TRIGGERS | START | CROSS | STICKS,
            Kind::Wii => FACES | BACK | START | CROSS,
            Kind::WiiNunchuk => FACES | BACK | START | CROSS | STICK | bits(&[Button::LeftShoulder], &[Axis::TriggerLeft]),
            Kind::WiiClassic => FACES | SHOULDERS | TRIGGERS | BACK | START | CROSS | STICKS,
            Kind::Genesis => FACES | bits(&[Button::RightShoulder], &[Axis::TriggerRight]) | BACK | START | CROSS,
            Kind::Genesis3 => ab | bits(&[], &[Axis::TriggerRight]) | START | CROSS,
            Kind::Saturn => FACES | SHOULDERS | TRIGGERS | START | CROSS,
            Kind::Dreamcast => FACES | TRIGGERS | START | CROSS | STICK,
            Kind::JoyConLeft | Kind::JoyConRight => FACES | SHOULDERS | START | STICK,
            Kind::Keyboard => 0,
            _ => FACES | SHOULDERS | TRIGGERS | CLICKS | BACK | START | CROSS | STICKS,
        }
    }

    /// Are its triggers more than on or off?
    pub fn has_analog_triggers(self) -> bool {
        use Kind::*;
        matches!(self, Standard | Xbox | Xbox360 | XboxOne | Ps3 | Ps4 | Ps5 | GameCube | Steam | Steam2 | SteamDeck | Dreamcast)
    }

    /// A PNG of it, and the name of that
    fn picture(self) -> (&'static str, &'static [u8]) {
        match self {
            Kind::Standard => picture!("standard"),
            Kind::Xbox => picture!("xbox"),
            Kind::Xbox360 => picture!("xbox360"),
            Kind::XboxOne => picture!("xboxone"),
            Kind::Ps1 => picture!("ps1"),
            Kind::Ps2 => picture!("ps2"),
            Kind::Ps3 => picture!("ps3"),
            Kind::Ps4 => picture!("ps4"),
            Kind::Ps5 => picture!("ps5"),
            // The Wii U's Pro Controller is its forerunner in shape, too, and the Switch 2's looks the same.
            Kind::SwitchPro | Kind::Switch2Pro | Kind::WiiUPro => picture!("switchpro"),
            Kind::JoyConLeft => picture!("joyconleft"),
            Kind::JoyConRight => picture!("joyconright"),
            Kind::JoyConPair => picture!("joyconpair"),
            Kind::GameCube => picture!("gamecube"),
            Kind::Steam => picture!("steam"),
            Kind::Steam2 => picture!("steam2"),
            Kind::SteamDeck => picture!("steamdeck"),
            Kind::Nes => picture!("nes"),
            Kind::Snes => picture!("snes"),
            Kind::N64 => picture!("n64"),
            Kind::Wii | Kind::WiiNunchuk | Kind::WiiClassic => picture!("wii"),
            Kind::Genesis | Kind::Genesis3 => picture!("genesis"),
            Kind::Saturn => picture!("saturn"),
            Kind::Dreamcast => picture!("dreamcast"),
            Kind::Keyboard => picture!("keyboard"),
            Kind::Touch => picture!("touch"),
        }
    }

    /// None: only the pad itself can say.
    pub fn name(self) -> Option<&'static str> {
        Some(match self {
            Kind::Standard => return None,
            Kind::Xbox => "Xbox",
            Kind::Xbox360 => "Xbox 360",
            Kind::XboxOne => "Xbox One",
            Kind::Ps1 => "PlayStation",
            Kind::Ps2 => "DualShock 2",
            Kind::Ps3 => "DualShock 3",
            Kind::Ps4 => "DualShock 4",
            Kind::Ps5 => "DualSense",
            Kind::SwitchPro => "Switch Pro",
            Kind::Switch2Pro => "Switch 2 Pro",
            Kind::JoyConLeft => "Joy-Con (L)",
            Kind::JoyConRight => "Joy-Con (R)",
            Kind::JoyConPair => "Joy-Con pair",
            Kind::GameCube => "GameCube",
            Kind::Steam => "Steam Controller (2015)",
            Kind::Steam2 => "Steam Controller",
            Kind::SteamDeck => "Steam Deck",
            Kind::Nes => "NES",
            Kind::Snes => "SNES",
            Kind::N64 => "N64",
            Kind::Wii => "Wii Remote",
            Kind::WiiNunchuk => "Wii Remote + Nunchuk",
            Kind::WiiClassic => "Wii Classic Controller",
            Kind::WiiUPro => "Wii U Pro",
            Kind::Genesis => "Genesis (6 buttons)",
            Kind::Genesis3 => "Genesis (3 buttons)",
            Kind::Saturn => "Saturn",
            Kind::Dreamcast => "Dreamcast",
            Kind::Keyboard => "Keyboard",
            Kind::Touch => "Touch screen",
        })
    }
}

impl From<Kind> for Model {
    fn from(kind: Kind) -> Model {
        Model { kind, faces: kind.usual_faces(), has: kind.usually_has(), ids: (0, 0) }
    }
}

/// 8BitDo's Micro, which has a cross and no sticks
fn is_micro(ids: (u16, u16)) -> bool {
    ids == (0x2dc8, 0x9020)
}

/// Is this address on Bluetooth one of 8BitDo's? Theirs keep it when they pass for something else.
fn is_8bitdo(address: &str) -> bool {
    address.chars().filter(char::is_ascii_hexdigit).take(6).collect::<String>().eq_ignore_ascii_case("e417d8")
}

impl Model {
    /// A PNG of it, and the name of that
    pub fn picture(self) -> (&'static str, &'static [u8]) {
        if is_micro(self.ids) { picture!("8bitdomicro") } else { self.kind.picture() }
    }

    /// `address`: on Bluetooth
    fn name(self, address: &str) -> Option<&'static str> {
        match self.kind {
            _ if self.is_web() => Some("HTTP gamepad"),
            _ if is_micro(self.ids) => Some("8BitDo Micro"),
            Kind::SwitchPro if is_8bitdo(address) => Some("Switch Pro (8BitDo)"),
            kind => kind.name(),
        }
    }

    /// SDL's word for it first, unless the player's mappings.json has another.
    fn of(facts: &Facts) -> Model {
        let has = |button| facts.has & bit(Source::Button(button)) != 0;
        let stick = facts.has & bit(Source::Axis(Axis::LeftX, false)) != 0;
        let model = Model { has: facts.has, ids: facts.ids, ..Kind::Standard.into() };
        if [crate::touchpad::IDS, crate::touchpad::WEB_IDS].contains(&facts.ids) {
            return Model { kind: Kind::Touch, ..model };
        }
        if let Some(kind) = mappings::kind_for(facts.ids) {
            return Model { kind, faces: kind.usual_faces(), ..model };
        }
        let sdl = Kind::of(facts.sdl);
        if let (Kind::Standard, None, Some(kind)) = (sdl, Kind::described(facts.described_as), Kind::named(facts.name)) {
            // Its adapter may well claim more buttons than are on the pad.
            let has = if matches!(kind, Kind::Nes | Kind::Snes) { facts.has & (kind.usually_has() | STICK) } else { facts.has };
            return Model { kind, faces: kind.usual_faces(), has, ..model };
        }
        let kind = match Kind::described(facts.described_as).unwrap_or(sdl) {
            _ if old_xbox(facts.ids) => Kind::Xbox,
            _ if facts.ids == (0x28de, 0x1205) => Kind::SteamDeck,
            _ if matches!(facts.ids, (0x28de, 0x1302..=0x1305)) => Kind::Steam2,
            // Hori's for Steam has two sticks and no trackpads, and 8BitDo's is no Switch Pro.
            Kind::Steam if facts.ids.0 == 0x0f0d => Kind::Standard,
            _ if ultimate2(facts.ids).is_some() => Kind::Standard,
            // Nintendo's, Turtle Beach's and Zuiki's
            _ if matches!(facts.ids, (0x057e, 0x2069) | (0x0e6f, 0x0193) | (0x33dd, 0x0021)) => Kind::Switch2Pro,
            Kind::Wii if stick => Kind::WiiNunchuk,
            // Until it proves to have six: see `Pads::unfold`.
            Kind::Genesis if facts.ids == SWITCH_GENESIS || !has(Button::West) => Kind::Genesis3,
            kind => kind,
        };
        let has = if kind == Kind::Genesis3 && facts.ids == SWITCH_GENESIS { facts.has & !SIX } else { facts.has };
        let faces = match facts.labels {
            // SDL's own driver goes by the letters here, and then says they are swapped.
            _ if kind == Kind::Nes && facts.by_hid => Faces::Abxy,
            _ if matches!(kind, Kind::Wii | Kind::WiiNunchuk) => Faces::Bayx,
            (ButtonLabel::CROSS, _) => Faces::Shapes,
            (ButtonLabel::B, _) => Faces::Bayx,
            (ButtonLabel::A, ButtonLabel::X) => Faces::Axby,
            (ButtonLabel::A, _) => Faces::Abxy,
            _ => kind.usual_faces(),
        };
        Model { kind, faces, has, ids: facts.ids }
    }

    /// A gamepad that a browser tells about: what it has there, and which kinds are as usual there. The others count as
    /// standard gamepads, which is what the browser makes of them.
    pub fn from_browser(ids: (u16, u16), name: &str, sources: impl Iterator<Item = Source>, is_usual: impl Fn(Kind) -> bool) -> Model {
        let lower = name.to_lowercase();
        let named = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        let sdl = match ids {
            (0x045e, 0x028e | 0x028f | 0x0291 | 0x02a0 | 0x02a1 | 0x02a9 | 0x0719) => GamepadType::XBOX360,
            (0x045e, 0x02d1 | 0x02dd | 0x02e0 | 0x02e3 | 0x02ea | 0x02fd | 0x02ff | 0x0b00 | 0x0b05 | 0x0b0a | 0x0b12 | 0x0b13 | 0x0b20..=0x0b22) => GamepadType::XBOXONE,
            (0x054c, 0x0268) => GamepadType::PS3,
            (0x054c, 0x05c4 | 0x09cc | 0x0ba0) => GamepadType::PS4,
            (0x054c, 0x0ce6 | 0x0df2) => GamepadType::PS5,
            (0x057e, 0x2009) => GamepadType::NINTENDO_SWITCH_PRO,
            (0x057e, 0x200e) => GamepadType::NINTENDO_SWITCH_JOYCON_PAIR,
            (0x057e, 0x2017) => GamepadType::SNES,
            // Not all browsers give the numbers.
            (0, 0) if named(&["xbox 360", "x-box 360", "xinput"]) => GamepadType::XBOX360,
            (0, 0) if named(&["xbox"]) => GamepadType::XBOXONE,
            (0, 0) if named(&["dualsense"]) => GamepadType::PS5,
            (0, 0) if named(&["dualshock 4"]) => GamepadType::PS4,
            _ => GamepadType::STANDARD,
        };
        let has = sources.fold(0, |all, s| all | bit(s));
        let model = Model::of(&Facts { sdl, described_as: "", labels: (ButtonLabel::UNKNOWN, ButtonLabel::UNKNOWN), ids, name, has, by_hid: false });
        if is_usual(model.kind) { model } else { Model { kind: Kind::Standard, faces: Faces::Abxy, has, ids } }
    }

    /// Is it on a page in somebody's browser?
    pub fn is_web(self) -> bool {
        self.ids == crate::touchpad::WEB_IDS
    }

    /// Is it on this device's own screen?
    pub fn is_touch_screen(self) -> bool {
        self.kind == Kind::Touch && !self.is_web()
    }

    pub fn has(self, source: Source) -> bool {
        self.has & bit(source) != 0
    }

    /// Everything that can be pressed or pushed on it
    pub fn sources(self) -> impl Iterator<Item = Source> {
        let axes = Axis::ALL.iter().flat_map(|a| {
            let trigger = matches!(a, Axis::TriggerLeft | Axis::TriggerRight);
            [Some(Source::Axis(*a, false)), (!trigger).then_some(Source::Axis(*a, true))].into_iter().flatten()
        });
        Button::ALL.iter().map(|b| Source::Button(*b)).chain(axes).filter(move |s| self.has(*s))
    }

    /// The buttons that mean yes and no in menus
    pub fn accept_and_back(self) -> (Source, Source) {
        let ui = mappings::ui(self);
        let first = |list: &[Source], or| list.first().copied().unwrap_or(Source::Button(or));
        (first(&ui.confirm, Button::South), first(&ui.cancel, Button::East))
    }

    /// An N64 pad's C buttons, and what else SDL has no words for. They are elsewhere for each
    /// driver: SDL's own (and 8BitDo's pad), Linux's, and adapters that make a stick of them.
    fn n64_label(self, button: Button) -> Option<&'static str> {
        let by_sdl = self.has(Source::Button(Button::Misc2));
        Some(match (button, by_sdl) {
            (Button::West, true) => "C down",
            (Button::North, true) => "C left",
            (Button::Back, true) => "C up",
            (Button::Misc2, true) => "C right",
            (Button::West, false) => "C left",
            (Button::North, false) => "C up",
            (Button::Back, false) if self.has(Source::Button(Button::West)) => "C right",
            (Button::LeftStick, false) => "ZR",
            _ => return None,
        })
    }

    /// What the Steam Deck and the Steam Controller of 2026 have in common
    fn valve_label(self, button: Button) -> Option<&'static str> {
        use Button::*;
        Some(match button {
            Back => "View",
            Start => "Menu",
            Guide => "Steam",
            LeftShoulder => "L1",
            RightShoulder => "R1",
            LeftStick => "L3",
            RightStick => "R3",
            LeftPaddle1 => "L4",
            RightPaddle1 => "R4",
            LeftPaddle2 => "L5",
            RightPaddle2 => "R5",
            Misc1 => "Quick access",
            Touchpad => "Left trackpad click",
            Misc2 => "Right trackpad click",
            Misc3 => "L2 click",
            Misc4 => "R2 click",
            _ => return None,
        })
    }

    /// What is printed on it, or the usual name.
    pub fn label(self, button: Button) -> &'static str {
        use Button::*;
        // Of these, Nintendo's for the Switch, whose buttons SDL has elsewhere
        let switch_genesis = matches!(self.kind, Kind::Genesis | Kind::Genesis3) && self.ids == SWITCH_GENESIS;
        let face = match button {
            // A Wii Remote's other two
            West if matches!(self.kind, Kind::Wii | Kind::WiiNunchuk) => return "1",
            North if matches!(self.kind, Kind::Wii | Kind::WiiNunchuk) => return "2",
            _ if self.kind == Kind::N64 && self.n64_label(button).is_some() => return self.n64_label(button).unwrap_or_default(),
            South => 0,
            East => 1,
            West => 2,
            North => 3,
            _ => 4,
        };
        let faces = match self.faces {
            Faces::Abxy => ["A", "B", "X", "Y"],
            Faces::Bayx => ["B", "A", "Y", "X"],
            Faces::Axby => ["A", "X", "B", "Y"],
            Faces::Shapes => ["Cross", "Circle", "Square", "Triangle"],
        };
        if let Some(label) = faces.get(face) {
            return label;
        }
        let shapes = self.faces == Faces::Shapes;
        let sideways = matches!(self.kind, Kind::JoyConLeft | Kind::JoyConRight);
        let nintendo = self.ids.0 == 0x057e || matches!(self.kind, Kind::SwitchPro | Kind::Switch2Pro | Kind::JoyConPair) || sideways;
        match (self.kind, button) {
            (Kind::Steam2 | Kind::SteamDeck, _) if self.valve_label(button).is_some() => self.valve_label(button).unwrap_or_default(),
            (Kind::Steam, Guide) => "Steam",
            (Kind::Steam, Back) => "Back",
            (Kind::Steam, LeftShoulder) => "LB",
            (Kind::Steam, RightShoulder) => "RB",
            (Kind::Steam, LeftPaddle1) => "LG",
            (Kind::Steam, RightPaddle1) => "RG",
            (Kind::Steam, RightStick) => "Right trackpad click",
            (_, LeftPaddle1) if has_pl_pr(self.ids) => "L4",
            (_, RightPaddle1) if has_pl_pr(self.ids) => "R4",
            (_, LeftPaddle2) if has_pl_pr(self.ids) => "PL",
            (_, RightPaddle2) if has_pl_pr(self.ids) => "PR",
            (_, Back) if ultimate2(self.ids).is_some() || is_micro(self.ids) => "-",
            (_, Start) if ultimate2(self.ids).is_some() || is_micro(self.ids) => "+",
            (_, LeftShoulder) if ultimate2(self.ids).is_some() => if ultimate2(self.ids) == Some(true) { "LB" } else { "L1" },
            (_, RightShoulder) if ultimate2(self.ids).is_some() => if ultimate2(self.ids) == Some(true) { "RB" } else { "R1" },
            (_, Guide) if shapes => "PS",
            (Kind::Xbox360 | Kind::XboxOne, Guide) => "Xbox",
            (Kind::XboxOne, Misc1) => "Share",
            // The Elite's, as they are numbered on the back
            (Kind::XboxOne, RightPaddle1) => "P1",
            (Kind::XboxOne, RightPaddle2) => "P2",
            (Kind::XboxOne, LeftPaddle1) => "P3",
            (Kind::XboxOne, LeftPaddle2) => "P4",
            (Kind::Ps5, Misc1) => "Mute",
            // The DualSense Edge's
            (Kind::Ps5, LeftPaddle1) => "LB",
            (Kind::Ps5, RightPaddle1) => "RB",
            (Kind::Ps5, LeftPaddle2) => "Left Fn",
            (Kind::Ps5, RightPaddle2) => "Right Fn",
            (Kind::Switch2Pro, LeftPaddle1) => "GL",
            (Kind::Switch2Pro, RightPaddle1) => "GR",
            // An N64 pad's is a C button, see above.
            (_, Misc2) if nintendo => "C",
            (_, Misc1) if nintendo => "Capture",
            (Kind::GameCube, LeftShoulder) => "ZL",
            // Pressed all the way down
            (Kind::GameCube, Misc3) => "L click",
            (Kind::GameCube, Misc4) => "R click",
            (_, LeftShoulder) if shapes => "L1",
            (_, RightShoulder) if shapes => "R1",
            (_, LeftStick) if shapes => "L3",
            (_, RightStick) if shapes => "R3",
            (_, LeftShoulder) if switch_genesis => "Z",
            (_, RightShoulder) if switch_genesis => "C",
            (_, LeftShoulder) if sideways => "SL",
            (_, RightShoulder) if sideways => "SR",
            (Kind::Ps4, Back) => "Share",
            (Kind::Ps5, Back) => "Create",
            (Kind::Ps4 | Kind::Ps5, Start) => "Options",
            (Kind::WiiNunchuk, LeftShoulder) => "C",
            (Kind::GameCube | Kind::Genesis | Kind::Genesis3 | Kind::Saturn, RightShoulder) => "Z",
            (Kind::Genesis | Kind::Genesis3 | Kind::Saturn, Back) => "Mode",
            (Kind::Xbox, LeftShoulder) => "White",
            (Kind::Xbox, RightShoulder) => "Black",
            (Kind::SwitchPro | Kind::Switch2Pro | Kind::JoyConPair | Kind::Wii | Kind::WiiNunchuk | Kind::WiiClassic | Kind::WiiUPro, Back) => "-",
            (Kind::SwitchPro | Kind::Switch2Pro | Kind::JoyConPair | Kind::Wii | Kind::WiiNunchuk | Kind::WiiClassic | Kind::WiiUPro, Start) => "+",
            (Kind::Xbox | Kind::Xbox360, Back) => "Back",
            (Kind::XboxOne, Back) => "View",
            (Kind::XboxOne, Start) => "Menu",
            (Kind::Xbox360 | Kind::XboxOne, LeftShoulder) => "LB",
            (Kind::Xbox360 | Kind::XboxOne, RightShoulder) => "RB",
            (_, Back) => "Select",
            (_, Start) => "Start",
            (_, Guide) => "Home",
            (_, LeftShoulder) => "L",
            (_, RightShoulder) => "R",
            (_, LeftStick) => "Left stick click",
            (_, RightStick) => "Right stick click",
            (_, DPadUp) => "D-pad up",
            (_, DPadDown) => "D-pad down",
            (_, DPadLeft) => "D-pad left",
            (_, DPadRight) => "D-pad right",
            (_, LeftPaddle1) => "Left paddle",
            (_, RightPaddle1) => "Right paddle",
            (_, LeftPaddle2) => "Lower left paddle",
            (_, RightPaddle2) => "Lower right paddle",
            (_, Touchpad) => "Touchpad",
            _ => "Extra button",
        }
    }

    /// A cross, whatever its adapter makes of it?
    pub fn stick_is_cross(self) -> bool {
        matches!(self.kind, Kind::Nes | Kind::Snes | Kind::Genesis | Kind::Genesis3 | Kind::Saturn | Kind::Wii)
    }

    fn axis_label(self, axis: Axis, negative: bool) -> &'static str {
        const WAYS: [&str; 4] = ["left", "right", "up", "down"];
        let ways = |names: [&'static str; 4]| {
            let vertical = matches!(axis, Axis::LeftY | Axis::RightY);
            debug_assert!(names.iter().zip(WAYS).all(|(n, w)| n.ends_with(w)));
            names[vertical as usize * 2 + !negative as usize]
        };
        let switch_genesis = self.ids == SWITCH_GENESIS;
        match (self.kind, axis) {
            (_, Axis::LeftX | Axis::LeftY) if self.stick_is_cross() => ways(["D-pad left", "D-pad right", "D-pad up", "D-pad down"]),
            (Kind::N64 | Kind::GameCube | Kind::Dreamcast | Kind::WiiNunchuk | Kind::JoyConLeft | Kind::JoyConRight, Axis::LeftX | Axis::LeftY) => {
                ways(["Stick left", "Stick right", "Stick up", "Stick down"])
            }
            (_, Axis::LeftX | Axis::LeftY) => ways(["Left stick left", "Left stick right", "Left stick up", "Left stick down"]),
            (Kind::N64, Axis::RightX | Axis::RightY) => ways(["C left", "C right", "C up", "C down"]),
            (Kind::GameCube, Axis::RightX | Axis::RightY) => ways(["C stick left", "C stick right", "C stick up", "C stick down"]),
            (Kind::Steam, Axis::RightX | Axis::RightY) => ways(["Right trackpad left", "Right trackpad right", "Right trackpad up", "Right trackpad down"]),
            (_, Axis::RightX | Axis::RightY) => ways(["Right stick left", "Right stick right", "Right stick up", "Right stick down"]),
            (Kind::Genesis | Kind::Genesis3, Axis::TriggerRight) if switch_genesis => "Mode",
            (Kind::Genesis | Kind::Genesis3 | Kind::Saturn, Axis::TriggerRight) => "C",
            (Kind::Genesis | Kind::Genesis3 | Kind::Saturn, Axis::TriggerLeft) => "R",
            (Kind::WiiNunchuk, Axis::TriggerLeft) => "Z",
            (Kind::N64, Axis::TriggerLeft) => "Z",
            (Kind::N64, Axis::TriggerRight) if !self.has(Source::Axis(Axis::TriggerLeft, false)) => "Z",
            (Kind::N64, Axis::TriggerRight) if self.has(Source::Button(Button::West)) && !self.has(Source::Button(Button::Misc2)) => "C down",
            (Kind::N64, Axis::TriggerRight) => "ZR",
            (Kind::GameCube | Kind::Dreamcast, Axis::TriggerLeft) => "L",
            (Kind::GameCube | Kind::Dreamcast, Axis::TriggerRight) => "R",
            _ => {
                let names = match self.faces {
                    Faces::Shapes => ["L2", "R2"],
                    _ if matches!(self.kind, Kind::Steam2 | Kind::SteamDeck) || ultimate2(self.ids) == Some(false) => ["L2", "R2"],
                    Faces::Bayx => ["ZL", "ZR"],
                    _ => ["LT", "RT"],
                };
                names[(axis == Axis::TriggerRight) as usize]
            }
        }
    }
}

/// Something that can be pressed on the host's side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Button(Button),
    /// One direction of an axis; negative is left or up.
    Axis(Axis, bool),
    /// Qt's number for it.
    Key(i32),
}

impl Source {
    /// The names are SDL's, as in its mappings.
    pub fn to_text(self) -> String {
        match self {
            Source::Button(b) => b.string(),
            Source::Axis(a, negative) => format!("{}{}", if negative { '-' } else { '+' }, a.string()),
            Source::Key(k) => format!("key {k}"),
        }
    }

    pub fn from_text(text: &str) -> Option<Source> {
        if let Some(key) = text.strip_prefix("key ") {
            return key.parse().ok().map(Source::Key);
        }
        match text.strip_prefix(['-', '+']) {
            Some(axis) => Axis::from_string(axis).map(|a| Source::Axis(a, text.starts_with('-'))),
            None => Button::from_string(text).map(Source::Button),
        }
    }

    /// Not for keys, whose names Qt has.
    pub fn label(self, model: Model) -> &'static str {
        match self {
            Source::Button(b) => model.label(b),
            Source::Axis(a, negative) => model.axis_label(a, negative),
            Source::Key(_) => "Key",
        }
    }
}

/// The emulated pad: libretro's 16 buttons, then left, right, up and down of either stick.
pub const TARGETS: usize = 24;

/// What each target is pressed with; any of several will do.
pub type Layout = [Vec<Source>; TARGETS];

/// Qt has only one number for both, so this is X's for the right one.
pub const RIGHT_SHIFT: i32 = 0xffe2;
const SPECIAL: i32 = 0x0100_0000;
/// What each target usually is on the keyboard: Z A right-Shift Enter, arrows, X S Q W E R D C, then
/// I J K L for the left stick and T F G H for the right one
pub const KEYS: [i32; TARGETS] = [
    0x5a, 0x41, RIGHT_SHIFT, SPECIAL + 4, SPECIAL + 0x13, SPECIAL + 0x15, SPECIAL + 0x12, SPECIAL + 0x14,
    0x58, 0x53, 0x51, 0x57, 0x45, 0x52, 0x44, 0x43, 0x4a, 0x4c, 0x49, 0x4b, 0x46, 0x48, 0x54, 0x47,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Usb,
    Bluetooth,
    /// By radio, to a receiver of its own
    Wireless,
    /// Part of the device that this runs on
    BuiltIn,
    Other,
}

/// `number` is Linux's, see `Gamepad::bus`. `ids` are the real gamepad's, also through Steam, which
/// hides the rest.
fn bus_of(number: u16, ids: (u16, u16), is_fixed: bool) -> Bus {
    match (ids, number) {
        // The new Steam Controller through its puck, or through the receiver in a Steam Machine
        ((0x28de, 0x1304 | 0x1305), _) => Bus::Wireless,
        ((0x28de, 0x1303), _) => Bus::Bluetooth,
        // Xbox 360 gamepads through Microsoft's receiver and copies of it
        ((0x045e, 0x0291 | 0x02a1 | 0x02a9 | 0x0719), _) => Bus::Wireless,
        (crate::touchpad::IDS, _) => Bus::BuiltIn,
        // Steam Deck, ROG Ally, Legion Go, MSI Claw
        ((0x28de, 0x1205) | (0x0b05, 0x1abe | 0x1b4c) | (0x17ef, 0x6182..=0x6185) | (0x0db0, 0x1901..=0x1903), _) => Bus::BuiltIn,
        (_, 5) => Bus::Bluetooth,
        _ if is_fixed => Bus::BuiltIn,
        (_, 3) => Bus::Usb,
        // Some handhelds' are not on USB.
        _ => Bus::Other,
    }
}

/// How the gamepad that Steam has a copy of is connected (Linux's number), and its address on
/// Bluetooth: the copy itself claims to be on USB. `devices`: /proc/bus/input/devices. `handle`:
/// Steam's number for it, which ends in the address if the gamepad has one. None: it cannot be told.
fn behind_steam(devices: &str, ids: (u16, u16), handle: u64) -> Option<(u16, String)> {
    let hex = |line: &str, key: &str| line.split_whitespace().find_map(|w| w.strip_prefix(key)).and_then(|v| u16::from_str_radix(v, 16).ok());
    let mut found: Vec<(u16, String)> = devices.split("\n\n").filter_map(|device| {
        let line = device.lines().find(|l| l.starts_with("I:"))?;
        let unique = device.lines().find_map(|l| l.strip_prefix("U: Uniq=")).unwrap_or_default().trim();
        ((hex(line, "Vendor=")?, hex(line, "Product=")?) == ids).then_some((hex(line, "Bus=")?, unique.to_uppercase()))
    }).collect();
    // One gamepad can be several devices.
    found.sort();
    found.dedup();
    let address = |unique: &str| (unique.len() == 17).then(|| u64::from_str_radix(&unique.replace(':', ""), 16).ok()).flatten();
    if let Some(at) = found.iter().position(|f| address(&f.1).is_some_and(|a| a == handle & 0xffff_ffff_ffff)) {
        return Some(found.swap_remove(at));
    }
    let bus = found.first()?.0;
    let one = found.len() == 1;
    found.iter().all(|f| f.0 == bus).then(|| (bus, if one { found.swap_remove(0).1 } else { String::new() }))
}

/// On Android, how a gamepad is connected (Linux's number), and whether it is part of the device,
/// going by what Linux says of it: Android tells SDL only whether it is external, and SDL takes an
/// external one that is not among the USB devices that apps can see to be on Bluetooth. So are
/// handhelds' own controls, which their system makes, claiming to be on USB. `devices`:
/// /proc/bus/input/devices. `sys`: /sys. None: it is not there.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn from_linux(devices: &str, ids: (u16, u16), name: &str, sys: &Path) -> Option<(u16, bool)> {
    let hex = |line: &str, key: &str| line.split_whitespace().find_map(|w| w.strip_prefix(key)).and_then(|v| u16::from_str_radix(v, 16).ok());
    let found: Vec<(u16, &str, &str)> = devices.split("\n\n").filter_map(|device| {
        let line = device.lines().find(|l| l.starts_with("I:"))?;
        let field = |key: &str| device.lines().find_map(|l| l.strip_prefix(key)).unwrap_or_default().trim().trim_matches('"');
        ((hex(line, "Vendor=")?, hex(line, "Product=")?) == ids).then(|| (hex(line, "Bus="), field("N: Name="), field("S: Sysfs=")))
            .and_then(|(bus, name, place)| Some((bus?, name, place)))
    }).collect();
    let named: Vec<_> = found.iter().filter(|f| f.1 == name).collect();
    let &&(bus, _, place) = if named.is_empty() { found.iter().collect::<Vec<_>>() } else { named }.first()?;
    // Made by the system, and not for something on Bluetooth (which comes through uhid, elsewhere)
    let made = place.starts_with("/devices/virtual/input/") && bus != 5;
    let joined = sys.join(place.trim_start_matches('/'));
    let fixed = joined.ancestors().find_map(|d| std::fs::read_to_string(d.join("removable")).ok()).is_some_and(|k| k.trim() == "fixed");
    Some((bus, made || fixed))
}

/// Steam says of the new Steam Controller that it is the one on a cable, however it is connected. Its
/// number as it really is, going by what is there.
fn unmasked(devices: &str, ids: (u16, u16)) -> (u16, u16) {
    let there = |product: &u16| devices.contains(&format!("Vendor=28de Product={product:04x}"));
    match ids {
        (0x28de, 0x1302) => (0x28de, [0x1302, 0x1303, 0x1304, 0x1305].into_iter().find(there).unwrap_or(0x1302)),
        ids => ids,
    }
}

/// A connected gamepad, or the keyboard.
#[derive(Clone, Debug, PartialEq)]
pub struct Host {
    pub id: u32,
    pub model: Model,
    pub name: String,
    pub bus: Bus,
    /// It comes through Steam Input.
    pub steams: bool,
    /// Its address on Bluetooth, else its maker's and its product's number.
    pub address: String,
}

pub const KEYBOARD: u32 = u32::MAX;

impl Host {
    pub fn keyboard() -> Host {
        Host { id: KEYBOARD, model: Kind::Keyboard.into(), name: "Keyboard".into(), bus: Bus::Other, steams: false, address: String::new() }
    }

    /// Is it this one, plugged in again?
    pub fn same_device(&self, other: &Host) -> bool {
        let same = self.model.kind == other.model.kind || self.model.ids != (0, 0) && self.model.ids == other.model.ids;
        same && self.address == other.address
    }

    fn of(pad: &Gamepad) -> Host {
        let (ids, name) = (pad.ids(), pad.name());
        if ids == crate::touchpad::WEB_IDS {
            let mut has = 0;
            Button::ALL.iter().filter(|b| pad.has_button(**b)).for_each(|b| has |= bit(Source::Button(*b)));
            Axis::ALL.iter().filter(|a| pad.has_axis(**a)).for_each(|a| has |= bit(Source::Axis(*a, false)));
            // It is called what tells it from others.
            let model = Model { has, ids, ..Kind::Touch.into() };
            return Host { id: pad.id, model, bus: Bus::Other, steams: false, name: model.name("").unwrap_or_default().into(), address: pad.own_name() };
        }
        let handle = pad.steam_handle();
        let devices = if handle != 0 { std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default() } else { String::new() };
        let real_ids = unmasked(&devices, ids);
        let real = (handle != 0).then(|| behind_steam(&devices, real_ids, handle)).flatten();
        let (number, serial) = real.unwrap_or_else(|| (pad.bus(), pad.serial()));
        #[cfg(target_os = "android")]
        let (number, is_fixed) = from_linux(&std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default(), ids, &name, Path::new("/sys"))
            .unwrap_or((number, pad.is_fixed));
        #[cfg(not(target_os = "android"))]
        let is_fixed = pad.is_fixed;
        let bus = bus_of(number, real_ids, is_fixed);
        let mut has = 0;
        Button::ALL.iter().filter(|b| pad.has_button(**b)).for_each(|b| has |= bit(Source::Button(*b)));
        Axis::ALL.iter().filter(|a| pad.has_axis(**a)).for_each(|a| has |= bit(Source::Axis(*a, false)));
        let model = Model::of(&Facts {
            sdl: pad.kind(), described_as: &pad.described_as(), labels: (pad.label(Button::South), pad.label(Button::East)), ids, name: &name, has, by_hid: pad.by_hid(),
        });
        // Steam's number for it ends in the address, also if nothing else tells it.
        let address = if serial.is_empty() { format!("{:012x}", handle & 0xffff_ffff_ffff) } else { serial.clone() };
        let numbers = if ids.0 != 0 && ids != crate::touchpad::IDS { format!("{:04X}:{:04X}", ids.0, ids.1) } else { String::new() };
        Host {
            id: pad.id, model, bus, steams: pad.is_steams(), name: model.name(&address).map_or(name, String::from),
            address: if bus == Bus::Bluetooth && !serial.is_empty() { serial.replace('-', ":").to_uppercase() } else { numbers },
        }
    }
}

/// Which of these gamepads are there twice, as Steam has a copy of them: the real ones. Steam tells
/// games to ignore those, but not all that it knows. `pads`: id, numbers of maker and product, and
/// whether it is Steam's.
fn doubled(pads: &[(u32, (u16, u16), bool)]) -> Vec<u32> {
    let mut copies: Vec<(u16, u16)> = pads.iter().filter(|p| p.2 && p.1 != (0, 0)).map(|p| p.1).collect();
    pads.iter().filter(|p| !p.2).filter_map(|p| {
        // One copy stands for one gamepad.
        copies.swap_remove(copies.iter().position(|c| *c == p.1)?);
        Some(p.0)
    }).collect()
}

/// How far a stick or trigger has to go to count as pressed.
const PRESSED: i16 = 0x4000;
/// The same for a stick that is used as a button, in percent: more, as it is easily pushed a bit to the
/// side. Not for a D-pad's directions, two of which could then not be held at once.
static DEAD_ZONE: AtomicU32 = AtomicU32::new(DEAD_ZONE_AT_FIRST);
pub const DEAD_ZONE_AT_FIRST: u32 = 75;

pub fn set_dead_zone(percent: u32) {
    DEAD_ZONE.store(percent.min(99), Relaxed);
}

/// In percent
pub fn dead_zone() -> u32 {
    DEAD_ZONE.load(Relaxed)
}

/// See `Pads::hush`.
const QUIET: Duration = Duration::from_millis(300);

/// Someone playing. Several can work the same pad.
#[derive(Clone, Debug)]
pub struct Player {
    pub host: Host,
    pub port: usize,
    pub layout: Layout,
    /// The emulated thing is aimed, like a light gun or a mouse; a stick does that.
    pub aims: bool,
    /// It has a knob, like a paddle. Going round with a stick turns it.
    pub turns: bool,
    /// What is the right stick to the core are buttons on the emulated pad: an N64's C buttons.
    pub c_buttons: bool,
}

impl Player {
    /// How far a target is pressed on this gamepad, from 0
    fn pressure(&self, target: usize, strength: impl Fn(Source) -> i16) -> i16 {
        let button = matches!(target, 0..=3 | 8..=15) || self.c_buttons && target >= 20;
        self.layout[target].iter().map(|s| match (strength(*s), s) {
            (far, _) if !button => far,
            (far, Source::Axis(Axis::LeftX | Axis::LeftY | Axis::RightX | Axis::RightY, _)) => if far as u32 * 100 > DEAD_ZONE.load(Relaxed) * i16::MAX as u32 { i16::MAX } else { 0 },
            (far, _) => if far > PRESSED { i16::MAX } else { 0 },
        }).max().unwrap_or(0)
    }

    /// The same without making an on or off of it: a stick or trigger that works a trigger does so by degrees.
    fn depth(&self, target: usize, strength: impl Fn(Source) -> i16) -> i16 {
        self.layout[target].iter().map(|s| strength(*s)).max().unwrap_or(0)
    }
}

/// What a player holds, for showing it
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    pub targets: Vec<usize>,
    /// Where the emulated sticks are, from -1 to 1, down being positive
    pub sticks: [(f32, f32); 2],
    /// How far L2 and R2 are pressed, from 0 to 1
    pub triggers: [f32; 2],
    /// A knob is turned.
    pub turning: bool,
}

impl Held {
    /// `depth`: how far a target is pressed, from 0
    fn of(targets: Vec<usize>, depth: impl Fn(usize) -> i16, turning: bool) -> Held {
        let part = |target| depth(target) as f32 / 32767.0;
        let stick = |first| (part(first + 1) - part(first), part(first + 3) - part(first + 2));
        Held { targets, sticks: [stick(16), stick(20)], triggers: [part(12), part(13)], turning }
    }
}

/// How far a stick has to be pushed to turn a knob
const RIM: f32 = 0.25;
/// What a whole turn of the stick does, where all of the knob's way is 2: that is 270 degrees.
const TURN: f32 = 2.0 * 360.0 / 270.0;
/// The same for each frame that a button for turning is held
const STEP: f32 = 0.016;

/// How a knob is turned, from -1 to 1, and where the stick was that turns it
#[derive(Clone, Copy, Debug, Default)]
struct Knob {
    at: f32,
    stick: Option<(usize, f32)>,
}

impl Knob {
    /// `sticks`: where they are, down being positive. `buttons`: -1, 0 or 1
    fn turn(&mut self, sticks: [(i16, i16); 2], buttons: f32) -> i16 {
        let far = |s: (i16, i16)| (s.0 as f32).hypot(s.1 as f32) / 32767.0;
        // The one that turns it already goes on doing so.
        let first = self.stick.map_or(0, |s| s.0);
        let stick = [first, 1 - first].into_iter().find(|s| far(sticks[*s]) > RIM);
        let now = stick.map(|s| (s, (sticks[s].1 as f32).atan2(sticks[s].0 as f32) / std::f32::consts::TAU));
        if let (Some((before, from)), Some((stick, to))) = (self.stick, now) {
            if before == stick {
                // The short way round
                let turned = to - from;
                self.at += (turned - turned.round()) * TURN;
            }
        }
        self.stick = now;
        self.at = (self.at + buttons * STEP).clamp(-1.0, 1.0);
        (self.at * 32767.0) as i16
    }
}

pub struct Pads {
    sdl: Sdl,
    connected: Vec<(Host, Gamepad)>,
    /// Axis directions held at the moment, to notice new ones.
    held: Vec<(u32, Axis, bool)>,
    /// Those whose gamepad was unplugged stay, and get it back when it returns.
    pub players: Vec<Player>,
    /// Where each player aims, from -1 to 1.
    aims: Vec<(f32, f32)>,
    knobs: Vec<Knob>,
    /// Which gamepad holds Select and Start, and since when
    holding: Option<(u32, Instant)>,
    /// When a player's gamepad was unplugged, until `lost` is asked
    lost: Option<Instant>,
    /// Who still counts while a menu comes up, and since when that is seen: see `hush`
    quiet: Option<(Option<u32>, Option<Instant>)>,
    /// What does nothing until it is released
    ignored: Vec<(u32, Source)>,
}

impl Pads {
    pub fn new(sdl: &Sdl) -> Pads {
        Pads { sdl: sdl.clone(), connected: Vec::new(), held: Vec::new(), players: Vec::new(), aims: Vec::new(), knobs: Vec::new(), holding: None, lost: None, quiet: None, ignored: Vec::new() }
    }

    /// Those that Steam has a copy of. It may say so only a while after a gamepad is plugged in.
    fn hidden(&self) -> Vec<u32> {
        doubled(&self.connected.iter().map(|(h, pad)| (h.id, pad.ids(), pad.is_steams())).collect::<Vec<_>>())
    }

    /// Gives a player whose gamepad is gone this one, if it is the same.
    fn give_back(&mut self, host: &Host) {
        let hidden = self.hidden();
        let gone = |p: &Player| p.host.id != KEYBOARD && (hidden.contains(&p.host.id) || !self.connected.iter().any(|c| c.0.id == p.host.id));
        if let Some(at) = self.players.iter().position(|p| gone(p) && p.host.same_device(host)) {
            self.players[at].host = host.clone();
        }
    }

    /// Follows gamepads being plugged in (also those there from the start) and out. Returns what
    /// was newly pressed on one.
    pub fn event(&mut self, event: &Event) -> Option<(u32, Source)> {
        let new = self.follow(event).filter(|p| !self.hidden().contains(&p.0))?;
        // To be pressed anew, what is ignored was released.
        self.ignored.retain(|i| *i != new);
        if self.is_quiet(new.0) {
            self.ignored.push(new);
            return None;
        }
        Some(new)
    }

    /// A menu comes up over a game, in which others may be pressing something. What is held now does nothing until it is
    /// released, and for a moment nothing does, except at the gamepad that wanted the menu. `begin_quiet` begins that moment.
    pub fn hush(&mut self, but: Option<u32>) {
        self.quiet = Some((but, None));
        self.ignored = self.connected.iter().flat_map(|(h, pad)| {
            let axes = Axis::ALL.iter().flat_map(|a| [Source::Axis(*a, false), Source::Axis(*a, true)]);
            Button::ALL.iter().map(|b| Source::Button(*b)).chain(axes).filter(|s| strength(pad, *s) > PRESSED).map(|s| (h.id, s))
        }).collect();
    }

    /// The menu is there to be seen.
    pub fn begin_quiet(&mut self) {
        if let Some((_, since @ None)) = &mut self.quiet {
            *since = Some(Instant::now());
        }
    }

    pub fn is_quiet(&self, id: u32) -> bool {
        self.quiet.is_some_and(|(but, since)| but != Some(id) && since.is_none_or(|s| s.elapsed() < QUIET))
    }

    /// Was that L4 or R4 while the other is held?
    pub fn grips(&self, id: u32, pressed: Source) -> bool {
        let pair = [Button::LeftPaddle1, Button::RightPaddle1].map(Source::Button);
        pair.contains(&pressed) && pair.iter().all(|b| self.is_down(id, *b))
    }

    /// Who has held Select and Start, see `wants_menu`
    pub fn holder(&self) -> Option<u32> {
        self.holding.map(|h| h.0)
    }

    fn open(&self, which: u32) -> Option<(Host, Gamepad)> {
        let pad = Gamepad::open(&self.sdl, which).map_err(|e| eprintln!("cannot use a gamepad: {e}")).ok()?;
        if old_xbox(pad.ids()) && !pad.has_button(Button::LeftShoulder) {
            pad.describe(OLD_XBOX);
        }
        #[allow(unused_mut)]
        let mut host = Host::of(&pad);
        #[cfg(feature = "fake-pads")]
        crate::fakepads::pretend(&mut host, &pad.name());
        Some((host, pad))
    }

    fn follow(&mut self, event: &Event) -> Option<(u32, Source)> {
        match *event {
            Event::Added(which) => {
                let (host, pad) = self.open(which)?;
                if self.connected.iter().any(|c| c.0.id == host.id) {
                    return None;
                }
                self.connected.push((host.clone(), pad));
                if !self.hidden().contains(&host.id) {
                    self.give_back(&host);
                }
                None
            }
            Event::Renamed(which) => {
                let at = self.connected.iter().position(|c| c.0.id == which)?;
                // SDL remembers the type, and with it the letters on the buttons, from when it was opened.
                drop(self.connected.remove(at));
                self.held.retain(|h| h.0 != which);
                let (host, pad) = self.open(which)?;
                self.players.iter_mut().filter(|p| p.host.id == which).for_each(|p| p.host = host.clone());
                self.connected.insert(at, (host.clone(), pad));
                if !self.players.iter().any(|p| p.host.id == which) && !self.hidden().contains(&which) {
                    self.give_back(&host);
                }
                None
            }
            Event::Removed(which) => {
                if self.players.iter().any(|p| p.host.id == which) {
                    self.lost = Some(Instant::now());
                }
                let before = self.hidden();
                self.connected.retain(|c| c.0.id != which);
                // Without Steam's copy, the real one is back.
                let after = self.hidden();
                for id in before.into_iter().filter(|id| !after.contains(id)) {
                    if let Some(host) = self.host(id) {
                        self.give_back(&host);
                    }
                }
                self.held.retain(|h| h.0 != which);
                None
            }
            Event::Button(which, button) => {
                self.unfold(which, Source::Button(button));
                Some((which, Source::Button(button)))
            }
            Event::Axis(which, axis, value) => {
                let direction = (which, axis, value < 0);
                self.held.retain(|h| (h.0, h.1) != (which, axis) || (h.2 == direction.2 && value.saturating_abs() > PRESSED / 2));
                if value.saturating_abs() > PRESSED && !self.held.contains(&direction) {
                    self.held.push(direction);
                    self.unfold(which, Source::Axis(axis, value < 0));
                    return Some((which, Source::Axis(axis, value < 0)));
                }
                None
            }
            Event::Quit => None,
        }
    }

    /// Nintendo's Mega Drive pads with three and with six buttons say the same of themselves, until
    /// one of the additional ones is pressed.
    fn unfold(&mut self, which: u32, source: Source) {
        if let Some((host, _)) = self.connected.iter_mut().find(|c| c.0.id == which) {
            if host.model.kind == Kind::Genesis3 && host.model.ids == SWITCH_GENESIS && !host.model.has(source) && bit(source) & SIX != 0 {
                host.model = Model { kind: Kind::Genesis, has: host.model.has | SIX, ..host.model };
            }
        }
    }

    /// The keyboard comes last.
    pub fn hosts(&self) -> Vec<Host> {
        let hidden = self.hidden();
        self.connected.iter().map(|c| c.0.clone()).filter(|h| !hidden.contains(&h.id)).chain([Host::keyboard()]).collect()
    }

    pub fn host(&self, id: u32) -> Option<Host> {
        self.hosts().into_iter().find(|h| h.id == id)
    }

    /// `keys`: the keyboard player's targets that are held, as bits.
    pub fn read(&mut self, keys: u32) -> Input {
        let connected = &self.connected;
        self.ignored.retain(|(id, source)| connected.iter().any(|(h, pad)| h.id == *id && strength(pad, *source) > PRESSED));
        let mut input = Input::default();
        self.aims.resize(self.players.len(), (0.0, 0.0));
        self.knobs.resize(self.players.len(), Knob::default());
        for ((player, aim), knob) in self.players.iter().zip(&mut self.aims).zip(&mut self.knobs) {
            if player.host.id == KEYBOARD {
                apply(&mut input, player.port, |target| if keys >> target & 1 == 1 { i16::MAX } else { 0 });
                if player.turns {
                    turn_knob(&mut input, player.port, knob, Default::default());
                }
                continue;
            }
            let Some((_, pad)) = self.connected.iter().find(|c| c.0.id == player.host.id) else { continue };
            // On a pad without a stick, ours moves its cross.
            let idle = !player.layout.iter().flatten().any(|s| matches!(s, Source::Axis(Axis::LeftX | Axis::LeftY, _)));
            if idle && !player.aims && !player.turns {
                let (x, y) = (pad.axis(Axis::LeftX), pad.axis(Axis::LeftY));
                apply(&mut input, player.port, |target| match target {
                    4 => y.min(0).saturating_neg(),
                    5 => y.max(0),
                    6 => x.min(0).saturating_neg(),
                    7 => x.max(0),
                    _ => 0,
                });
            }
            apply(&mut input, player.port, |target| player.pressure(target, |s| strength(pad, s)));
            for (i, trigger) in input.triggers[player.port].iter_mut().enumerate() {
                *trigger = player.depth(12 + i, |s| strength(pad, s)).max(*trigger);
            }
            if player.aims {
                move_aim(&mut input, player.port, aim);
            }
            if player.turns {
                let sticks = [(Axis::LeftX, Axis::LeftY), (Axis::RightX, Axis::RightY)].map(|(x, y)| (pad.axis(x), pad.axis(y)));
                turn_knob(&mut input, player.port, knob, sticks);
            }
        }
        input
    }

    /// Where the left sticks of those who play are
    pub fn left_sticks(&self) -> Vec<(i16, i16)> {
        let plays = |h: &Host| self.players.iter().any(|p| p.host.id == h.id);
        self.connected.iter().filter(|c| plays(&c.0)).map(|(_, pad)| (pad.axis(Axis::LeftX), pad.axis(Axis::LeftY))).collect()
    }

    /// Where all gamepads together push, with d-pads and either stick: to the right and down, up to 1
    pub fn push(&self) -> (f32, f32) {
        /// A stick that is let go is not quite in the middle.
        const SLACK: f32 = 0.2;
        let hidden = self.hidden();
        let mut most = (0.0, 0.0);
        for (host, pad) in self.connected.iter().filter(|c| !hidden.contains(&c.0.id)) {
            let ways = crate::mappings::ui(host.model).ways;
            let far = |way: usize| ways[way].iter().filter(|s| !self.ignored.contains(&(host.id, **s))).map(|s| strength(pad, *s)).max().unwrap_or(0) as f32 / i16::MAX as f32;
            let stick = |axis| pad.axis(axis) as f32 / i16::MAX as f32;
            for (x, y) in [(far(3) - far(2), far(1) - far(0)), (stick(Axis::RightX), stick(Axis::RightY))] {
                let length = x.hypot(y);
                let part = ((length - SLACK) / (1.0 - SLACK)).clamp(0.0, 1.0) / length.max(SLACK);
                if length * part > f32::hypot(most.0, most.1) {
                    most = (x * part, y * part);
                }
            }
        }
        most
    }

    /// Is any button of any gamepad down?
    pub fn any_button(&self) -> bool {
        self.connected.iter().any(|(_, pad)| {
            use Button::*;
            [South, East, West, North, Back, Start, LeftShoulder, RightShoulder, DPadUp, DPadDown, DPadLeft, DPadRight].into_iter().any(|b| pad.button(b))
        })
    }

    /// Has a gamepad had Select (or what stands in for it) and Start down for long enough? To be
    /// called all the time.
    pub fn wants_menu(&mut self, hold: Duration) -> bool {
        let holds = |id: &u32| {
            let alt = self.connected.iter().find(|c| c.0.id == *id).and_then(|c| {
                let alt = mappings::ui(c.0.model).alt;
                let select = Source::Button(Button::Back);
                if alt.contains(&select) { Some(select) } else { alt.first().copied() }
            });
            self.is_down(*id, Source::Button(Button::Start)) && alt.is_some_and(|a| self.is_down(*id, a))
        };
        let since = self.holding.filter(|h| holds(&h.0));
        self.holding = since.or_else(|| self.connected.iter().map(|c| c.0.id).find(|id| holds(id)).map(|id| (id, Instant::now())));
        self.holding.is_some_and(|h| h.1.elapsed() >= hold)
    }

    /// `keys`: the keyboard's
    pub fn held_by(&self, player: &Player, keys: u32) -> Held {
        if player.host.id == KEYBOARD {
            let down = |t: usize| keys >> t & 1 == 1;
            return Held::of((0..TARGETS).filter(|t| down(*t)).collect(), |t| if down(t) { i16::MAX } else { 0 }, false);
        }
        let Some((_, pad)) = self.connected.iter().find(|c| c.0.id == player.host.id) else { return Default::default() };
        // As in `read`
        let idle = !player.layout.iter().flatten().any(|s| matches!(s, Source::Axis(Axis::LeftX | Axis::LeftY, _))) && !player.aims && !player.turns;
        let ours = [Source::Axis(Axis::LeftY, true), Source::Axis(Axis::LeftY, false), Source::Axis(Axis::LeftX, true), Source::Axis(Axis::LeftX, false)];
        let pressed = (0..TARGETS).filter(|t| {
            let own = player.pressure(*t, |s| strength(pad, s));
            let stick = if idle && (4..8).contains(t) { strength(pad, ours[t - 4]) } else { 0 };
            own.max(stick) > PRESSED
        }).collect();
        let far = |x, y| (pad.axis(x) as f32).hypot(pad.axis(y) as f32) / 32767.0 > RIM;
        let turning = player.turns && (far(Axis::LeftX, Axis::LeftY) || far(Axis::RightX, Axis::RightY));
        Held::of(pressed, |t| player.depth(t, |s| strength(pad, s)), turning)
    }

    /// How many of the players' gamepads are there and how many are not, once after one was unplugged.
    /// A moment later, as Steam may replace its copies.
    pub fn lost(&mut self) -> Option<(usize, usize)> {
        self.lost.take_if(|t| t.elapsed() > Duration::from_millis(300))?;
        let there = |p: &&Player| self.connected.iter().any(|c| c.0.id == p.host.id);
        let (left, gone): (Vec<&Player>, Vec<&Player>) = self.players.iter().filter(|p| p.host.id != KEYBOARD).partition(there);
        Some((left.len(), gone.len()))
    }

    pub fn is_down(&self, id: u32, source: Source) -> bool {
        !self.ignored.contains(&(id, source)) && self.connected.iter().any(|(h, pad)| h.id == id && strength(pad, source) > PRESSED)
    }
}

/// How far something is pressed, from 0.
fn strength(pad: &Gamepad, source: Source) -> i16 {
    match source {
        Source::Button(b) if pad.button(b) => i16::MAX,
        Source::Axis(a, false) => pad.axis(a).max(0),
        Source::Axis(a, true) => pad.axis(a).min(0).saturating_neg(),
        _ => 0,
    }
}

/// `strength`: how far a target is pressed, from 0.
fn apply(input: &mut Input, port: usize, strength: impl Fn(usize) -> i16) {
    for button in 0..16 {
        input.buttons[port] |= ((strength(button) > PRESSED) as u16) << button;
    }
    for axis in 0..4 {
        let value = strength(17 + axis * 2) - strength(16 + axis * 2);
        // Of several who share this pad, whoever pushes hardest
        if value.saturating_abs() > input.sticks[port][axis].saturating_abs() {
            input.sticks[port][axis] = value;
        }
    }
}

/// The core gets the knob's position as that of its left stick. It would turn it by itself with these
/// buttons, too, and then not know where it is.
fn turn_knob(input: &mut Input, port: usize, knob: &mut Knob, sticks: [(i16, i16); 2]) {
    let held = |button: u16| (input.buttons[port] >> button & 1) as f32;
    let at = knob.turn(sticks, held(7) - held(6));
    input.buttons[port] &= !(1 << 6 | 1 << 7);
    input.sticks[port] = [at, 0, 0, 0];
}

/// The emulated left stick moves what is aimed, across the picture in about a second.
fn move_aim(input: &mut Input, port: usize, aim: &mut (f32, f32)) {
    let step = |axis: usize| {
        let v = input.sticks[port][axis] as f32 / 32767.0;
        if v.abs() < 0.15 { 0.0 } else { v * v.abs() * 0.035 }
    };
    let (dx, dy) = (step(0), step(1));
    *aim = ((aim.0 + dx).clamp(-1.0, 1.0), (aim.1 + dy).clamp(-1.0, 1.0));
    let point = &mut input.points[port];
    point.at = Some(((aim.0 * 32767.0) as i16, (aim.1 * 32767.0) as i16));
    point.moved = ((dx * 300.0) as i16, (dy * 300.0) as i16);
    point.left = input.buttons[port] & 1 != 0;
    point.right = input.buttons[port] >> 8 & 1 != 0;
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// As on a Steam Machine
    #[test]
    fn real_connections() {
        let device = |bus: &str, ids: (&str, &str), unique: &str| format!("I: Bus={bus} Vendor={} Product={} Version=8001\nN: Name=\"Pad\"\nU: Uniq={unique}\nH: Handlers=js3 \n\n", ids.0, ids.1);
        let (switch, ids) = (("057e", "2009"), (0x057e, 0x2009));
        let (near, far) = (device("0005", switch, "04:03:d6:00:00:af"), device("0003", switch, "04:03:d6:00:00:01"));
        let copy = device("0003", ("28de", "11ff"), "");
        // Its motion sensor is another device.
        assert_eq!(behind_steam(&format!("{near}{near}{copy}"), ids, 1), Some((5, "04:03:D6:00:00:AF".into())));
        let both = format!("{near}{copy}{far}");
        assert_eq!(behind_steam(&both, ids, 0x000a_0403_d600_00af).unwrap().0, 5);
        assert_eq!(behind_steam(&both, ids, 0x000a_0403_d600_0001).unwrap().0, 3);
        assert_eq!((behind_steam(&both, ids, 7), behind_steam(&copy, ids, 7)), (None, None));
        assert_eq!(bus_of(3, (0x045e, 0x02a1), false), Bus::Wireless);
        // Steam's word for a Steam Controller, whatever it is connected through
        let there = |product: &str| format!("I: Bus=0003 Vendor=28de Product={product} Version=0111\n");
        assert_eq!(unmasked(&(there("1305") + &there("1304")), (0x28de, 0x1302)), (0x28de, 0x1304));
        assert_eq!([there("1302") + &there("1304"), there("11ff")].map(|d| unmasked(&d, (0x28de, 0x1302)).1), [0x1302; 2]);
        assert_eq!(unmasked(&there("1304"), (0x045e, 0x02a1)), (0x045e, 0x02a1));
    }

    #[test]
    fn steams_copies() {
        let (eight, xbox) = ((0x2dc8, 0x310b), (0x045e, 0x028e));
        // As on a Steam Machine: Steam's of its own controller, which is hidden already, and an 8BitDo
        assert_eq!(doubled(&[(1, (0x28de, 0x1302), true), (2, eight, false), (3, eight, true)]), [2]);
        assert_eq!(doubled(&[(1, eight, true), (2, eight, false), (3, eight, false), (4, xbox, false)]), [2], "Steam has only one of the two");
        assert!(doubled(&[(1, eight, false), (2, eight, false), (3, (0, 0), true), (4, (0, 0), false)]).is_empty());
    }

    /// By SDL's names for what is on it
    pub fn model_with(kind: Kind, has: &str) -> Model {
        let has = has.split(' ').map(|name| {
            bit(Button::from_string(name).map(Source::Button).or_else(|| Axis::from_string(name).map(|a| Source::Axis(a, false))).unwrap())
        });
        Model { has: has.fold(0, |all, one| all | one), ..kind.into() }
    }

    #[test]
    fn models() {
        let ab = (ButtonLabel::A, ButtonLabel::B);
        let ba = (ButtonLabel::B, ButtonLabel::A);
        let everything = u32::MAX;
        let model = |sdl, labels, ids, name: &str| Model::of(&Facts { sdl, described_as: "", labels, ids, name, has: everything, by_hid: false });
        let both = |m: Model| (m.kind, m.faces);
        let usual = |k: Kind| (k, k.usual_faces());
        assert_eq!(both(model(GamepadType::N64, ab, (0x057e, 0x2019), "")), usual(Kind::N64));
        assert_eq!(both(model(GamepadType::PS4, (ButtonLabel::CROSS, ButtonLabel::CIRCLE), (0, 0), "")), usual(Kind::Ps4));
        assert_eq!(both(model(GamepadType::GAMECUBE, (ButtonLabel::A, ButtonLabel::X), (0, 0), "")), usual(Kind::GameCube));
        // Ours: the Deck, and by their names those that SDL does not know
        assert_eq!(model(GamepadType::STEAM, ab, (0x28de, 0x1205), "").kind, Kind::SteamDeck);
        // Two Steam Controllers, two Switches, and two 8BitDos that are nobody else's
        let (old, new) = (model(GamepadType::STEAM, ab, (0x28de, 0x1102), ""), model(GamepadType::STEAM, ab, (0x28de, 0x1302), ""));
        assert_eq!((old.kind, old.label(Button::Back), old.label(Button::LeftPaddle1)), (Kind::Steam, "Back", "LG"));
        assert_eq!((new.kind, new.label(Button::Back), new.label(Button::LeftPaddle2), new.axis_label(Axis::TriggerLeft, false)), (Kind::Steam2, "View", "L5", "L2"));
        let two = model(GamepadType::NINTENDO_SWITCH_PRO, ba, (0x057e, 0x2069), "");
        assert_eq!((two.kind, two.label(Button::Misc2), two.label(Button::RightPaddle1), two.label(Button::Misc1)), (Kind::Switch2Pro, "C", "GR", "Capture"));
        let (xbox, nintendo) = (model(GamepadType::STANDARD, ab, (0x2dc8, 0x6012), ""), model(GamepadType::NINTENDO_SWITCH_PRO, ba, (0x2dc8, 0x6011), ""));
        assert_eq!([xbox, nintendo].map(|m| (m.kind, m.label(Button::South), m.label(Button::LeftShoulder), m.axis_label(Axis::TriggerRight, false))), [(Kind::Standard, "A", "LB", "RT"), (Kind::Standard, "B", "L1", "R2")]);
        assert_eq!([Button::LeftPaddle1, Button::RightPaddle1, Button::LeftPaddle2, Button::RightPaddle2, Button::Back].map(|b| xbox.label(b)), ["L4", "R4", "PL", "PR", "-"]);
        for (name, kind) in [
            ("Cheap USB SNES Controller", Kind::Snes), ("Nintendo 64 adapter", Kind::N64), ("Business Gamepad", Kind::Standard), ("Wii U Pro Controller", Kind::WiiUPro),
            ("Sega Dreamcast pad", Kind::Dreamcast), ("Retro Fighters Brawler64 Pro", Kind::N64), ("PlayStation 2 to USB", Kind::Ps2), ("Playstation Controller", Kind::Ps1),
        ] {
            assert_eq!(both(model(GamepadType::STANDARD, ab, (0, 0), name)), usual(kind), "{name}");
        }
        assert_eq!(model(GamepadType::XBOX360, ab, (0, 0), "NES-like pad").kind, Kind::Xbox360);
        assert_eq!(model(GamepadType::STANDARD, ab, (0x045e, 0x0289), "Microsoft X-Box pad v2 (US)").kind, Kind::Xbox);
        // An adapter for a Super Nintendo pad has no triggers, whatever it says.
        let snes = model(GamepadType::STANDARD, ab, (0, 0), "SNES");
        assert!(snes.has(Source::Button(Button::LeftShoulder)) && !snes.has(Source::Axis(Axis::TriggerLeft, false)));
        // 8BitDo's have Nintendo's letters on them.
        let micro = model(GamepadType::STANDARD, ba, (0x2dc8, 0x9020), "8BitDo Micro gamepad");
        assert_eq!((micro.label(Button::Back), micro.label(Button::Start), micro.name(""), micro.picture().0), ("-", "+", Some("8BitDo Micro"), "8bitdomicro"));
        let switch = Model::from(Kind::SwitchPro);
        assert_eq!(["E4:17:D8:30:6B:58", "e4-17-d8-30-6b-58", "e417d8306b58", "04:03:D6:C6:96:AF", ""].map(|a| switch.name(a) == Some("Switch Pro (8BitDo)")), [true, true, true, false, false]);
        assert_eq!(Model::from(Kind::Ps4).name("E4:17:D8:30:6B:58"), Some("DualShock 4"));
        let m30 = model(GamepadType::SEGA_GENESIS, ba, (0x2dc8, 0x5006), "8BitDo M30");
        assert_eq!((m30.kind, m30.label(Button::South), m30.accept_and_back().0), (Kind::Genesis, "B", Source::Button(Button::East)));
        let n30 = model(GamepadType::STANDARD, ba, (0x2dc8, 0x9015), "8BitDo N30 Pro 2");
        assert_eq!((n30.kind, n30.label(Button::North), n30.axis_label(Axis::TriggerLeft, false)), (Kind::Standard, "X", "ZL"));
        // By SDL's finer types, and by what there is
        let described = |sdl, described_as, has| Model::of(&Facts { sdl, described_as, labels: ab, ids: (0, 0), name: "", has, by_hid: false }).kind;
        assert_eq!(described(GamepadType::SEGA_GENESIS, "saturn", everything), Kind::Saturn);
        assert_eq!(described(GamepadType::PS3, "psx", everything), Kind::Ps1);
        assert_eq!(described(GamepadType::SEGA_GENESIS, "genesis", CROSS | START), Kind::Genesis3);
        assert_eq!((described(GamepadType::WII, "wii", FACES), described(GamepadType::WII, "wii", FACES | STICK)), (Kind::Wii, Kind::WiiNunchuk));
        let nintendos = model(GamepadType::SEGA_GENESIS, ab, SWITCH_GENESIS, "");
        assert_eq!((nintendos.kind, nintendos.label(Button::RightShoulder), nintendos.has(Source::Button(Button::West))), (Kind::Genesis3, "C", false));
        let ids: Vec<_> = Kind::ALL.iter().map(|k| k.id()).collect();
        assert!(ids.iter().enumerate().all(|(i, id)| !ids[..i].contains(id) && Kind::from_id(id) == Some(Kind::ALL[i])));
    }

    #[test]
    fn sources_as_text() {
        for source in [Source::Button(Button::South), Source::Axis(Axis::LeftX, true), Source::Axis(Axis::TriggerLeft, false), Source::Key(KEYS[2])] {
            assert_eq!(Source::from_text(&source.to_text()), Some(source));
        }
        assert_eq!(Source::from_text("nonsense"), None);
    }

    #[test]
    fn pressing() {
        let mut input = Input::default();
        // D-pad right, a stick half way left, a trigger
        apply(&mut input, 1, |t| match t { 7 | 12 => i16::MAX, 16 => 0x4000, _ => 0 });
        assert_eq!(input.buttons[..3], [0, 1 << 7 | 1 << 12, 0]);
        assert_eq!(input.sticks[1], [-0x4000, 0, 0, 0]);
        // Someone else on the same pad
        apply(&mut input, 1, |t| if t == 0 { i16::MAX } else { 0 });
        assert_eq!((input.buttons[1], input.sticks[1][0]), (1 << 7 | 1 << 12 | 1, -0x4000));
    }

    /// A stick as a button has to go further than as a stick or a D-pad, and is then all the way down.
    #[test]
    fn sticks_as_buttons() {
        let push = Source::Axis(Axis::RightX, true);
        let mut p = Player { host: Host::keyboard(), port: 0, layout: Layout::default(), aims: false, turns: false, c_buttons: true };
        [0, 6, 16, 20].into_iter().for_each(|t| p.layout[t] = vec![push, Source::Button(Button::North)]);
        p.layout[22] = vec![Source::Axis(Axis::TriggerLeft, false)];
        let at = |p: &Player, target, part: f32| p.pressure(target, |s| if matches!(s, Source::Axis(..)) { (part * 32767.0) as i16 } else { 0 });
        let far = |part: f32| (part * 32767.0) as i16;
        assert_eq!([0, 6, 16, 20, 22].map(|t| at(&p, t, 0.7)), [0, far(0.7), far(0.7), 0, i16::MAX]);
        assert_eq!([0, 6, 16, 20].map(|t| at(&p, t, 0.8)), [i16::MAX, far(0.8), far(0.8), i16::MAX]);
        // The button does it by itself.
        assert_eq!(p.pressure(20, |s| if matches!(s, Source::Button(_)) { i16::MAX } else { 0 }), i16::MAX);
        p.c_buttons = false;
        assert_eq!(at(&p, 20, 0.7), far(0.7));
        // As a trigger, both as a button and by degrees
        p.layout[12] = vec![push];
        p.layout[13] = vec![Source::Axis(Axis::TriggerRight, false), Source::Button(Button::North)];
        let depth = |target| p.depth(target, |s| if matches!(s, Source::Axis(..)) { far(0.3) } else { 0 });
        assert_eq!((depth(12), depth(13), at(&p, 12, 0.3), at(&p, 13, 0.3)), (far(0.3), far(0.3), 0, 0));
        let held = Held::of(Vec::new(), |t| match t { 13 | 16 => far(0.3), 19 => i16::MAX, _ => 0 }, false);
        assert!(held.triggers[0] == 0.0 && (held.triggers[1] - 0.3).abs() < 0.01 && (held.sticks[0].0 + 0.3).abs() < 0.01 && held.sticks[0].1 == 1.0 && held.sticks[1] == (0.0, 0.0));
    }

    #[test]
    fn buses() {
        let of = |ids, number, fixed| bus_of(number, ids, fixed);
        assert_eq!([0x1302, 0x1303, 0x1304, 0x1205].map(|p| of((0x28de, p), 3, false)), [Bus::Usb, Bus::Bluetooth, Bus::Wireless, Bus::BuiltIn]);
        assert_eq!([(3, false), (3, true), (5, false), (0x19, false)].map(|(n, f)| of((0x2dc8, 0x310b), n, f)), [Bus::Usb, Bus::BuiltIn, Bus::Bluetooth, Bus::Other]);
    }

    #[test]
    fn aiming() {
        let mut aim = (0.0, 0.0);
        let mut input = Input::default();
        input.sticks[2] = [0x7fff, 0, 0, 0];
        input.buttons[2] = 1;
        (0..100).for_each(|_| move_aim(&mut input, 2, &mut aim));
        assert_eq!((input.points[2].at, input.points[2].left, input.points[2].right), (Some((32767, 0)), true, false));
    }

    #[test]
    fn knobs() {
        let at = |degrees: f32, far: f32| ((degrees.to_radians().cos() * far * 32767.0) as i16, (degrees.to_radians().sin() * far * 32767.0) as i16);
        let mut k = Knob::default();
        // Pushing the stick does not turn it, going round does, in either direction and past the left side.
        assert_eq!((k.turn([at(0.0, 1.0), (0, 0)], 0.0), k.turn([at(0.0, 0.5), (0, 0)], 0.0)), (0, 0));
        let mut turned = 0;
        for degrees in 1..=90 {
            turned = k.turn([at(degrees as f32, 0.9), (0, 0)], 0.0);
        }
        assert!((21700..21900).contains(&turned), "90 of 270 degrees: {turned}");
        for degrees in 1..=135 {
            turned = k.turn([at(90.0 - degrees as f32, 0.3), (0, 0)], 0.0);
        }
        assert!((-11100..-10800).contains(&turned), "{turned}");
        // In the middle nothing happens, and it goes on from wherever the stick comes out.
        assert_eq!((k.turn([at(100.0, 0.24), (0, 0)], 0.0), k.turn([at(170.0, 0.26), (0, 0)], 0.0)), (turned, turned));
        assert!(k.turn([at(190.0, 0.26), (0, 0)], 0.0) > turned);
        // The other stick, and buttons, up to the end
        let before = k.at;
        assert_eq!((k.turn([(0, 0), at(30.0, 1.0)], 0.0), k.at), ((before * 32767.0) as i16, before));
        assert!(k.turn([(0, 0), at(40.0, 1.0)], 0.0) as f32 > before * 32767.0);
        for _ in 0..200 {
            k.turn(Default::default(), 1.0);
        }
        assert_eq!(k.at, 1.0);
        let mut input = Input::default();
        input.buttons[1] = 1 << 6 | 1;
        turn_knob(&mut input, 1, &mut k, Default::default());
        assert_eq!((input.buttons[1], input.sticks[1][0] < 32767, input.sticks[1][0] > 32000), (1, true, true));
    }

    #[test]
    fn bus_from_linux() {
        // An AYN Thor's own controls, a gamepad on Bluetooth, and one on USB through a fixed hub
        let devices = "I: Bus=0003 Vendor=2020 Product=0111 Version=0000\nN: Name=\"Odin Controller\"\nP: Phys=\nS: Sysfs=/devices/virtual/input/input9\nU: Uniq=\n\n\
            I: Bus=0005 Vendor=045e Product=0b13 Version=0509\nN: Name=\"Xbox Wireless Controller\"\nS: Sysfs=/devices/virtual/misc/uhid/0005:045E:0B13.0001/input/input12\n\n\
            I: Bus=0003 Vendor=2dc8 Product=310b Version=0111\nN: Name=\"8BitDo Ultimate 2C\"\nS: Sysfs=/devices/platform/usb1/1-1/1-1.2/1-1.2:1.0/input/input13\n\n\
            I: Bus=0003 Vendor=2dc8 Product=310b Version=0111\nN: Name=\"8BitDo Ultimate 2C Keyboard\"\nS: Sysfs=/devices/platform/usb1/1-1/1-1.2/1-1.2:1.1/input/input14\n";
        let sys = std::env::temp_dir().join(format!("rfe-sys-{}", std::process::id()));
        std::fs::create_dir_all(sys.join("devices/platform/usb1/1-1/1-1.2")).unwrap();
        std::fs::write(sys.join("devices/platform/usb1/1-1/1-1.2/removable"), "removable\n").unwrap();
        let of = |ids, name| from_linux(devices, ids, name, &sys);
        assert_eq!(of((0x2020, 0x0111), "Odin Controller"), Some((3, true)));
        assert_eq!(of((0x045e, 0x0b13), "Xbox Wireless Controller"), Some((5, false)));
        assert_eq!(of((0x2dc8, 0x310b), "8BitDo Ultimate 2C"), Some((3, false)));
        assert_eq!(of((0x1234, 0x5678), "Nothing"), None);
        std::fs::write(sys.join("devices/platform/usb1/1-1/removable"), "fixed\n").unwrap();
        std::fs::remove_file(sys.join("devices/platform/usb1/1-1/1-1.2/removable")).unwrap();
        assert_eq!(of((0x2dc8, 0x310b), "8BitDo Ultimate 2C"), Some((3, true)));
        std::fs::remove_dir_all(&sys).unwrap();
        assert_eq!([(3, true), (5, false)].map(|(n, f)| bus_of(n, (0x2020, 0x0111), f)), [Bus::BuiltIn, Bus::Bluetooth]);
    }
}
