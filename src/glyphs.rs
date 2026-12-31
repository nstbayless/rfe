//! Pictures of single buttons, of host and emulated gamepads alike. Most are characters of
//! PromptFont; what that lacks is its text in a frame, or without one if that is how it looks.
use crate::input::{Kind, Model, Source, RIGHT_SHIFT};
use crate::sdl::{Axis, Button};

#[derive(Clone, Debug, PartialEq)]
pub enum Glyph {
    Icon(char),
    Framed(String),
    /// Printed beside the button, like Start on many
    Word(String),
    /// One that is smaller than A and B
    Small(char),
    /// These are smaller, too.
    Yellow(char),
}

/// On the gamepad of a touch screen, in the menus (touchpad.rs); the first two are rfe's own.
pub const OK: char = '\u{f130}';
pub const BACK: char = '\u{f131}';
pub const TRIANGLE: char = '\u{21e1}';
pub const SQUARE: char = '\u{21e0}';
/// To the pause menu
pub const HOME: char = '\u{221c}';

/// By a letter or a word that is printed on it.
fn printed(label: &str) -> Option<char> {
    Some(match label {
        "A" => '\u{21d3}',
        "B" => '\u{21d2}',
        "X" => '\u{21d0}',
        "Y" => '\u{21d1}',
        "Cross" => '\u{21e3}',
        "Circle" => '\u{21e2}',
        "Square" => '\u{21e0}',
        "Triangle" => '\u{21e1}',
        "L1" => '\u{21b0}',
        "R1" => '\u{21b1}',
        "L2" => '\u{21b2}',
        "R2" => '\u{21b3}',
        "LB" => '\u{2198}',
        "RB" => '\u{2199}',
        "LT" => '\u{2196}',
        "RT" => '\u{2197}',
        "L" => '\u{219c}',
        "R" => '\u{219d}',
        "ZL" => '\u{219a}',
        "ZR" => '\u{219b}',
        "L3" => '\u{21ba}',
        "R3" => '\u{21bb}',
        "Select" => '\u{21f7}',
        "Start" => '\u{21f8}',
        "View" => '\u{21fa}',
        "Menu" => '\u{21fb}',
        "-" => '\u{21fd}',
        "+" => '\u{21fe}',
        "C" => '\u{21eb}',
        "Z" => '\u{21ec}',
        "1" => '\u{21ed}',
        "2" => '\u{21ee}',
        "L4" => '\u{2276}',
        "R4" => '\u{2277}',
        "L5" => '\u{2278}',
        "R5" => '\u{2279}',
        "SL" => '\u{2203}',
        "SR" => '\u{2204}',
        "PS" => '\u{e000}',
        "Xbox" => '\u{e001}',
        "Steam" => '\u{21e4}',
        "Home" => '\u{221c}',
        "Quick access" => '\u{21e5}',
        "Left trackpad click" => '\u{2266}',
        "Right trackpad click" => '\u{2267}',
        crate::setup::TRIGGER => '\u{1f52b}',
        _ => return None,
    })
}

/// A D-pad: all of it, then left, right, up and down
type Dpad = [char; 5];
/// In four parts, as on PlayStations
const SPLIT: Dpad = ['\u{21ce}', '\u{219e}', '\u{21a0}', '\u{219f}', '\u{21a1}'];
/// Four round buttons, as on a Joy-Con
const ROUND_BUTTONS: Dpad = ['\u{21a8}', '\u{21a4}', '\u{21a6}', '\u{21a5}', '\u{21a7}'];
// From here on in the second font: a cross,
const CROSS: Dpad = ['\u{f100}', '\u{f101}', '\u{f102}', '\u{f103}', '\u{f104}'];
/// one with arrows on it,
const WITH_ARROWS: Dpad = ['\u{f108}', '\u{f109}', '\u{f10a}', '\u{f10b}', '\u{f10c}'];
/// or with ridges,
const RIDGED: Dpad = ['\u{f110}', '\u{f111}', '\u{f112}', '\u{f113}', '\u{f114}'];
/// one on a disc,
///
/// In this and the next, the font leaves out the arm that is meant, as it is as black as what is around
/// it. What stands out then points the other way, so each is used for its opposite.
const DISC: Dpad = ['\u{f118}', '\u{f11a}', '\u{f119}', '\u{f11c}', '\u{f11b}'];
/// and one in a trackpad
const TRACKPAD: Dpad = ['\u{f120}', '\u{f122}', '\u{f121}', '\u{f124}', '\u{f123}'];

fn dpad(model: Model) -> Dpad {
    use Kind::*;
    match model.kind {
        Ps1 | Ps2 | Ps3 | Ps4 | Ps5 => SPLIT,
        JoyConPair => ROUND_BUTTONS,
        Nes | Snes | N64 | SwitchPro | Switch2Pro | WiiClassic | WiiUPro => WITH_ARROWS,
        GameCube | Wii | WiiNunchuk => RIDGED,
        Xbox | Xbox360 | Genesis | Genesis3 | Saturn => DISC,
        Steam => TRACKPAD,
        _ => CROSS,
    }
}

fn dpad_of_system(system: &str) -> Dpad {
    match system {
        "psx" | "ps2" | "psp" => SPLIT,
        "nes" | "fds" | "snes" | "n64" | "vb" | "gb" | "gba" | "nds" | "3ds" => WITH_ARROWS,
        "gc" | "wii" => RIDGED,
        "xbox" | "megadrive" | "segacd" | "32x" | "saturn" => DISC,
        // A joystick
        "a2600" => [ONLY_STICK_WHOLE, ONLY_STICK[0], ONLY_STICK[1], ONLY_STICK[2], ONLY_STICK[3]],
        _ => CROSS,
    }
}

pub const LEFT_STICK: char = '\u{21cb}';
const RIGHT_STICK: char = '\u{21cc}';
/// By itself, or beside a yellow one: left, right, up, down
const ONLY_STICK: [char; 4] = ['\u{21c7}', '\u{21c9}', '\u{21c8}', '\u{21ca}'];
const ONLY_STICK_WHOLE: char = '\u{21cd}';
/// A stylus that moves there
const STYLUS: [char; 4] = ['\u{f138}', '\u{f139}', '\u{f13a}', '\u{f13b}'];
const ARROWS: [char; 4] = ['\u{21ff}', '\u{2201}', '\u{2200}', '\u{2202}'];
const RIGHT_TRACKPAD: [char; 4] = ['\u{226f}', '\u{2273}', '\u{2271}', '\u{2275}'];

/// Or what there is instead
pub fn right_stick(model: Model) -> char {
    if model.kind == Kind::Steam { '\u{2265}' } else { RIGHT_STICK }
}

const DIRECTIONS: [&str; 4] = ["left", "right", "up", "down"];
/// In the order of `input::TARGETS`: left, right, up and down of either stick
const STICKS: [char; 8] = ['\u{21bc}', '\u{21c0}', '\u{21be}', '\u{21c2}', '\u{21bd}', '\u{21c1}', '\u{21bf}', '\u{21c3}'];

/// An N64's, which have arrows but are no stick
pub fn c_button(label: &str) -> bool {
    label.starts_with("C ") && !label.to_lowercase().starts_with("c stick")
}

fn way(label: &str) -> Option<usize> {
    let label = label.to_lowercase();
    DIRECTIONS.iter().position(|d| label.ends_with(d))
}

/// An arrow by itself, for something whose name ends in the way it goes
pub fn arrow(label: &str) -> char {
    ARROWS[way(label).unwrap_or(0)]
}

/// Like `printed`, on the pads that have six buttons in front: X, Y and Z are smaller.
fn six(label: &str) -> Option<Glyph> {
    match label {
        "X" | "Y" | "Z" => printed(label).map(Glyph::Small),
        _ => None,
    }
}

/// `key`: Qt's name for it, if it is one.
pub fn host(model: Model, source: Source, key: &str) -> Glyph {
    use Kind::*;
    let label = source.label(model);
    let old = matches!(model.kind, Nes | Snes | N64 | GameCube | Genesis | Genesis3 | Saturn | Dreamcast | Touch);
    let icon = match source {
        Source::Key(k) => return keyboard(k, key),
        Source::Button(Button::South) if model.kind == Touch => Some(OK),
        Source::Button(Button::East) if model.kind == Touch => Some(BACK),
        Source::Button(Button::North) if model.kind == Touch => Some(TRIANGLE),
        Source::Button(Button::West) if model.kind == Touch => Some(SQUARE),
        Source::Button(Button::DPadLeft) => Some(dpad(model)[1]),
        Source::Button(Button::DPadRight) => Some(dpad(model)[2]),
        Source::Button(Button::DPadUp) => Some(dpad(model)[3]),
        Source::Button(Button::DPadDown) => Some(dpad(model)[4]),
        _ if model.kind == N64 && c_button(label) => return way(label).map_or_else(|| Glyph::Framed(label.into()), |w| Glyph::Yellow(ARROWS[w])),
        _ if matches!(model.kind, Genesis | Saturn) && six(label).is_some() => return six(label).unwrap_or(Glyph::Framed(label.into())),
        _ if old && matches!(label, "Select" | "Start" | "Mode") => return Glyph::Word(label.to_uppercase()),
        _ if matches!(model.kind, N64 | WiiNunchuk) && label == "Z" => Some('\u{21ea}'),
        _ if model.kind == GameCube && label == "Z" => Some('\u{21e9}'),
        // It is square.
        Source::Button(Button::Misc2) if label == "C" => None,
        Source::Button(Button::LeftStick) => Some('\u{21ba}'),
        Source::Button(Button::RightStick) if model.kind != Steam => Some('\u{21bb}'),
        Source::Button(Button::Back) if model.kind == Ps4 => Some('\u{21e6}'),
        Source::Button(Button::Start) if model.kind == Ps4 => Some('\u{21e8}'),
        Source::Button(Button::Back) if model.kind == Ps5 => Some('\u{2206}'),
        Source::Button(Button::Start) if model.kind == Ps5 => Some('\u{2208}'),
        Source::Button(Button::Touchpad) if model.kind == Ps4 => Some('\u{21e7}'),
        Source::Button(Button::Touchpad) if model.kind == Ps5 => Some('\u{2207}'),
        // Arrows on both of these
        Source::Button(Button::Back) if matches!(model.kind, Xbox360 | Steam) => Some('\u{f12b}'),
        Source::Button(Button::Start) if matches!(model.kind, Xbox360 | Steam) => Some('\u{f12c}'),
        // Not round, unlike an Xbox's
        Source::Button(Button::Back) if matches!(model.kind, Steam2 | SteamDeck) => Some('\u{f128}'),
        Source::Button(Button::Start) if matches!(model.kind, Steam2 | SteamDeck) => Some('\u{f129}'),
        Source::Button(Button::Misc1) if matches!(model.kind, Steam2 | SteamDeck) => Some('\u{f12a}'),
        Source::Button(_) | Source::Axis(Axis::TriggerLeft | Axis::TriggerRight, _) => printed(label),
        Source::Axis(a, negative) => {
            let way = (matches!(a, Axis::LeftY | Axis::RightY)) as usize * 2 + !negative as usize;
            if label.starts_with("D-pad") {
                Some(dpad(model)[way + 1])
            } else if label.starts_with("C stick") {
                return Glyph::Yellow(ONLY_STICK[way]);
            } else if label.starts_with("Stick") {
                Some(ONLY_STICK[way])
            } else if model.kind == Steam && matches!(a, Axis::RightX | Axis::RightY) {
                Some(RIGHT_TRACKPAD[way])
            } else {
                Some(STICKS[matches!(a, Axis::RightX | Axis::RightY) as usize * 4 + way])
            }
        }
    };
    icon.map_or_else(|| Glyph::Framed(label.into()), Glyph::Icon)
}

fn keyboard(key: i32, name: &str) -> Glyph {
    const SPECIAL: i32 = 0x0100_0000;
    Glyph::Icon(match key {
        // The font has keys where Unicode has wide letters.
        0x21..=0x60 => char::from_u32(key as u32 + 0xfee0).unwrap_or(' '),
        0x20 => '\u{243a}',
        RIGHT_SHIFT => '\u{2450}',
        _ => match key - SPECIAL {
            0x01 => '\u{242b}',
            0x03 => '\u{242d}',
            0x04 => '\u{242e}',
            0x06 => '\u{2434}',
            0x07 => '\u{2437}',
            0x10 => '\u{2435}',
            0x11 => '\u{2438}',
            0x12 => '\u{23f4}',
            0x13 => '\u{23f6}',
            0x14 => '\u{23f5}',
            0x15 => '\u{23f7}',
            0x16 => '\u{2436}',
            0x17 => '\u{2439}',
            0x20 => '\u{2429}',
            0x21 => '\u{2427}',
            0x23 => '\u{2428}',
            f @ 0x30..=0x3a => char::from_u32(0x2460 + f as u32 - 0x30).unwrap_or(' '),
            _ => return Glyph::Framed(name.into()),
        },
    })
}

/// Does a stick there stand for the stylus? A DS has none, whatever the core calls it; a 3DS has one or two of its own, even if
/// the C-Stick also moves the stylus.
fn is_stylus(system: &str, label: &str) -> bool {
    let label = label.to_lowercase();
    system == "nds" || system == "3ds" && !label.contains("c-stick") && ["pointer", "touch", "stylus"].iter().any(|w| label.contains(w))
}

/// `target` and `label` as in `setup::PadType`.
pub fn emulated(system: &str, target: usize, label: &str) -> Glyph {
    let framed = || Glyph::Framed(label.into());
    if c_button(label) {
        return way(label).map_or_else(framed, |w| Glyph::Yellow(ARROWS[w]));
    }
    if target >= 16 {
        let (stick, way) = ((target - 16) / 4, target % 4);
        return match system {
            _ if target >= 24 => framed(),
            _ if is_stylus(system, label) => Glyph::Icon(STYLUS[way]),
            "gc" if stick == 1 => Glyph::Yellow(ONLY_STICK[way]),
            "n64" | "gc" | "dreamcast" | "3ds" | "psp" if stick == 0 => Glyph::Icon(ONLY_STICK[way]),
            _ => Glyph::Icon(STICKS[stick * 4 + way]),
        };
    }
    // Some pads have a second cross.
    if let Some(way) = way(label) {
        return Glyph::Icon(dpad_of_system(system)[way + 1]);
    }
    // Cores have longer names for some of an N64's.
    let short = label.strip_suffix("-Trigger").or(label.strip_suffix("-Shoulder")).or(label.strip_suffix(" Trigger")).unwrap_or(label);
    match (system, short) {
        ("n64", "Z") => Glyph::Icon('\u{21ea}'),
        ("gc", "Z") => Glyph::Icon('\u{21e9}'),
        ("megadrive" | "segacd" | "32x" | "saturn", "X" | "Y" | "Z") => six(short).unwrap_or_else(framed),
        // Sony's have pictures there, and the Xbox and the Wii signs.
        ("psx" | "ps2" | "psp" | "xbox" | "wii", _) => printed(short).map_or_else(framed, Glyph::Icon),
        (_, "Mode" | "Select" | "Start") => Glyph::Word(short.to_uppercase()),
        _ if matches!(target, 2 | 3) && short.len() > 2 => Glyph::Word(short.to_uppercase()),
        _ => printed(short).map_or_else(framed, Glyph::Icon),
    }
}

/// The second has what the first lacks.
pub const FONTS: [&[u8]; 2] = [include_bytes!("../assets/gamepads/glyphs/promptfont.ttf"), include_bytes!("../assets/gamepads/glyphs/kenney.ttf")];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs() {
        let button = |kind, b| host(Model::from(kind), Source::Button(b), "");
        // The same place, but each with what is printed there
        assert_eq!(button(Kind::XboxOne, Button::South), Glyph::Icon('\u{21d3}'));
        assert_eq!(button(Kind::Snes, Button::East), Glyph::Icon('\u{21d3}'));
        assert_eq!(button(Kind::Ps5, Button::South), Glyph::Icon('\u{21e3}'));
        assert_eq!(host(Kind::Genesis.into(), Source::Axis(Axis::TriggerRight, false), ""), Glyph::Icon('\u{21eb}'));
        assert_eq!(host(Kind::Keyboard.into(), Source::Key(0x5a), "Z"), Glyph::Icon('\u{ff3a}'));
        assert_eq!(emulated("pce", 8, "II"), Glyph::Framed("II".into()));
        assert_eq!(emulated("nes", 6, "D-Pad Left"), emulated("nes", 6, "Left"));
        assert_eq!(emulated("psx", 19, "Stick: down"), host(Kind::Ps4.into(), Source::Axis(Axis::LeftY, false), ""));
        // Everyone's own D-pad: of the seven kinds no two are alike.
        let ways = |k: Kind| [Button::DPadLeft, Button::DPadRight, Button::DPadUp, Button::DPadDown].map(|b| button(k, b));
        assert_eq!(ways(Kind::Ps4), ['\u{219e}', '\u{21a0}', '\u{219f}', '\u{21a1}'].map(Glyph::Icon));
        let kinds = [Kind::Ps4, Kind::JoyConPair, Kind::XboxOne, Kind::SwitchPro, Kind::GameCube, Kind::Genesis, Kind::Steam];
        let all: std::collections::HashSet<char> = kinds.iter().map(|k| dpad((*k).into())[0]).collect();
        assert_eq!(all.len(), kinds.len());
        assert!(emulated("snes", 6, "Left") == ways(Kind::Snes)[0] && emulated("psx", 6, "Left") == ways(Kind::Ps1)[0]);
        // All that is drawn is in one of the fonts.
        let fonts = FONTS.map(|f| skrifa::FontRef::new(f).unwrap());
        for kind in Kind::ALL {
            for source in Model::from(kind).sources() {
                if let Glyph::Icon(c) | Glyph::Small(c) | Glyph::Yellow(c) = host(kind.into(), source, "") {
                    assert!(fonts.iter().any(|f| skrifa::MetadataProvider::charmap(f).map(c).is_some()), "{kind:?} {source:?}");
                }
            }
        }
        // What moves the stylus is no stick of a DS.
        assert_eq!([20, 21, 22, 23].map(|t| emulated("nds", t, "Pointer")), STYLUS.map(Glyph::Icon));
        assert!(STYLUS.iter().all(|c| skrifa::MetadataProvider::charmap(&fonts[1]).map(*c).is_some()));
        assert_eq!((emulated("3ds", 16, "Stick left"), emulated("3ds", 20, "C-Stick / Pointer left"), emulated("3ds", 20, "Touch pointer left")), (Glyph::Icon(ONLY_STICK[0]), Glyph::Icon(STICKS[4]), Glyph::Icon(STYLUS[0])));
        // Everyone's own sign on the button in the middle
        assert_eq!([Kind::Ps4, Kind::XboxOne, Kind::Steam2, Kind::SwitchPro].map(|k| button(k, Button::Guide)), ['\u{e000}', '\u{e001}', '\u{21e4}', '\u{221c}'].map(Glyph::Icon));
        assert_eq!((button(Kind::Snes, Button::Start), button(Kind::Ps3, Button::Start)), (Glyph::Word("START".into()), Glyph::Icon('\u{21f8}')));
        // Sega's two sizes, on both sides
        assert_eq!((emulated("megadrive", 1, "A"), emulated("megadrive", 10, "X"), emulated("megadrive", 11, "Z")), (Glyph::Icon('\u{21d3}'), Glyph::Small('\u{21d0}'), Glyph::Small('\u{21ec}')));
        assert_eq!((button(Kind::Genesis, Button::RightShoulder), emulated("megadrive", 2, "Mode")), (Glyph::Small('\u{21ec}'), Glyph::Word("MODE".into())));
        assert_eq!((emulated("n64", 20, "C left"), button(Kind::N64, Button::North)), (Glyph::Yellow('\u{21ff}'), Glyph::Yellow('\u{21ff}')));
        assert_eq!((emulated("n64", 12, "Z-Trigger"), emulated("gc", 11, "Z"), emulated("snes", 9, "X")), (Glyph::Icon('\u{21ea}'), Glyph::Icon('\u{21e9}'), Glyph::Icon('\u{21d0}')));
    }
}
