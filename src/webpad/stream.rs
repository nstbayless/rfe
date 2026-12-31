//! The game's picture for the pages of `webpad`. There is one for each of the console's screens that somebody wants to
//! see, and none otherwise; it is encoded once, in a thread of its own, and all of them get the same bytes. JPEGs: a
//! browser only decodes video as it comes on pages with https.
use super::Rate;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The console's only screen or the upper one, and the lower one
pub const DISPLAYS: usize = 2;

/// A picture as it comes
#[derive(Debug, PartialEq)]
pub struct Raw {
    /// RGBA lines from the top
    pub pixels: Vec<u8>,
    pub size: (u32, u32),
    /// It is still to be made so many times smaller.
    pub shrink: u32,
    /// By so many quarters, counter-clockwise
    pub rotation: u32,
}

/// What pages get, with what their connection has around it
pub type Encoded = Arc<Vec<u8>>;

struct Making {
    rate: Rate,
    scale: u32,
    /// The game's frames since the last that was taken, and when that was
    passed: u32,
    taken: Option<Instant>,
}

#[derive(Default)]
struct Jobs {
    /// Only the newest is worth it.
    raw: [Option<Raw>; DISPLAYS],
    done: bool,
}

pub struct Stream {
    /// A bit for each display that somebody shows
    wanted: AtomicU8,
    /// Those that nobody has a picture of yet: it does not wait for the next frame.
    needed: AtomicU8,
    making: Mutex<Making>,
    jobs: Mutex<Jobs>,
    wake: Condvar,
    /// For those who come later, as a picture that stays the same is not sent again
    last: Mutex<[Option<(u32, Encoded)>; DISPLAYS]>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Stream {
    pub fn new() -> Stream {
        Stream { wanted: AtomicU8::new(0), needed: AtomicU8::new(0), making: Mutex::new(Making { rate: Rate::Each(1), scale: 1, passed: 0, taken: None }), jobs: Default::default(), wake: Condvar::new(), last: Default::default() }
    }

    pub fn set(&self, rate: Rate, scale: u32) {
        let mut m = lock(&self.making);
        if (m.rate, m.scale) != (rate, scale) {
            (m.rate, m.scale, m.taken) = (rate, scale, None);
            self.needed.store(self.wanted.load(Relaxed), Relaxed);
        }
    }

    /// `displays`: a bit for each
    pub fn want(&self, displays: u8) {
        let new = displays & !self.wanted.swap(displays, Relaxed);
        if new != 0 {
            let mut last = lock(&self.last);
            (0..DISPLAYS).filter(|d| new >> d & 1 == 1).for_each(|d| last[d] = None);
            self.needed.fetch_or(new, Relaxed);
        }
    }

    pub fn last(&self, display: usize) -> Option<Encoded> {
        lock(&self.last)[display].as_ref().map(|l| l.1.clone())
    }

    /// Which displays this frame of the game is to be taken of, as bits, and how many times smaller. `fresh`: it is another
    /// picture than the last.
    pub fn due(&self, fresh: bool) -> (u8, u32) {
        let wanted = self.wanted.load(Relaxed);
        if wanted == 0 {
            return (0, 1);
        }
        let mut m = lock(&self.making);
        m.passed += 1;
        let due = m.taken.is_none_or(|t| match m.rate {
            Rate::Each(n) => m.passed >= n,
            Rate::Every(ms) => t.elapsed() >= Duration::from_millis(ms.into()),
        });
        let needed = self.needed.swap(0, Relaxed);
        if !(due && fresh) {
            return (needed & wanted, m.scale);
        }
        (m.passed, m.taken) = (0, Some(Instant::now()));
        (wanted, m.scale)
    }

    /// It could not be taken: the next one is.
    pub fn missed(&self, display: usize) {
        self.needed.fetch_or(1 << display, Relaxed);
    }

    pub fn put(&self, display: usize, raw: Raw) {
        lock(&self.jobs).raw[display] = Some(raw);
        self.wake.notify_one();
    }

    pub fn finish(&self) {
        lock(&self.jobs).done = true;
        self.wake.notify_one();
    }

    /// The thread that encodes; `give` hands out what it made.
    pub fn run(&self, give: impl Fn(usize, &Encoded)) {
        loop {
            let mut jobs = lock(&self.jobs);
            while !jobs.done && jobs.raw.iter().all(Option::is_none) {
                jobs = self.wake.wait(jobs).unwrap_or_else(|e| e.into_inner());
            }
            if jobs.done {
                return;
            }
            let all = std::mem::take(&mut jobs.raw);
            drop(jobs);
            for (display, raw) in all.into_iter().enumerate().filter_map(|(d, r)| Some((d, r?))) {
                if self.wanted.load(Relaxed) >> display & 1 == 0 {
                    continue;
                }
                let sum = crc32fast::hash(&raw.pixels) ^ raw.shrink;
                if lock(&self.last)[display].as_ref().is_some_and(|l| l.0 == sum) {
                    continue;
                }
                match encode(&raw) {
                    Ok(jpeg) => {
                        let made: Encoded = Arc::new(super::server::frame(2, &[&[2, display as u8], &jpeg]));
                        lock(&self.last)[display] = Some((sum, made.clone()));
                        give(display, &made);
                    }
                    Err(e) => eprintln!("rfe: HTTP gamepad: {e}"),
                }
            }
        }
    }
}

/// Each pixel is the mean of those that it stands for.
fn shrunk(pixels: &[u8], (w, h): (u32, u32), by: u32) -> (Vec<u8>, (u32, u32)) {
    let size = ((w / by).max(1), (h / by).max(1));
    let (by_x, by_y) = (by.min(w) as usize, by.min(h) as usize);
    let mut out = Vec::with_capacity((size.0 * size.1 * 4) as usize);
    for y in 0..size.1 as usize {
        for x in 0..size.0 as usize {
            let mut sum = [0u32; 3];
            for line in 0..by_y {
                let from = ((y * by_y + line) * w as usize + x * by_x) * 4;
                for p in pixels[from..from + by_x * 4].chunks_exact(4) {
                    (0..3).for_each(|c| sum[c] += p[c] as u32);
                }
            }
            let [r, g, b] = sum.map(|s| (s / (by_x * by_y) as u32) as u8);
            out.extend([r, g, b, 255]);
        }
    }
    (out, size)
}

/// By so many quarters, counter-clockwise
fn turned(pixels: &[u8], (w, h): (u32, u32), rotation: u32) -> (Vec<u8>, (u32, u32)) {
    let size = if rotation % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(pixels.len());
    for y in 0..size.1 {
        for x in 0..size.0 {
            let (from_x, from_y) = match rotation % 4 {
                1 => (w - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                3 => (y, h - 1 - x),
                _ => (x, y),
            };
            let at = (from_y * w + from_x) as usize * 4;
            out.extend_from_slice(&pixels[at..at + 4]);
        }
    }
    (out, size)
}

fn encode(raw: &Raw) -> Result<Vec<u8>, String> {
    use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
    let (mut pixels, mut size) = (std::borrow::Cow::Borrowed(&raw.pixels), raw.size);
    if raw.shrink > 1 {
        let (p, s) = shrunk(&pixels, size, raw.shrink);
        (pixels, size) = (std::borrow::Cow::Owned(p), s);
    }
    if raw.rotation % 4 != 0 {
        let (p, s) = turned(&pixels, size, raw.rotation);
        (pixels, size) = (std::borrow::Cow::Owned(p), s);
    }
    // Small ones are drawn pixel by pixel, where half of the colours would show, and cost little.
    let small = size.0 * size.1 <= 400 * 256;
    let mut out = Vec::with_capacity(64 << 10);
    let mut encoder = Encoder::new(&mut out, if small { 88 } else { 80 });
    encoder.set_sampling_factor(if small { SamplingFactor::F_1_1 } else { SamplingFactor::F_2_2 });
    let (Ok(w), Ok(h)) = (size.0.try_into(), size.1.try_into()) else { return Err(format!("{size:?}")) };
    encoder.encode(&pixels, w, h, ColorType::Rgba).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(value: u8) -> Raw {
        Raw { pixels: [value, 0, 0, 255].repeat(64), size: (8, 8), shrink: 1, rotation: 0 }
    }

    #[test]
    fn only_what_is_wanted() {
        let s = Stream::new();
        assert_eq!(s.due(true), (0, 1));
        s.set(Rate::Each(3), 2);
        s.want(0b10);
        // The first at once, and then each third
        assert_eq!((0..7).map(|_| s.due(true).0).collect::<Vec<_>>(), [2, 0, 0, 2, 0, 0, 2]);
        // Another display is not kept waiting, nor for another picture.
        s.want(0b11);
        assert_eq!((s.due(false), s.due(false)), ((1, 2), (0, 2)));
        s.missed(1);
        assert_eq!(s.due(false).0, 2);
        s.set(Rate::Every(60_000), 1);
        assert_eq!((s.due(true), s.due(true)), ((3, 1), (0, 1)));
    }

    #[test]
    fn made_once() {
        let s = Arc::new(Stream::new());
        s.want(1);
        let made = Arc::new(Mutex::new(Vec::new()));
        let thread = std::thread::spawn({
            let (s, made) = (s.clone(), made.clone());
            move || s.run(|d, e| made.lock().unwrap().push((d, e.clone())))
        });
        let until = |n: usize| (0..500).any(|_| { std::thread::sleep(Duration::from_millis(2)); made.lock().unwrap().len() >= n });
        s.put(0, raw(10));
        assert!(until(1));
        // Nobody wants the other one, and the same again is nothing new.
        s.put(1, raw(10));
        s.put(0, raw(10));
        std::thread::sleep(Duration::from_millis(50));
        s.put(0, raw(200));
        assert!(until(2));
        s.finish();
        thread.join().unwrap();
        let made = made.lock().unwrap();
        assert_eq!(made.iter().map(|m| m.0).collect::<Vec<_>>(), [0, 0]);
        assert!(Arc::ptr_eq(&s.last(0).unwrap(), &made[1].1));
        s.want(0);
        s.want(1);
        assert!(s.last(0).is_none());
    }

    #[test]
    fn smaller_and_turned() {
        let pixels: Vec<u8> = (0..8).flat_map(|i| [i * 10, 0, 0, 255]).collect();
        // 0 1 2 3
        // 4 5 6 7
        assert_eq!(shrunk(&pixels, (4, 2), 2), (vec![25, 0, 0, 255, 45, 0, 0, 255], (2, 1)));
        assert_eq!(shrunk(&pixels, (4, 2), 8).1, (1, 1));
        let reds = |r: u32| { let (p, s) = turned(&pixels, (4, 2), r); (p.chunks(4).map(|p| p[0] / 10).collect::<Vec<_>>(), s) };
        assert_eq!(reds(1), (vec![3, 7, 2, 6, 1, 5, 0, 4], (2, 4)));
        assert_eq!(reds(2), (vec![7, 6, 5, 4, 3, 2, 1, 0], (4, 2)));
        assert_eq!(reds(3), (vec![4, 0, 5, 1, 6, 2, 7, 3], (2, 4)));
        let jpeg = encode(&Raw { shrink: 2, rotation: 1, ..raw(200) }).unwrap();
        let back = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        assert!(back.dimensions() == (4, 4) && back.get_pixel(2, 2).0[0].abs_diff(200) < 5);
    }

    /// Not a test: how long it takes. `cargo test --release encoding_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn encoding_speed() {
        for size in [(256, 192), (400, 240), (640, 480), (1280, 960)] {
            let pixels = (0..size.0 * size.1).flat_map(|i: u32| { let (x, y) = (i % size.0, i / size.0); [(x * 3) as u8, (y * 2 ^ x / 7) as u8, ((x / 16 + y / 16) % 2 * 200) as u8, 255] }).collect();
            let raw = Raw { pixels, size, shrink: 1, rotation: 0 };
            let start = Instant::now();
            let made = (0..100).map(|_| encode(&raw).unwrap().len()).max();
            println!("{size:?}: {:.2} ms, {} KiB", start.elapsed().as_secs_f64() * 10.0, made.unwrap() / 1024);
        }
    }
}
