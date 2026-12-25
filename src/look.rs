//! What the user can change about how Big Picture looks and sounds: the colours of the windows, the
//! background and the players, and how loud each sound is. Everything that is drawn takes it from here.
use crate::scheme::{Scheme, BLUE};
use std::fmt::Write;
use std::sync::Mutex;

/// The corners of a window's background: top left and right, bottom left and right
pub const COLOURS: [(&str, [u32; 4]); 11] = [
    (mark!("Blue"), [0x0000b0, 0x000080, 0x000050, 0x000020]),
    (mark!("Green"), [0x007a30, 0x005a24, 0x003816, 0x001a0a]),
    (mark!("Sienna"), [0xa06a1c, 0x7c4e14, 0x4c2f0c, 0x241604]),
    (mark!("Purple"), [0x5c1c94, 0x421270, 0x280a48, 0x120424]),
    (mark!("Pink"), [0xc03c84, 0x962a66, 0x5e1a40, 0x300a20]),
    (mark!("Aqua"), [0x2a9c9c, 0x1e7a80, 0x124c54, 0x08282e]),
    (mark!("Fire"), [0xc43c10, 0x982c0a, 0x5c1a06, 0x2c0a02]),
    (mark!("Brown"), [0x4a2c1a, 0x382012, 0x22130a, 0x100804]),
    (mark!("Red"), [0xa80f1c, 0x800a14, 0x4e060c, 0x240204]),
    (mark!("Grey"), [0x62626e, 0x4a4a54, 0x2e2e34, 0x161618]),
    (mark!("Black"), [0x2c2c32, 0x202024, 0x121214, 0x060608]),
];

/// What has a colour: the windows in general, the background, then the players
pub const PARTS: [&str; 10] = ["base", "background", "player1", "player2", "player3", "player4", "player5", "player6", "player7", "player8"];
/// Its number in `PARTS`
pub const BACKGROUND: usize = 1;
/// All of them together, then each in the order of `menu::Sound`
pub const SOUNDS: [&str; 6] = ["all", "cursor", "confirm", "cancel", "error", "save"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// For each of `PARTS` one of `COLOURS`
    pub colours: [usize; PARTS.len()],
    /// For each of `SOUNDS`, in percent
    pub sounds: [u32; SOUNDS.len()],
}

/// The one for moving is heard far more often than the others, and the one for problems is harsh.
pub const DEFAULT: Look = Look { colours: [0, 0, 0, 1, 2, 3, 4, 5, 6, 7], sounds: [100, 30, 100, 100, 30, 100] };

static NOW: Mutex<Look> = Mutex::new(DEFAULT);

pub fn set(look: Look) {
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = look;
}

pub fn now() -> Look {
    *NOW.lock().unwrap_or_else(|e| e.into_inner())
}

impl Look {
    /// A player's colour as light: that of their windows, but bright
    pub fn light(&self, player: usize) -> [u8; 3] {
        let colour = COLOURS[self.colours[2 + player % 8]].1[0];
        let parts = [16, 8, 0].map(|shift| (colour >> shift & 255) as f64);
        let more = (240.0 / parts.into_iter().fold(1.0, f64::max)).min(2.2);
        parts.map(|p| (p * more * 0.86 + 255.0 * 0.14) as u8)
    }

    /// materia-ui's windows take their colours from these.
    pub fn css(&self) -> String {
        let mut out = String::new();
        for (part, colour) in PARTS.iter().zip(self.colours).filter(|p| *p.0 != PARTS[BACKGROUND]) {
            let to = if *part == "base" { ":root".to_string() } else { format!(".{part}") };
            let [a, b, c, d] = COLOURS[colour].1;
            let _ = write!(out, "{to} {{ --mako-win-tl: #{a:06x}; --mako-win-tr: #{b:06x}; --mako-win-bl: #{c:06x}; --mako-win-br: #{d:06x}; }} ");
        }
        out
    }

    /// The main screen's background, where nothing has colours of its own
    pub fn scheme(&self) -> Scheme {
        if self.colours[BACKGROUND] == 0 {
            return BLUE;
        }
        let colour = COLOURS[self.colours[BACKGROUND]].1[0];
        let part = |shift: u32| (colour >> shift & 255) as f64;
        let c = [part(16), part(8), part(0)];
        [c.map(|c| c * 0.85 + 20.0), c.map(|c| c * 0.25 + 82.0)]
    }

    /// How loud the sound is, up to 1. Those of the menu count from 0.
    pub fn volume(&self, sound: usize) -> f32 {
        (self.sounds[0] * self.sounds[sound + 1]) as f32 / 10_000.0
    }
}

/// For a small sample of it
pub fn gradient(colour: usize) -> String {
    let [a, _, _, d] = COLOURS[colour].1;
    format!("linear-gradient(135deg, #{a:06x}, #{d:06x})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks() {
        assert_eq!((DEFAULT.scheme(), DEFAULT.volume(0), DEFAULT.volume(1)), (BLUE, 0.3, 1.0));
        assert!(DEFAULT.css().starts_with(":root { --mako-win-tl: #0000b0;") && DEFAULT.css().contains(".player8 { --mako-win-tl: #4a2c1a;"));
        let mut look = DEFAULT;
        (look.colours[0], look.sounds[0]) = (8, 0);
        assert_eq!(look.scheme(), BLUE, "the windows' colour is not the background's");
        look.colours[BACKGROUND] = 8;
        assert!(look.scheme()[0][0] > 150.0 && look.scheme()[0][2] < 60.0 && look.volume(3) == 0.0 && look.css().starts_with(":root { --mako-win-tl: #a80f1c;"));
    }
}
