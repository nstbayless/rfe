//! What sets the speed of the game. Follows RetroArch's run loop: if the display can show the
//! core's frames at (nearly) the right rate, vsync does and the sound is stretched to match;
//! otherwise a timer does, at the core's own rate.
use std::time::{Duration, Instant};

/// RetroArch's DEFAULT_MAX_TIMING_SKEW.
const MAX_TIMING_SKEW: f64 = 0.05;
const MAX_SWAP_INTERVAL: u32 = 4;
/// How many frames to judge by whether vsync really holds the loop.
const TRIAL: u32 = 120;

/// How many display refreshes each frame is shown for, if that is close enough to the right
/// speed; None if the display cannot pace the game.
fn swap_interval(display_hz: f64, fps: f64) -> Option<u32> {
    if display_hz <= 0.0 || fps <= 0.0 {
        return None;
    }
    let interval = (display_hz / fps).round().clamp(1.0, MAX_SWAP_INTERVAL as f64);
    let skew = (1.0 - fps / (display_hz / interval)).abs();
    (skew <= MAX_TIMING_SKEW).then_some(interval as u32)
}

pub struct Pacer {
    fps: f64,
    sample_rate: f64,
    display_hz: f64,
    /// Swap interval while vsync paces.
    vsync: Option<u32>,
    due: Instant,
    /// How early to stop sleeping and spin, learnt from how late sleeps end.
    margin: Duration,
    trial_started: Instant,
    trial_frames: u32,
    trial_waits: u32,
}

impl Pacer {
    pub fn new(display_hz: f64, fps: f64, sample_rate: f64) -> Pacer {
        let now = Instant::now();
        Pacer {
            fps: if fps > 0.0 { fps } else { 60.0 }, sample_rate, display_hz, vsync: swap_interval(display_hz, fps),
            due: now, margin: Duration::from_micros(500), trial_started: now, trial_frames: 0, trial_waits: 0,
        }
    }

    /// For SDL_GL_SetSwapInterval.
    pub fn swap_interval(&self) -> u32 {
        self.vsync.unwrap_or(0)
    }

    /// Frames per second the game is really run at.
    pub fn speed(&self) -> f64 {
        self.vsync.map_or(self.fps, |n| self.display_hz / n as f64)
    }

    /// Leaves out a frame. Returns how long that is.
    pub fn skip(&mut self) -> Duration {
        let period = Duration::from_secs_f64(1.0 / self.speed());
        self.due += period;
        period
    }

    /// Samples per second the core really produces at that speed.
    pub fn input_rate(&self) -> f64 {
        self.sample_rate * self.speed() / self.fps
    }

    /// Call after showing each frame. Returns true if the pacing changed.
    pub fn frame_done(&mut self, audio_waited: bool) -> bool {
        let now = Instant::now();
        if self.vsync.is_none() {
            self.wait(now);
            return false;
        }
        // Drivers, compositors and hidden windows can all make vsync not wait.
        self.trial_frames += 1;
        self.trial_waits += audio_waited as u32;
        if self.trial_frames < TRIAL {
            return false;
        }
        let expected = TRIAL as f64 / self.speed();
        let too_fast = (now - self.trial_started).as_secs_f64() < expected * 0.97 || self.trial_waits > TRIAL / 4;
        (self.trial_started, self.trial_frames, self.trial_waits) = (now, 0, 0);
        if too_fast {
            self.vsync = None;
            self.due = now;
        }
        too_fast
    }

    fn wait(&mut self, now: Instant) {
        let period = Duration::from_secs_f64(1.0 / self.fps);
        let due = self.due + period;
        if now >= due {
            // Slightly late frames are caught up on; after a stall the schedule starts anew.
            self.due = if now - due < period { due } else { now };
            return;
        }
        self.due = due;
        if let Some(sleep) = (due - now).checked_sub(self.margin).filter(|s| !s.is_zero()) {
            std::thread::sleep(sleep);
            let late = now.elapsed().saturating_sub(sleep);
            self.margin = if late > self.margin { late } else { self.margin - (self.margin - late) / 16 };
            self.margin = self.margin.min((period / 4).max(Duration::from_millis(2)));
        }
        while Instant::now() < due {
            std::hint::spin_loop();
        }
    }
}

/// For netplay: a frame that takes too long misses its turn on the screen, and with vsync that is never made up for. Each
/// device loses its own, and all wait for whoever is behind. So the game goes by the clock: when it stays a frame late, one
/// frame's picture is left out.
#[derive(Default)]
pub struct CatchUp {
    /// When the last frame should have been done
    due: Option<Instant>,
    /// How late the last ones were, in frames
    late: [f64; 3],
    /// How late it was when a picture was left out, and how many frames ago that is
    tried: Option<(f64, u32)>,
    /// So many frames it is not tried again, and so many the next time that it does not help
    rests: u32,
    longer: u32,
}

impl CatchUp {
    /// If it is later than so many frames, those are given up.
    const MOST: f64 = 8.0;

    /// A frame is done, but not shown yet. Is its picture to be left out? `speed`: frames a second. `may`: another frame can
    /// be run right after it.
    pub fn leaves_out(&mut self, now: Instant, speed: f64, may: bool) -> bool {
        let period = Duration::from_secs_f64(1.0 / speed.max(1.0));
        let due = self.due.map_or(now, |d| d + period);
        let late = now.saturating_duration_since(due).as_secs_f64() / period.as_secs_f64();
        if late > CatchUp::MOST {
            (self.due, self.late, self.tried) = (Some(now), [0.0; 3], None);
            return false;
        }
        // Nor is it ever ahead: that would hide the next one that is late.
        self.due = Some(due.min(now + period));
        self.late = [self.late[1], self.late[2], late];
        // One slow frame alone may be made up for by itself, if the screen has some in store.
        let late = self.late.into_iter().fold(f64::MAX, f64::min);
        self.rests = self.rests.saturating_sub(1);
        if let Some((before, ago)) = &mut self.tried {
            *ago += 1;
            let helped = late < *before - 0.5;
            // The time is gained little by little, by not waiting for the screen.
            if !helped && *ago < 12 || *ago < 4 {
                return false;
            }
            // Without any in store, or if the device is too slow for the game, it does not help.
            self.longer = if helped { 0 } else { (self.longer * 2).clamp(12, 3600) };
            (self.rests, self.tried) = (self.longer, None);
        }
        let leaves_out = may && self.rests == 0 && late > 0.9;
        if leaves_out {
            self.tried = Some((late, 0));
        }
        leaves_out
    }

    /// A frame was left out on purpose.
    pub fn wait_longer(&mut self, speed: f64) {
        self.due = self.due.map(|d| d + Duration::from_secs_f64(1.0 / speed.max(1.0)));
    }

    /// After a pause it begins anew.
    pub fn rest(&mut self) {
        (self.due, self.late, self.tried) = (None, [0.0; 3], None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_frames_are_caught_up() {
        // A screen with 60 Hz that has `store` pictures waiting, and frames that take `work` ms, but one in 40 `slow`
        let run = |work: f64, slow: f64, store: f64, may: bool| {
            let begun = Instant::now();
            let refresh = 1000.0 / 60.0;
            let (mut catch_up, mut t, mut shown, mut left_out) = (CatchUp::default(), 0.0f64, 0.0f64, 0);
            for n in 1..=6000 {
                t += if n % 40 == 0 { slow } else { work };
                if catch_up.leaves_out(begun + Duration::from_secs_f64(t / 1000.0), 60.0, may) {
                    left_out += 1;
                } else {
                    shown = ((t / refresh).ceil() * refresh).max(shown + refresh);
                    t = t.max(shown - store * refresh);
                }
            }
            (6_000_000.0 / t, left_out)
        };
        for store in [0.0, 1.0] {
            assert_eq!(run(9.0, 9.0, store, true).1, 0);
        }
        // It makes up for one slow frame by itself.
        assert_eq!(run(9.0, 25.0, 1.0, true).1, 0);
        let (before, after) = (run(14.0, 50.0, 1.0, false), run(14.0, 50.0, 1.0, true));
        // Most of what was lost is won back, and few of the 6000 pictures are missing for that. All of this is only reckoned,
        // so it does not depend on how fast the tests run.
        assert!(before.1 == 0 && 60.0 - after.0 < (60.0 - before.0) / 3.0 && after.1 < 600, "{before:?} {after:?}");
        // Where it does not help it is hardly tried: too slow, or nothing in store
        for (work, slow, store) in [(20.0, 20.0, 1.0), (14.0, 25.0, 0.0)] {
            let hopeless = run(work, slow, store, true);
            assert!(hopeless.1 < 20, "{hopeless:?}");
        }
    }

    #[test]
    fn swap_intervals() {
        assert_eq!(swap_interval(60.0, 60.0988), Some(1));
        assert_eq!(swap_interval(60.0, 59.7275), Some(1));
        assert_eq!(swap_interval(120.0, 60.0), Some(2));
        assert_eq!(swap_interval(144.0, 60.0), None);
        assert_eq!(swap_interval(60.0, 50.0), None);
        assert_eq!(swap_interval(100.0, 50.0), Some(2));
        assert_eq!(swap_interval(0.0, 60.0), None);
        assert_eq!(swap_interval(30.0, 60.0), None);
    }

    #[test]
    fn sound_is_stretched_only_under_vsync() {
        assert_eq!(Pacer::new(60.0, 50.0, 48000.0).input_rate(), 48000.0);
        let p = Pacer::new(60.0, 59.4, 32000.0);
        assert!((p.input_rate() - 32000.0 * 60.0 / 59.4).abs() < 1e-6);
    }

    #[test]
    fn the_timer_keeps_time() {
        let mut p = Pacer::new(0.0, 200.0, 48000.0);
        let start = Instant::now();
        (0..100).for_each(|_| assert!(!p.frame_done(false)));
        let took = start.elapsed().as_secs_f64();
        assert!((0.49..0.6).contains(&took), "{took}");
    }

    #[test]
    fn vsync_that_does_not_wait_is_given_up() {
        let mut p = Pacer::new(60.0, 60.0, 48000.0);
        assert!((0..TRIAL).any(|_| p.frame_done(false)));
        assert_eq!(p.swap_interval(), 0);
    }
}
