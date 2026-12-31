//! Hides that a game is too slow for its sound ("Mask audio popping"). If it stays behind (`Lag`), the sound is slowed down as
//! much, before there is none left. That cannot be known of a single long frame: then what was heard last goes on, and fades
//! (`Filler`).
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The speed is measured over so long, for the pitch to stay the same while a game is steadily late.
const WINDOW: Duration = Duration::from_secs(3);
/// A frame that takes longer is a hitch, and says nothing about the speed.
const HITCH: Duration = Duration::from_millis(100);
/// The sound is never slowed down by more than this. It would be heard, and helps no more.
const MOST: f64 = 0.06;
/// Less is what `audio::rate_adjust` is for.
const LEAST: f64 = 0.004;
/// How much more while the buffer is empty, until the speed is known and to fill it again
const LOW: f64 = 0.05;

/// By how much the game is too slow
#[derive(Default)]
pub struct Lag {
    /// When a frame's sound came, and by how many seconds it was too short for the time since the one before
    late: VecDeque<(Instant, f64)>,
    last: Option<Instant>,
    /// How full the buffer was lately, 1 being what is aimed for
    level: Option<f64>,
    /// The last result: the pitch is not to jump.
    longer: f64,
}

impl Lag {
    /// Some sound came. The result is how much longer it should be made. `seconds`: how long it is; `level`: how full the
    /// buffer is without it, 1 being what is aimed for, and 2 the most
    pub fn note(&mut self, now: Instant, seconds: f64, level: f64) -> f64 {
        let since = self.last.replace(now).map(|l| now.saturating_duration_since(l));
        match since {
            Some(since) if since < HITCH => self.late.push_back((now, since.as_secs_f64() - seconds)),
            _ => self.late.clear(),
        }
        while self.late.front().is_some_and(|l| now.saturating_duration_since(l.0) > WINDOW) {
            self.late.pop_front();
        }
        let before = *self.level.get_or_insert(1.0);
        let smooth = before + (level - before) * (seconds / 0.3).min(1.0);
        self.level = Some(smooth);
        let behind = self.late.iter().map(|l| l.1).sum::<f64>() / WINDOW.as_secs_f64();
        let wanted = if behind < LEAST { 0.0 } else { behind } + LOW * (1.0 - smooth).max(0.0);
        // Never so much that the buffer gets full: the game would wait for it, and be too slow for that reason.
        let wanted = wanted.min(MOST) * ((1.5 - smooth) * 2.0).clamp(0.0, 1.0);
        self.longer += (wanted - self.longer) * (seconds / 0.3).min(1.0);
        self.longer
    }
}

/// The piece that is repeated is as long as the sound fits together best, in samples at 48 kHz: longer than one wave, or it buzzes
const SHORTEST: usize = 480;
const LONGEST: usize = 1440;
/// So much is compared for that.
const COMPARED: usize = 480;
/// Between two repetitions one goes over into the other.
const SEAM: usize = 192;
/// So long the sound goes on as loud as before, and then it fades.
const LOUD: usize = 960;
const FADES: usize = 1920;
/// When there is sound again, it fades in for so long: a millisecond.
pub const RETURN: usize = 48;
const KEPT: usize = LONGEST + COMPARED + SEAM;

type Frame = [f32; 2];

struct Repeat {
    piece: Vec<Frame>,
    at: usize,
    /// What is between the last sample and the first of the piece
    step: Frame,
}

/// Makes up sound where there is none.
#[derive(Default)]
pub struct Filler {
    pub on: bool,
    /// What was given to the sound device last
    heard: Vec<Frame>,
    repeat: Option<Repeat>,
}

impl Filler {
    /// Is there anything that could go on?
    pub fn has_heard(&self) -> bool {
        self.heard.len() == KEPT
    }

    /// Since the last sound of the game something was made up.
    pub fn fills(&self) -> bool {
        self.repeat.is_some()
    }

    /// This is about to be heard, after everything before it. It is changed at its beginning if something was made up before.
    pub fn goes_on(&mut self, sound: &mut [f32]) {
        if self.repeat.is_some() {
            let count = RETURN.min(sound.len() / 2);
            let mut made = Vec::with_capacity(count * 2);
            self.fill(count, &mut made);
            for (n, (new, old)) in sound.chunks_exact_mut(2).zip(made.chunks_exact(2)).enumerate() {
                let part = (n + 1) as f32 / (count + 1) as f32;
                (new[0], new[1]) = (new[0] * part + old[0] * (1.0 - part), new[1] * part + old[1] * (1.0 - part));
            }
            self.repeat = None;
        }
        let frames = sound.len() / 2;
        self.heard.extend(sound.chunks_exact(2).skip(frames.saturating_sub(KEPT)).map(|s| [s[0], s[1]]));
        let over = self.heard.len().saturating_sub(KEPT);
        self.heard.drain(..over);
    }

    /// So many more frames of what goes on from what was heard last
    pub fn fill(&mut self, frames: usize, out: &mut Vec<f32>) {
        if !self.has_heard() {
            out.extend(std::iter::repeat_n(0.0, frames * 2));
            return;
        }
        let heard = &self.heard;
        let repeat = self.repeat.get_or_insert_with(|| Repeat::of(heard));
        for _ in 0..frames {
            let at = repeat.at;
            repeat.at += 1;
            let loud = 1.0 - (at.saturating_sub(LOUD) as f32 / FADES as f32).min(1.0);
            // Without a corner at either end
            let loud = loud * loud * (3.0 - 2.0 * loud);
            let step = 1.0 - (at as f32 / SEAM as f32).min(1.0);
            let s = repeat.piece[at % repeat.piece.len()];
            out.extend([0, 1].map(|c| ((s[c] + repeat.step[c] * step) * loud).clamp(-1.0, 1.0)));
        }
    }

    /// Nothing of what was heard is to go on.
    pub fn forget(&mut self) {
        self.heard.clear();
        self.repeat = None;
    }
}

impl Repeat {
    fn of(heard: &[Frame]) -> Repeat {
        let end = heard.len();
        let mono: Vec<f32> = heard.iter().map(|s| s[0] + s[1]).collect();
        // How much what is `lag` before the end is like the end, up to 1
        let alike = |lag: usize, every: usize| {
            let (mut both, mut before) = (0.0, 1e-9);
            for n in (end - COMPARED..end).step_by(every) {
                both += mono[n] * mono[n - lag];
                before += mono[n - lag] * mono[n - lag];
            }
            both / f32::sqrt(before)
        };
        let all: Vec<(usize, f32)> = (SHORTEST..=LONGEST).step_by(2).map(|lag| (lag, alike(lag, 2))).collect();
        let most = all.iter().fold(0.0f32, |m, a| m.max(a.1));
        // If several are about as good, the longest: it repeats the least.
        let rough = all.iter().rev().find(|a| a.1 >= most * 0.97).map_or(LONGEST, |a| a.0);
        // Its neighbours may be on the way up to a better one.
        let near = rough.saturating_sub(24).max(SHORTEST)..=(rough + 24).min(LONGEST);
        let lag = near.map(|lag| (lag, alike(lag, 1))).max_by(|a, b| a.1.total_cmp(&b.1)).map_or(rough, |a| a.0);
        let mut piece = heard[end - lag..].to_vec();
        // Its end becomes what was before its beginning, which is then what comes next.
        for n in 0..SEAM {
            let part = (n + 1) as f32 / SEAM as f32;
            let before = heard[end - lag - SEAM + n];
            let s = &mut piece[lag - SEAM + n];
            *s = [0, 1].map(|c| s[c] * (1.0 - part) + before[c] * part);
        }
        let (last, before) = (heard[end - 1], heard[end - lag - 1]);
        Repeat { piece, at: 0, step: [0, 1].map(|c| last[c] - before[c]) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize) -> f32 {
        // A chord: 220, 277 and 330 Hz
        [220.0, 277.2, 329.6].iter().map(|hz| (n as f64 * hz * std::f64::consts::TAU / 48000.0).sin() as f32 * 0.25).sum()
    }

    fn play(from: usize, frames: usize) -> Vec<f32> {
        (from..from + frames).flat_map(|n| [tone(n), -tone(n)]).collect()
    }

    fn steepest(sound: &[f32]) -> f32 {
        sound.chunks_exact(2).zip(sound.chunks_exact(2).skip(1)).map(|(a, b)| (a[0] - b[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn a_hole_is_filled_without_a_click() {
        // Wherever the sound ends
        for end in (4800..5200).step_by(7) {
            let mut filler = Filler::default();
            let mut all = play(0, end);
            filler.goes_on(&mut all);
            // As the sound device asks for it
            for frames in [100, 512, 512, 1] {
                filler.fill(frames, &mut all);
            }
            assert!(filler.fills());
            let mut more = play(end, 800);
            filler.goes_on(&mut more);
            assert!(!filler.fills() && more[RETURN * 2..] == play(end, 800)[RETURN * 2..]);
            all.extend(more);
            let (usual, now) = (steepest(&play(0, 4800)), steepest(&all));
            assert!(now < usual * 1.4, "{end}: {now} {usual}");
            // It is still about as loud at first.
            assert!(all[end * 2..end * 2 + 1600].iter().fold(0.0f32, |m, s| m.max(s.abs())) > 0.45);
        }
    }

    #[test]
    fn it_ends_in_silence() {
        let mut filler = Filler::default();
        let mut none = Vec::new();
        filler.fill(100, &mut none);
        assert!(none == [0.0; 200] && !filler.fills());
        filler.goes_on(&mut play(0, 5000));
        let mut all = Vec::new();
        filler.fill(LOUD + FADES + 1000, &mut all);
        assert!(all[(LOUD + FADES) * 2..].iter().all(|s| *s == 0.0) && steepest(&all) < steepest(&play(0, 5000)) * 1.4);
        filler.forget();
        assert!(!filler.fills() && !filler.has_heard());
    }

    /// A game at so many frames a second instead of 60, for a minute. The result has the least that was in the buffer, and the
    /// lowest and highest stretch of the last 40 seconds.
    fn slow(fps: f64, masks: bool) -> (f64, f64, f64) {
        let (mut lag, start) = (Lag::default(), Instant::now());
        let (mut fill, mut least, mut low, mut high) = (0.032f64, 1.0f64, 1.0f64, 0.0f64);
        let mut shown = 0;
        for frame in 0..(fps * 60.0) as u32 {
            // The screen has 60, so that some frames stay for two.
            let next = (frame as f64 * 60.0 / fps) as u32;
            fill -= (next - shown) as f64 / 60.0;
            shown = next;
            least = least.min(fill);
            fill = fill.max(0.0);
            let usual = 0.005 * (0.032 - fill.min(0.064)) / 0.032;
            let more = if masks { lag.note(start + Duration::from_secs_f64(next as f64 / 60.0), 1.0 / 60.0, fill / 0.032) } else { 0.0 };
            fill += (1.0 + usual + more) / 60.0;
            assert!(!masks || fill < 0.064, "{fps}: {fill}");
            if next > 1200 {
                (low, high) = (low.min(more), high.max(more));
            }
        }
        (least, low, high)
    }

    #[test]
    fn a_slow_game_keeps_its_sound() {
        assert!(slow(58.5, false).0 < 0.0);
        for fps in [60.0, 59.5, 59.0, 58.5, 58.0, 57.0] {
            let (least, low, high) = slow(fps, true);
            // All the time about the same
            // The slowest are short of a little once, before it is known how slow they are.
            assert!(least > if fps < 58.0 { -0.008 } else { 0.0 } && high - low < 0.012 && (fps < 60.0 || high < 0.001), "{fps}: {least} {low} {high}");
        }
    }

    #[test]
    fn a_hitch_is_no_lag() {
        let (mut lag, mut now) = (Lag::default(), Instant::now());
        for frame in 0..300 {
            now += Duration::from_millis(if frame == 200 { 500 } else { 16 });
            assert_eq!(lag.note(now, 0.016, 1.0), 0.0);
        }
    }
}
