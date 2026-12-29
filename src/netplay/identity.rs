//! Who this player is to the others: a name and a colour, in a file of their own (netplay.json), and what else netplay
//! keeps for the next time.
use crate::cores::{write_atomic, Dirs};
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use std::path::PathBuf;

/// The longest name, in letters
pub const LONGEST: usize = 24;

#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub name: String,
    pub colour: [u8; 3],
}

fn file(dirs: &Dirs) -> PathBuf {
    dirs.settings.with_file_name("netplay.json")
}

fn load(dirs: &Dirs) -> Map<String, Value> {
    std::fs::read(file(dirs)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

pub fn get(dirs: &Dirs, key: &str) -> Value {
    load(dirs).remove(key).unwrap_or_default()
}

/// Null: as usual again
pub fn set(dirs: &Dirs, key: &str, value: Value) -> Result<(), String> {
    let mut all = load(dirs);
    if value.is_null() { all.remove(key) } else { all.insert(key.into(), value) };
    let text = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
    write_atomic(&file(dirs), &text).map_err(|e| format!("{}: {e}", file(dirs).display()))
}

/// A name as it may be shown, also one that somebody else sent. None: nothing is left of it.
pub fn cleaned(name: &str) -> Option<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(LONGEST).collect();
    Some(name.trim_end().to_string()).filter(|n| !n.is_empty())
}

/// What this device is called
fn device() -> String {
    let mut buf = [0u8; 256];
    let there = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } == 0;
    let name = String::from_utf8_lossy(buf.split(|b| *b == 0).next().unwrap_or_default()).into_owned();
    // "name.local"
    let name = name.split('.').next().and_then(cleaned).filter(|n| there && n != "localhost");
    name.or_else(model).unwrap_or_else(|| "Player".into())
}

/// Every Android device is called "localhost".
#[cfg(target_os = "android")]
fn model() -> Option<String> {
    let mut buf = [0u8; libc::PROP_VALUE_MAX as usize + 1];
    unsafe { libc::__system_property_get(c"ro.product.model".as_ptr(), buf.as_mut_ptr().cast()) };
    cleaned(&String::from_utf8_lossy(buf.split(|b| *b == 0).next().unwrap_or_default()))
}

#[cfg(not(target_os = "android"))]
fn model() -> Option<String> {
    None
}

/// Always the same for the same name: any hue, 50 to 80 % saturation, 50 to 100 % brightness
fn colour_of(name: &str) -> [u8; 3] {
    let hash = Sha1::digest(name.as_bytes());
    let part = |i: usize| u16::from_be_bytes([hash[i], hash[i + 1]]) as f64 / 65535.0;
    let (hue, saturation, value) = (part(0) * 6.0, 0.5 + part(2) * 0.3, 0.5 + part(4) * 0.5);
    [5.0, 3.0, 1.0].map(|n: f64| {
        let k = (n + hue) % 6.0;
        ((value - value * saturation * k.min(4.0 - k).clamp(0.0, 1.0)) * 255.0).round() as u8
    })
}

/// The next colour around the wheel, as bright as this one
pub fn turned([r, g, b]: [u8; 3], up: bool) -> [u8; 3] {
    const STEP: f64 = 0.25;
    let [r, g, b] = [r, g, b].map(|c| c as f64);
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let range = (most - least).max(1.0);
    let hue = if most == r { (g - b) / range } else if most == g { 2.0 + (b - r) / range } else { 4.0 + (r - g) / range };
    // To the next of 24, so that it comes around to where it was
    let hue = (((hue / STEP).round() + if up { 1.0 } else { -1.0 }) * STEP).rem_euclid(6.0);
    [5.0, 3.0, 1.0].map(|n: f64| {
        let k = (n + hue) % 6.0;
        (most - range * k.min(4.0 - k).clamp(0.0, 1.0)).round() as u8
    })
}

/// What it is as long as the player has not chosen one
pub fn usual() -> Identity {
    let name = device();
    Identity { colour: colour_of(&name), name }
}

pub fn own(dirs: &Dirs) -> Identity {
    let (mut all, usual) = (load(dirs), usual());
    Identity {
        name: all.get("name").and_then(Value::as_str).and_then(cleaned).unwrap_or(usual.name),
        colour: all.remove("colour").and_then(|c| serde_json::from_value(c).ok()).unwrap_or(usual.colour),
    }
}

pub fn set_name(dirs: &Dirs, name: &str) -> Result<(), String> {
    set(dirs, "name", cleaned(name).map_or(Value::Null, Value::from))
}

pub fn set_colour(dirs: &Dirs, colour: Option<[u8; 3]>) -> Result<(), String> {
    set(dirs, "colour", colour.map_or(Value::Null, |c| json!(c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_colours() {
        assert_eq!((cleaned("  A\n b\u{7} "), cleaned("\t"), cleaned(&"x".repeat(99)).map(|n| n.len())), (Some("A b".into()), None, Some(LONGEST)));
        let red = [200, 50, 50];
        let around = (0..24).fold(red, |c, _| turned(c, true));
        assert!(around == red && turned(red, true) == [200, 88, 50] && turned(turned(red, true), false) == red, "{around:?} {:?}", turned(red, true));
        for i in 0..200 {
            let [r, g, b] = colour_of(&format!("pc{i}")).map(|c| c as f64 / 255.0);
            let (most, least) = (r.max(g).max(b), r.min(g).min(b));
            assert!((0.495..=1.0).contains(&most) && (0.49..=0.81).contains(&((most - least) / most)), "{r} {g} {b}");
        }
    }

    #[test]
    fn kept_apart_from_the_settings() {
        let (_, dirs) = crate::warm::tests::dirs("identity");
        assert_eq!(own(&dirs), usual());
        set_name(&dirs, " Ann ").unwrap();
        set_colour(&dirs, Some([1, 2, 3])).unwrap();
        assert_eq!(own(&dirs), Identity { name: "Ann".into(), colour: [1, 2, 3] });
        set_name(&dirs, "").unwrap();
        assert_eq!(own(&dirs).name, usual().name);
    }
}
