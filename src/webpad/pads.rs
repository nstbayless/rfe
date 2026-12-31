//! Gamepads that are connected to what the page is on. The browser says what is pressed on them, the page makes what is held
//! on the emulated pad of that, by a layout which it has from here, as only rfe knows them, or which the user made there.
//!
//! What can be pressed has a code: "b" and the number of a button, or "a", the number of an axis and "n" or "p" (negative,
//! positive), all as in the browser's "standard gamepad".
use crate::input::{Kind, Layout, Model, Source, TARGETS};
use crate::mappings::{self, Controls};
use crate::sdl::{Axis, Button};
use crate::setup::{self, PadType};
use serde_json::{json, Map, Value};

/// So many at most: browsers have four.
const MOST: usize = 4;

const BUTTONS: [Source; 18] = {
    use Source::{Axis as A, Button as B};
    [
        B(Button::South), B(Button::East), B(Button::West), B(Button::North), B(Button::LeftShoulder), B(Button::RightShoulder), A(Axis::TriggerLeft, false), A(Axis::TriggerRight, false),
        B(Button::Back), B(Button::Start), B(Button::LeftStick), B(Button::RightStick), B(Button::DPadUp), B(Button::DPadDown), B(Button::DPadLeft), B(Button::DPadRight), B(Button::Guide), B(Button::Touchpad),
    ]
};
const AXES: [Axis; 4] = [Axis::LeftX, Axis::LeftY, Axis::RightX, Axis::RightY];

fn code(source: Source) -> Option<String> {
    if let Some(n) = BUTTONS.iter().position(|b| *b == source) {
        return Some(format!("b{n}"));
    }
    let Source::Axis(axis, negative) = source else { return None };
    AXES.iter().position(|a| *a == axis).map(|n| format!("a{n}{}", if negative { 'n' } else { 'p' }))
}

fn source(code: &str) -> Option<Source> {
    if let Some(n) = code.strip_prefix('b') {
        return BUTTONS.get(n.parse::<usize>().ok()?).copied();
    }
    let axis = code.strip_prefix('a')?;
    let negative = axis.ends_with('n');
    let n: usize = axis.strip_suffix(['n', 'p'])?.parse().ok()?;
    Some(Source::Axis(*AXES.get(n)?, negative))
}

/// The numbers of maker and product, and the name, from how Chromium ("Name (STANDARD GAMEPAD Vendor: 045e Product: 028e)"),
/// Firefox ("045e-028e-Name") and Safari (a name) put it
fn read_id(id: &str) -> ((u16, u16), String) {
    let hex = |text: &str| text.get(..4).and_then(|t| u16::from_str_radix(t, 16).ok());
    let after = |word: &str| id.split_once(word).and_then(|(_, rest)| hex(rest));
    if let (Some(vendor), Some(product)) = (after("Vendor: "), after("Product: ")) {
        return ((vendor, product), id.rsplit_once(" (").map_or("", |s| s.0).trim().into());
    }
    let mut parts = id.splitn(3, '-');
    if let (Some(vendor), Some(product), Some(name)) = (parts.next(), parts.next(), parts.next()) {
        if vendor.len() <= 4 && product.len() <= 4 {
            if let (Ok(vendor), Ok(product)) = (u16::from_str_radix(vendor, 16), u16::from_str_radix(product, 16)) {
                return ((vendor, product), name.trim().into());
            }
        }
    }
    ((0, 0), id.split(" (").next().unwrap_or(id).replace("Extended Gamepad", "").trim().into())
}

/// Browsers have everything of a standard gamepad in its place, but not what others have: of those, SDL has it elsewhere.
fn is_usual(kind: Kind) -> bool {
    use Kind::*;
    matches!(kind, Standard | Xbox | Xbox360 | XboxOne | Ps1 | Ps2 | Ps3 | Ps4 | Ps5 | SwitchPro | Switch2Pro | JoyConPair | Steam2 | SteamDeck | Nes | Snes | WiiClassic | WiiUPro)
}

/// One of them, as the page describes it
#[derive(Clone, Debug)]
pub struct Pad {
    /// The page's number for it
    key: u64,
    name: String,
    model: Model,
    /// The browser knows where its buttons are.
    standard: bool,
    /// What the user made for the pad that is played now
    own: Option<Layout>,
}

impl Pad {
    fn read(said: &Value) -> Option<Pad> {
        let id: String = said["id"].as_str()?.chars().filter(|c| !c.is_control()).take(200).collect();
        let (ids, name) = read_id(&id);
        let standard = said["standard"] == true;
        let (buttons, axes) = (said["buttons"].as_u64()? as usize, said["axes"].as_u64()? as usize);
        // Those of others are only guessed to be the usual ones.
        let sources = BUTTONS.iter().take(buttons).copied().chain(AXES.iter().take(axes).map(|a| Source::Axis(*a, false)));
        let model = Model::from_browser(ids, &name, sources, is_usual);
        let own = said["own"].as_object().map(|own| {
            let mut layout = Layout::default();
            for (target, codes) in own {
                if let Some(place) = target.parse().ok().and_then(|t: usize| layout.get_mut(t)) {
                    *place = codes.as_array().into_iter().flatten().filter_map(|c| c.as_str().and_then(source)).collect();
                }
            }
            layout
        });
        let name = model.kind.name().map_or(name, String::from);
        Some(Pad { key: said["key"].as_u64()?, name: if name.is_empty() { t!("Gamepad").into() } else { name }, model, standard, own })
    }

    /// None: that is no list of them.
    pub fn read_all(list: &Value) -> Option<Vec<Pad>> {
        list.as_array()?.iter().take(MOST).map(Pad::read).collect()
    }
}

fn to_json(layout: &Layout) -> Value {
    let all: Map<String, Value> = layout.iter().enumerate().filter(|l| !l.1.is_empty()).map(|(t, s)| (t.to_string(), s.iter().filter_map(|s| code(*s)).collect::<Vec<_>>().into())).collect();
    all.into()
}

/// In rfe's own menus: what the gamepad's buttons do there, as the page's own buttons do it
pub fn in_menus(model: Model) -> Layout {
    let target = |s: &Source| crate::sdl::BUTTONS.iter().position(|b| b.is_some_and(|b| Source::Button(b) == *s));
    let (ours, theirs) = (mappings::ui(Kind::Touch.into()), mappings::ui(model));
    let mut layout = Layout::default();
    let parts = |c: Controls| {
        let [up, down, left, right] = c.ways;
        [c.confirm, c.cancel, c.alt, c.delete, c.finish, up, down, left, right]
    };
    for (to, from) in parts(ours).iter().zip(parts(theirs)) {
        let Some(to) = to.iter().find_map(target) else { continue };
        for s in from.into_iter().filter(|s| matches!(s, Source::Button(_))) {
            if !layout.iter().flatten().any(|o| *o == s) {
                layout[to].push(s);
            }
        }
    }
    // The rest is where it always is: Select and Start, what turns pages, and the sticks.
    let rest = [(2, BUTTONS[8]), (3, BUTTONS[9]), (10, BUTTONS[4]), (11, BUTTONS[5]), (12, BUTTONS[6]), (13, BUTTONS[7])];
    let sticks = AXES.iter().flat_map(|a| [Source::Axis(*a, true), Source::Axis(*a, false)]).enumerate().map(|(i, s)| (16 + i, s));
    for (to, s) in rest.into_iter().chain(sticks) {
        if model.has(s) && !layout.iter().flatten().any(|o| *o == s) {
            layout[to].push(s);
        }
    }
    layout
}

/// What the page has to know of them. `pad`: what is played with it now, if anything is.
pub fn maps(pads: &[Pad], pad: Option<&PadType>) -> String {
    let list: Vec<Value> = pads.iter().map(|p| {
        let names: Map<String, Value> = p.model.sources().filter_map(|s| Some((code(s)?, s.label(p.model).into()))).collect();
        let mut out = json!({ "key": p.key, "name": p.name, "standard": p.standard, "names": names, "menu": to_json(&in_menus(p.model)) });
        if let Some(pad) = pad {
            let (all, best) = mappings::mappings(&pad.system, p.model, pad, None);
            out["all"] = all.iter().map(|m| json!([m.name, crate::text::shown(&m.name), to_json(&m.layout), m.warnings])).collect();
            out["best"] = best.into();
            // What cannot be told of an unusual one is not to be complained about.
            out["own"] = p.own.as_ref().filter(|_| p.standard).map(|l| mappings::shortcomings(&pad.system, p.model, pad, l)).unwrap_or_default().into();
        }
        out
    }).collect();
    let play = pad.map(|pad| {
        let has_stick = (16..20).any(|t| pad.targets.iter().any(|p| p.0 == t));
        let targets: Vec<Value> = pad.targets.iter().filter(|t| t.0 < TARGETS).map(|t| json!([t.0, t.1])).collect();
        // A stick turns a knob, and without one on the emulated pad moves its cross, if it does nothing else.
        json!({ "system": pad.system, "aims": pad.aims, "melonds": pad.of_melonds, "for": setup::section(&pad.system, pad), "dead": crate::input::dead_zone() as f32 / 100.0, "turns": pad.turns, "cross": !has_stick && !pad.aims, "targets": targets })
    });
    json!({ "t": "maps", "play": play, "l": list }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::Setup;

    fn pad(id: &str) -> Pad {
        Pad::read(&json!({ "key": 0, "id": id, "standard": true, "buttons": 17, "axes": 4 })).unwrap()
    }

    #[test]
    fn codes() {
        for text in ["b0", "b7", "b17", "a0n", "a3p"] {
            assert_eq!(source(text).and_then(code).as_deref(), Some(text));
        }
        for text in ["", "b", "b18", "a4n", "a0", "x1", "b-1"] {
            assert_eq!(source(text), None, "{text}");
        }
    }

    #[test]
    fn who_it_is() {
        for (id, name, kind) in [
            ("Xbox 360 Controller (XInput STANDARD GAMEPAD)", "Xbox 360", Kind::Xbox360),
            ("Microsoft X-Box 360 pad (STANDARD GAMEPAD Vendor: 045e Product: 028e)", "Xbox 360", Kind::Xbox360),
            ("Wireless Controller (STANDARD GAMEPAD Vendor: 054c Product: 09cc)", "DualShock 4", Kind::Ps4),
            ("57e-2009-Pro Controller", "Switch Pro", Kind::SwitchPro),
            ("054c-0ce6-DualSense Wireless Controller", "DualSense", Kind::Ps5),
            ("AYN Odin (Built-in) (STANDARD GAMEPAD Vendor: 2020 Product: 0111)", "AYN Odin (Built-in)", Kind::Standard),
            ("Some N64 pad (STANDARD GAMEPAD Vendor: 1234 Product: 5678)", "Some N64 pad", Kind::Standard),
            ("", "Gamepad", Kind::Standard),
        ] {
            let pad = pad(id);
            assert_eq!((pad.name.as_str(), pad.model.kind), (name, kind), "{id}");
        }
        assert!(Pad::read_all(&json!("x")).is_none() && Pad::read_all(&json!([{ "key": 1 }])).is_none());
    }

    #[test]
    fn layouts() {
        let of = |id: &str, system: Option<&str>| -> Value {
            let played = system.map(|s| Setup::new(s, "", &[], &[]).ports[0][0].clone());
            serde_json::from_str(&maps(&[pad(id)], played.as_ref())).unwrap()
        };
        let xbox = "X (STANDARD GAMEPAD Vendor: 045e Product: 028e)";
        let menu = of(xbox, None);
        assert_eq!(menu["play"], Value::Null);
        // Accepting is the lower button there and the right one here.
        assert_eq!([&menu["l"][0]["menu"]["0"], &menu["l"][0]["menu"]["8"]], [&json!(["b0"]), &json!(["b1"])]);
        let switch = of("057e-2009-Pro Controller", None);
        assert_eq!([&switch["l"][0]["menu"]["0"], &switch["l"][0]["menu"]["8"]], [&json!(["b1"]), &json!(["b0"])]);
        for target in ["3", "4", "5", "6", "7", "16", "19"] {
            assert_eq!(menu["l"][0]["menu"][target].as_array().unwrap().len(), 1, "{target}");
        }
        for system in ["nes", "snes", "n64", "megadrive", "psx", "nds", "gc"] {
            let all = of(xbox, Some(system));
            let one = &all["l"][0];
            let best = &one["all"][one["best"].as_u64().unwrap() as usize];
            assert!(best[2].as_object().unwrap().len() >= 8, "{system}: {best}");
            assert_eq!(best[2]["4"][0], "b12", "{system}");
            assert_eq!(all["play"]["cross"], !matches!(system, "n64" | "psx" | "gc"), "{system}");
        }
    }
}
