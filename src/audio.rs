//! Sound output. As in RetroArch, the resampler's ratio is nudged by at most half a percent to
//! keep the output buffer half full, which absorbs the difference between the display's clock,
//! the core's and the sound card's ("dynamic rate control").
use crate::sdl::{Queue, Sdl};
use std::time::{Duration, Instant};

pub const DEVICE_RATE: i32 = 48000;
/// RetroArch's DEFAULT_OUT_LATENCY.
const LATENCY_MS: u32 = 64;
/// RetroArch's DEFAULT_RATE_CONTROL_DELTA.
const RATE_CONTROL_DELTA: f64 = 0.005;

/// How much more (or less) to output, given the free part of a buffer.
fn rate_adjust(free: usize, capacity: usize) -> f64 {
    let half = capacity as f64 / 2.0;
    1.0 + RATE_CONTROL_DELTA * ((free.min(capacity) as f64 - half) / half)
}

pub struct Audio {
    queue: Option<Queue>,
    out_rate: f64,
    /// What the core produces per second at the speed it is being run.
    in_rate: f64,
    /// In frames.
    capacity: usize,
    resampler: Resampler,
    out: Vec<f32>,
}

impl Audio {
    /// Without a sound device the game runs silently.
    pub fn open(sdl: &Sdl) -> Audio {
        let queue = Queue::open(sdl).map_err(|e| eprintln!("no sound: {e}")).ok();
        let out_rate = DEVICE_RATE as f64;
        let mut audio = Audio { queue, out_rate, in_rate: out_rate, capacity: 0, resampler: Resampler::new(1.0), out: Vec::new() };
        audio.set_latency(0);
        audio
    }

    pub fn set_latency(&mut self, min_ms: u32) {
        self.capacity = (self.out_rate * LATENCY_MS.max(min_ms) as f64 / 1000.0) as usize;
    }

    pub fn set_input_rate(&mut self, rate: f64) {
        if rate != self.in_rate && rate > 0.0 {
            self.in_rate = rate;
            self.resampler = Resampler::new(self.out_rate / rate);
        }
    }

    fn queued(&self) -> usize {
        self.queue.as_ref().map_or(0, Queue::queued)
    }

    /// Drops what was not heard yet. Returns how long that is, in seconds.
    pub fn clear(&mut self) -> f64 {
        let left = self.queued() as f64 / self.out_rate;
        if let Some(queue) = &self.queue {
            queue.clear();
        }
        left
    }

    /// Percent full; None without sound.
    pub fn occupancy(&self) -> Option<u32> {
        self.queue.as_ref()?;
        Some((self.queued().min(self.capacity) * 100 / self.capacity) as u32)
    }

    /// Queues one frame's sound. Returns true if it had to wait for room, meaning that the
    /// sound card and not the display is setting the pace.
    pub fn write(&mut self, samples: &[i16]) -> bool {
        if self.queue.is_none() || samples.is_empty() {
            return false;
        }
        if self.queued() == 0 {
            // Starting, or ran dry: begin at the level that rate control aims for.
            self.push(&vec![0.0; self.capacity / 2 * 2]);
        }
        let adjust = rate_adjust(self.capacity.saturating_sub(self.queued()), self.capacity);
        let mut out = std::mem::take(&mut self.out);
        out.clear();
        self.resampler.process(samples, self.in_rate / (self.out_rate * adjust), &mut out);
        let mut waited = false;
        let started = Instant::now();
        while self.queued() + out.len() / 2 > self.capacity.max(out.len() / 2) {
            waited = true;
            if started.elapsed() > Duration::from_millis(1000) {
                eprintln!("the sound device has stopped; continuing without sound");
                self.queue = None;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.push(&out);
        self.out = out;
        waited
    }

    fn push(&mut self, samples: &[f32]) {
        if let Some(Err(e)) = self.queue.as_ref().map(|q| q.put(samples)) {
            eprintln!("no sound: {e}");
            self.queue = None;
        }
    }
}

/// Windowed-sinc interpolation of stereo sound at an arbitrary, changeable step.
struct Resampler {
    /// Input not yet left behind, in frames.
    input: Vec<[f32; 2]>,
    /// Where the next output frame lies in `input`.
    at: f64,
    /// Below 1 when reducing the rate, to filter what the output cannot carry.
    cutoff: f64,
    kernel: Vec<f32>,
}

const LOBES: usize = 16;
const PHASES: usize = 256;

impl Resampler {
    fn new(ratio: f64) -> Resampler {
        let cutoff = ratio.min(1.0) * 0.95;
        let kernel = (0..=LOBES * PHASES + 1).map(|i| {
            let x = i as f64 / PHASES as f64;
            let sinc = if i == 0 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
            let t = (x / LOBES as f64).min(1.0);
            (sinc * bessel_i0(8.0 * (1.0 - t * t).sqrt()) / bessel_i0(8.0)) as f32
        }).collect();
        let reach = Self::reach(cutoff);
        Resampler { input: vec![[0.0; 2]; reach], at: reach as f64, cutoff, kernel }
    }

    fn reach(cutoff: f64) -> usize {
        (LOBES as f64 / cutoff).ceil() as usize
    }

    /// `step`: input frames per output frame.
    fn process(&mut self, samples: &[i16], step: f64, out: &mut Vec<f32>) {
        self.input.extend(samples.chunks_exact(2).map(|s| [s[0] as f32 / 32768.0, s[1] as f32 / 32768.0]));
        let reach = Self::reach(self.cutoff);
        while self.at as usize + reach < self.input.len() {
            let centre = self.at as usize;
            let from = (centre + 1).saturating_sub(reach);
            let (mut left, mut right) = (0.0, 0.0);
            for (i, s) in self.input[from..=centre + reach].iter().enumerate() {
                let x = ((from + i) as f64 - self.at).abs() * self.cutoff * PHASES as f64;
                let phase = x as usize;
                if phase >= LOBES * PHASES {
                    continue;
                }
                let part = (x - phase as f64) as f32;
                let k = self.kernel[phase] * (1.0 - part) + self.kernel[phase + 1] * part;
                left += s[0] * k;
                right += s[1] * k;
            }
            let gain = self.cutoff as f32;
            out.extend([(left * gain).clamp(-1.0, 1.0), (right * gain).clamp(-1.0, 1.0)]);
            self.at += step;
        }
        let done = (self.at as usize).saturating_sub(reach).min(self.input.len());
        self.input.drain(..done);
        self.at -= done as f64;
    }
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / 2.0 / k as f64).powi(2);
        sum += term;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_aims_for_half_full() {
        assert_eq!(rate_adjust(500, 1000), 1.0);
        assert_eq!(rate_adjust(1000, 1000), 1.005);
        assert_eq!(rate_adjust(0, 1000), 0.995);
        assert_eq!(rate_adjust(5000, 1000), 1.005);
    }

    /// Two minutes of a sound card 0.1% off, as with a 59.94 Hz display taken for 60 Hz. (Much
    /// further off, writes start to wait for room, which `write` reports.)
    #[test]
    fn control_holds_the_buffer_against_clock_drift() {
        let capacity = 3072;
        for device_rate in [47952.0, 48000.0, 48048.0f64] {
            let (mut fill, mut played, mut owed) = (capacity as f64 / 2.0, 0.0, 0.0);
            for frame in 0..7200 {
                let free = capacity - fill as usize;
                fill += 800.0 * rate_adjust(free, capacity);
                assert!(fill <= capacity as f64, "{device_rate}: full at frame {frame}");
                owed += device_rate / 60.0;
                while played + 512.0 <= owed {
                    played += 512.0;
                    fill -= 512.0;
                }
                assert!(fill > 0.0, "{device_rate}: empty at frame {frame}");
            }
        }
    }

    #[test]
    fn a_tone_survives_resampling() {
        for in_rate in [32000.0, 44100.0, 65536.0, 384000.0f64] {
            let tone = |n: usize, rate: f64| (n as f64 * 1000.0 * std::f64::consts::TAU / rate).sin() * 0.5;
            let input: Vec<i16> = (0..in_rate as usize).flat_map(|n| [(tone(n, in_rate) * 32768.0) as i16; 2]).collect();
            let mut r = Resampler::new(48000.0 / in_rate);
            let mut out = Vec::new();
            for part in input.chunks(1470) {
                r.process(part, in_rate / 48000.0, &mut out);
            }
            let frames = out.len() / 2;
            assert!((47900..=48000).contains(&frames), "{in_rate}: {frames}");
            for n in 1000..40000 {
                assert!((out[n * 2] as f64 - tone(n, 48000.0)).abs() < 0.002, "{in_rate}: frame {n}");
            }
        }
    }
}
