//! What is between a console and its TV. RF and composite put brightness and colour into one signal, and a TV cannot quite
//! take them apart again: how that looks follows from each console's clocks, which are here. The shaders are in
//! assets/shaders/cable, and a tube's comes after them.

/// A cable that can be chosen. In the order of how good the picture is
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cable {
    Rf,
    Composite,
    SVideo,
    Rgb,
}

use Cable::*;

impl Cable {
    pub const ALL: [Cable; 4] = [Rf, Composite, SVideo, Rgb];

    /// In settings.json
    pub fn id(self) -> &'static str {
        ["rf", "composite", "svideo", "rgb"][self as usize]
    }

    pub fn of(id: &str) -> Option<Cable> {
        Cable::ALL.into_iter().find(|c| c.id() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            Rf => t!("RF (Antenna)"),
            Composite => t!("Composite"),
            SVideo => t!("S-Video"),
            Rgb => t!("RGB / Component"),
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Rf => t!("Soft and noisy, with a faint ghost"),
            Composite => t!("Blends dithering. Colours bleed, and fine detail shimmers"),
            SVideo => t!("Sharp, with slightly soft colours"),
            Rgb => t!("The sharpest"),
        }
    }
}

/// Those that a console has, and the one that suits it best
pub struct Console {
    pub cables: &'static [Cable],
    pub usual: Cable,
}

impl Console {
    /// What is used if nothing was chosen: on Android none, as it is a burden for a phone
    pub fn default(&self) -> Option<Cable> {
        if cfg!(target_os = "android") { None } else { Some(self.usual) }
    }
}

/// None: it has a screen of its own, or how it draws is not known here.
pub fn console(system: &str) -> Option<Console> {
    let (cables, usual): (&'static [Cable], Cable) = match system {
        // It only had RF. The others are what people solder in.
        "a2600" => (&[Rf, Composite, SVideo], Composite),
        "nes" | "fds" => (&[Rf, Composite], Composite),
        "sms" | "megadrive" | "segacd" | "32x" => (&[Rf, Composite, Rgb], Composite),
        "n64" => (&[Rf, Composite, SVideo], SVideo),
        "snes" | "psx" | "saturn" => (&[Rf, Composite, SVideo, Rgb], SVideo),
        _ => return None,
    };
    Some(Console { cables, usual })
}

/// Did the console have to be opened for it?
pub fn is_added(system: &str, cable: Cable) -> bool {
    system == "a2600" && cable != Rf
}

/// A console's clocks: how it draws on the colour signal
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Signal {
    /// Of the colour signal, in the picture's width
    pub cycles: f32,
    /// Where each line starts after the one before: a part of a cycle
    pub line: f32,
    /// The same for each frame, and what is added to every other one
    pub frame: f32,
    pub other: f32,
    /// Of the picture, for each line on the TV
    pub rows: u32,
    pub pal: bool,
    /// How much the console softens brightness and colour
    pub luma: f32,
    pub chroma: f32,
}

/// For a picture of this size, as the core has it. All of these follow from the clocks: a console's own is so many times
/// that of the colour (NTSC: 315/88 MHz, PAL: 4.43361875 MHz), and a line takes so many of its ticks.
pub fn signal(system: &str, (width, height): (u32, u32), pal: bool) -> Signal {
    // A core may draw finer than the console.
    let times = |own: u32| (width as f32 / own as f32).round().max(1.0);
    let dots = |own: u32| width as f32 / times(own);
    // Most have a clock of 15 (PAL: 12) ticks for a cycle, or make pixels as if they had.
    let tick = if pal { 1.0 / 12.0 } else { 1.0 / 15.0 };
    let part = |v: f64| v.fract() as f32;
    // Lines, each of so many cycles
    let steady = |cycles: f64, lines: f64| (part(cycles), part(part(cycles) as f64 * lines), 0.0);
    let (cycles, (line, frame, other)) = match system {
        // A pixel for each tick of a clock that is the colour's (PAL: 4/5 of it); 228 in a line
        "a2600" => (dots(160) * if pal { 1.25 } else { 1.0 }, (0.0, 0.0, 0.0)),
        // 341 pixels in a line, of 2/3 of a cycle. With the picture on, every other frame is a pixel shorter.
        "nes" | "fds" => (dots(256) * if pal { 5.0 / 6.0 } else { 2.0 / 3.0 }, if pal { (1.0 / 6.0, 0.0, 0.0) } else { (1.0 / 3.0, 0.0, 2.0 / 3.0) }),
        "snes" => (dots(256) * if pal { 5.0 / 6.0 } else { 2.0 / 3.0 }, if pal { (1.0 / 6.0, 0.0, 0.0) } else { (1.0 / 3.0, 0.0, 1.0 / 3.0) }),
        // 3420 ticks in a line: 228 cycles, so that every line and every frame is like the one before.
        "sms" => (dots(256) * 10.0 * tick, (0.0, 0.0, 0.0)),
        "megadrive" | "segacd" | "32x" => (if width >= 300 { dots(320) * 8.0 } else { dots(256) * 10.0 } * tick, (0.0, 0.0, 0.0)),
        // 3413 ticks (PAL: 3406), and whatever the mode, a picture of 2560
        "psx" => (2560.0 * tick, if pal { steady(3406.0 / 12.0, 314.0) } else { steady(3413.0 / 15.0, 263.0) }),
        // 427 pixels of 8 ticks, or in the finer modes 455 of half a cycle
        "saturn" if (width as f32 / 352.0).fract() == 0.0 => (if pal { 352.0 * 283.75 / 455.0 } else { 176.0 }, if pal { steady(283.75, 313.0) } else { steady(227.5, 263.0) }),
        "saturn" => (2560.0 * tick, steady(427.0 * 8.0 * tick as f64, if pal { 313.0 } else { 263.0 })),
        // 773.5 of its pixels in a line that is 227.5 cycles; 640 of them are seen.
        "n64" if pal => (640.0 * 283.75 / 794.5, steady(283.75, 313.0)),
        "n64" => (640.0 * 227.5 / 773.5, steady(227.5, 263.0)),
        _ => (width as f32 * 2.0 / 3.0, steady(227.5, 262.0)),
    };
    let (luma, chroma) = match system {
        // These two make the signal themselves, and nothing softens it.
        "a2600" | "nes" | "fds" => (0.0, 0.0),
        "snes" => (0.05, 0.18),
        "sms" | "megadrive" | "segacd" | "32x" => (0.07, 0.4),
        _ => (0.05, 0.36),
    };
    Signal { cycles, line, frame, other, rows: ((height as f32 / 240.0).round() as u32).max(1), pal, luma, chroma }
}

impl Signal {
    /// Where a frame starts
    pub fn start(&self, frame: u32) -> f32 {
        ((frame as f64 * self.frame as f64).fract() + if frame % 2 == 1 { self.other as f64 } else { 0.0 }).fract() as f32
    }
}

/// A TV's filter for what comes through RF or composite: what each sample from `-MIDDLE` to `MIDDLE` adds to a point's
/// brightness, and to its colour along the wave and across it. `step`: from one sample to the next, in cycles
pub const MIDDLE: usize = 17;

pub fn filter(cable: Cable, step: f32) -> [[f32; 3]; 2 * MIDDLE + 1] {
    // Half as long as the colour's filter. Whole cycles fit in it, so that even brightness is no colour.
    const LONG: f64 = 2.0;
    // How sharp the TV is, how much it lifts edges to make up for it, and against what
    let (fine, lift) = if cable == Rf { (0.18, 0.2) } else { (0.13, 0.3) };
    let coarse = 0.3;
    let turn = std::f64::consts::TAU;
    let at: Vec<f64> = (0..=2 * MIDDLE).map(|i| (i as f64 - MIDDLE as f64) * step as f64).collect();
    let even = |of: &dyn Fn(f64) -> f64| -> Vec<f64> {
        let all: Vec<f64> = at.iter().map(|t| if t.abs() > LONG { 0.0 } else { of(*t) }).collect();
        let sum: f64 = all.iter().sum();
        all.into_iter().map(|v| v / sum).collect()
    };
    let gauss = |width: f64| even(&move |t| (-0.5 * t * t / (width * width)).exp());
    let (near, wide, colour) = (gauss(fine), gauss(coarse), even(&|t| 0.5 + 0.5 * (turn * 0.5 * t / LONG).cos()));
    // What was taken for colour is not brightness, as far as the filters for that let it through.
    let passed = |width: f64| (-0.5 * turn * turn * width * width).exp();
    let wave = (1.0 + lift) * passed(fine) - lift * passed(coarse);
    std::array::from_fn(|i| {
        let (along, across) = (2.0 * colour[i] * (turn * at[i]).cos(), 2.0 * colour[i] * (turn * at[i]).sin());
        [(1.0 + lift) * near[i] - lift * wide[i] - wave * along, along, across].map(|v| v as f32)
    })
}

/// The reach of a raised cosine that smears as much as Gauss curves of these widths, one after the other, and as raised
/// cosines of these reaches
fn reach(widths: &[f32], reaches: &[f32]) -> f32 {
    // The mean square of one that reaches 1
    const OF_ONE: f32 = 1.0 / 3.0 - 2.0 / (std::f32::consts::PI * std::f32::consts::PI);
    (widths.iter().map(|w| w * w).sum::<f32>() / OF_ONE + reaches.iter().map(|r| r * r).sum::<f32>()).sqrt()
}

impl Signal {
    /// How far the console smears brightness and colour; at least as far as the signal's samples can tell, which are so far
    /// apart
    pub fn smears(&self, step: f32) -> [f32; 2] {
        [self.luma, self.chroma].map(|w| reach(&[w.max(0.4 * step)], &[]))
    }

    /// For S-Video and RGB: brightness, what its edges are lifted against, and colour, with what the TV does
    pub fn reaches(&self, cable: Cable) -> [f32; 3] {
        if cable == Rgb { [reach(&[0.135], &[]); 3] } else { [reach(&[self.luma, 0.14], &[]), reach(&[self.luma, 0.3], &[]), reach(&[self.chroma], &[2.0])] }
    }

    /// What is taken as one pixel of a picture so wide, in cycles: several, if they are far finer than can be seen
    pub fn cell(&self, width: u32) -> f32 {
        let one = self.cycles / width.max(1) as f32;
        one * (0.124 / one).ceil().max(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks() {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "{a} {b}");
        let of = |system, size| signal(system, size, false);
        // All of these fill the same part of a line.
        for (system, size) in [("nes", (256, 240)), ("snes", (256, 224)), ("snes", (512, 448)), ("megadrive", (320, 224)), ("megadrive", (256, 224)), ("psx", (368, 240)), ("saturn", (320, 224))] {
            near(of(system, size).cycles, 170.667);
        }
        near(of("saturn", (704, 480)).cycles, 176.0);
        near(of("n64", (640, 240)).cycles, 188.235);
        near(of("a2600", (160, 228)).cycles, 160.0);
        assert_eq!((of("snes", (512, 448)).rows, of("snes", (256, 239)).rows), (2, 1));
        // Three kinds: each line the same, a third further, or half
        near(of("megadrive", (320, 224)).line, 0.0);
        near(of("nes", (256, 240)).line, 0.333);
        near(of("n64", (640, 240)).line, 0.5);
        near(of("psx", (320, 240)).line, 0.533);
        // The NES begins at two places by turns.
        let nes = of("nes", (256, 240));
        assert!(nes.start(0) == nes.start(2) && nes.start(1) != nes.start(2) && nes.start(7) < 1.0);
        near(signal("snes", (256, 239), true).cycles, 213.33);
    }

    #[test]
    fn filters() {
        for cable in [Rf, Composite] {
            for step in [0.117, 0.125, 0.156] {
                let filter = filter(cable, step);
                let sum = |of: usize, wave: &dyn Fn(f32) -> f32| filter.iter().enumerate().map(|(i, f)| f[of] * wave((i as f32 - MIDDLE as f32) * step * std::f32::consts::TAU)).sum::<f32>();
                let near = |a: f32, b: f32| assert!((a - b).abs() < 0.02, "{a} {b}");
                // Even brightness stays as it is, and is no colour. Even colour is all colour, and no brightness.
                near(sum(0, &|_| 1.0), 1.0);
                near(sum(1, &|_| 1.0), 0.0);
                near(sum(0, &f32::cos), 0.0);
                near(sum(1, &f32::cos), 1.0);
                near(sum(2, &f32::sin), 1.0);
                near(sum(2, &f32::cos), 0.0);
            }
        }
    }

    #[test]
    fn consoles() {
        for system in ["a2600", "nes", "snes", "megadrive", "n64", "psx", "saturn"] {
            let console = console(system).unwrap();
            assert!(console.cables.contains(&console.usual) && console.cables.contains(&Rf));
        }
        assert!(console("gba").is_none());
        assert!(Cable::ALL.iter().all(|c| Cable::of(c.id()) == Some(*c)));
    }
}
