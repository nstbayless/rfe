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
    fn speed(&self) -> f64 {
        self.vsync.map_or(self.fps, |n| self.display_hz / n as f64)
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

#[cfg(test)]
mod tests {
    use super::*;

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
