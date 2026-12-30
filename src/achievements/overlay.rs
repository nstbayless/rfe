//! What is shown over the game: notices, one above the other at the bottom left, beside the game
//! if there is room, and for as long as they last what may be lost (bottom right), how far something is (top right) and the frames
//! per second and the values of leaderboards (top left). Drawn in a thread of its own, as that takes longer than a frame.
use crate::menu::{self, escape, Artist, Sprite};
use crate::video::Layer;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// How long a notice stays, and how long it takes to come and to go
const STAY: Duration = Duration::from_millis(5500);
const COME: f32 = 0.22;
const GO: f32 = 0.45;
/// More have to wait.
const AT_ONCE: usize = 3;
/// In the style sheet's pixels, of which the window is 800 high
const POPUP: (f32, f32) = (620.0, 136.0);
const BADGE: (f32, f32) = (62.0, 62.0);
const PROGRESS: (f32, f32) = (240.0, 72.0);
const FPS: (f32, f32) = (200.0, 32.0);
const TRACKER: (f32, f32) = (260.0, 46.0);
const EDGE: f32 = 18.0;
/// Beside the game: around a notice, how high one may be, and how wide it has to be
const THIN_EDGE: f32 = 8.0;
const THIN: (f32, f32) = (96.0, 400.0);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Popup {
    /// Above the title, smaller
    pub head: String,
    pub title: String,
    pub about: String,
    /// The address of a picture, or empty
    pub badge: String,
    pub gold: bool,
}

/// What is said about the speed, in the corner
#[derive(Clone, Debug, PartialEq)]
pub struct Speed {
    pub text: String,
    pub lockstep: Option<Lockstep>,
}

/// How netplay goes on now, in frames
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lockstep {
    pub delay: u64,
    /// How many were run again for this one. None: without rollback
    pub again: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Popup(u64),
    Challenge(u32),
    /// Above the trackers, and below it the delay in netplay, and how many frames were run again for this one
    Fps,
    Delay,
    Again(u64),
    Progress,
    Tracker(u32),
}

struct Job {
    key: Key,
    html: String,
    /// The address of the picture that `html` has at BADGE_HERE
    badge: String,
    size: (u32, u32),
    scale: f32,
}

const BADGE_HERE: &str = "{badge}";

struct Drawn {
    id: u64,
    size: (u32, u32),
    pixels: Arc<Vec<u8>>,
    /// How much at the top is empty
    clear: u32,
}

struct Notice {
    number: u64,
    what: Popup,
    /// Since when it is seen
    since: Option<Instant>,
}

pub struct Overlay {
    jobs: mpsc::Sender<Job>,
    done: mpsc::Receiver<(Key, Sprite)>,
    drawn: BTreeMap<Key, Drawn>,
    notices: VecDeque<Notice>,
    /// What each of the others shows: its markup, and its picture
    lasting: BTreeMap<Key, (String, String)>,
    /// Which of `Key::Again` is seen
    again: Option<u64>,
    size: (u32, u32),
    /// How much of it is left of the game
    beside: u32,
    /// Counts the pictures and the notices.
    count: u64,
}

fn picture(folder: &std::path::Path, url: &str) -> String {
    match (!url.is_empty()).then(|| crate::library::picture_now(folder, url)).flatten() {
        Some(file) => format!(r#"<img src="{}">"#, menu::picture_address(&file)),
        None => String::new(),
    }
}

impl Popup {
    fn html(&self, narrow: bool) -> String {
        let line = |class: &str, text: &str| if text.is_empty() { String::new() } else { format!(r#"<div class="{class}">{}</div>"#, escape(text)) };
        format!(
            r#"<div class="popup{}{}"><div class="mako-window">{BADGE_HERE}<div class="words">{}{}{}</div></div></div>"#,
            if self.gold { " gold" } else { "" }, if narrow { " narrow" } else { "" }, line("head", &self.head), line("title", &self.title), line("about", &self.about),
        )
    }
}

impl Overlay {
    /// `boxes`: where pictures are kept
    pub fn new(boxes: PathBuf) -> Overlay {
        let (jobs, wanted) = mpsc::channel::<Job>();
        let (out, done) = mpsc::channel();
        std::thread::spawn(move || {
            let mut artist = Artist::default();
            while let Ok(job) = wanted.recv() {
                let html = job.html.replace(BADGE_HERE, &picture(&boxes, &job.badge));
                if out.send((job.key, artist.draw(&html, job.size, job.scale))).is_err() {
                    return;
                }
            }
        });
        Overlay { jobs, done, drawn: BTreeMap::new(), notices: VecDeque::new(), lasting: BTreeMap::new(), again: None, size: (0, 0), beside: 0, count: 0 }
    }

    pub fn push(&mut self, what: Popup) {
        self.count += 1;
        self.notices.push_back(Notice { number: self.count, what: what.clone(), since: None });
        self.ask(Key::Popup(self.count), what.html(self.narrow().is_some()), what.badge, self.narrow().unwrap_or(POPUP));
    }

    /// How large a notice is that fits beside the game. None: there is too little room, or enough for a usual one
    fn narrow(&self) -> Option<(f32, f32)> {
        let width = self.beside as f32 / menu::scale(self.size) - 2.0 * THIN_EDGE;
        (THIN.0..POPUP.0).contains(&width).then_some((width.floor(), THIN.1))
    }

    fn ask(&self, key: Key, html: String, badge: String, size: (f32, f32)) {
        // Asked for anew once the window is there
        if self.size.1 > 0 {
            let scale = menu::scale(self.size);
            let size = (((size.0 * scale).ceil() as u32).min(self.size.0.saturating_sub((2.0 * EDGE * scale).ceil() as u32).max(1)), (size.1 * scale).ceil() as u32);
            let _ = self.jobs.send(Job { key, html, badge, size, scale });
        }
    }

    fn size_of(key: Key) -> (f32, f32) {
        match key {
            Key::Popup(_) => POPUP,
            Key::Challenge(_) => BADGE,
            Key::Fps | Key::Delay | Key::Again(_) => FPS,
            Key::Progress => PROGRESS,
            Key::Tracker(_) => TRACKER,
        }
    }

    fn set(&mut self, key: Key, what: Option<(String, String)>) {
        match what {
            Some(what) => {
                if self.lasting.get(&key) != Some(&what) {
                    self.ask(key, what.0.clone(), what.1.clone(), Self::size_of(key));
                    self.lasting.insert(key, what);
                }
            }
            None => {
                self.lasting.remove(&key);
                self.drawn.remove(&key);
            }
        }
    }

    pub fn challenge(&mut self, id: u32, badge: Option<String>) {
        self.set(Key::Challenge(id), badge.map(|b| (format!(r#"<div class="challenge">{BADGE_HERE}</div>"#), b)));
    }

    pub fn progress(&mut self, what: Option<(String, String)>) {
        self.set(Key::Progress, what.map(|(badge, text)| (format!(r#"<div class="measure"><div class="mako-window">{BADGE_HERE}<span>{}</span></div></div>"#, escape(&text)), badge)));
    }

    pub fn fps(&mut self, what: Option<Speed>) {
        let line = |t: &str| (format!(r#"<div class="fps"><span>{}</span></div>"#, escape(t)), String::new());
        let (text, lockstep) = what.map_or((None, None), |w| (Some(w.text), w.lockstep));
        self.set(Key::Fps, text.as_deref().map(line));
        self.set(Key::Delay, lockstep.map(|l| line(&format!("D.{}", l.delay))));
        self.again = lockstep.and_then(|l| l.again);
        // That is another one in every frame, so each is only drawn once.
        match self.again {
            Some(n) => self.set(Key::Again(n), Some(line(&format!("R.{n}")))),
            None => {
                self.lasting.retain(|k, _| !matches!(k, Key::Again(_)));
                self.drawn.retain(|k, _| !matches!(k, Key::Again(_)));
            }
        }
    }

    pub fn tracker(&mut self, id: u32, value: Option<String>) {
        self.set(Key::Tracker(id), value.map(|v| (format!(r#"<div class="tracker"><div class="mako-window">{}</div></div>"#, escape(&v)), String::new())));
    }

    pub fn clear_indicators(&mut self) {
        for key in self.lasting.keys().copied().filter(|k| !matches!(k, Key::Fps | Key::Delay | Key::Again(_))).collect::<Vec<_>>() {
            self.set(key, None);
        }
    }

    /// What is to be seen now, in a window of this size, of which so much is left of the game
    pub fn layers(&mut self, size: (u32, u32), beside: u32) -> Vec<Layer> {
        if (self.size, self.beside) != (size, beside) {
            (self.size, self.beside) = (size, beside);
            self.drawn.clear();
            // What is still being drawn is of the old size, but the new comes after it.
            for n in &self.notices {
                self.ask(Key::Popup(n.number), n.what.html(self.narrow().is_some()), n.what.badge.clone(), self.narrow().unwrap_or(POPUP));
            }
            for (key, what) in &self.lasting {
                self.ask(*key, what.0.clone(), what.1.clone(), Self::size_of(*key));
            }
        }
        for (key, sprite) in self.done.try_iter() {
            let wanted = match key {
                Key::Popup(number) => self.notices.iter().any(|n| n.number == number),
                key => self.lasting.contains_key(&key),
            };
            if wanted {
                self.count += 1;
                let clear = sprite.pixels.iter().position(|p| *p > 0).map_or(0, |i| i as u32 / 4 / sprite.size.0.max(1));
                self.drawn.insert(key, Drawn { id: self.count, size: sprite.size, pixels: Arc::new(sprite.pixels), clear });
            }
        }
        self.notices.retain(|n| n.since.is_none_or(|s| s.elapsed() < STAY));
        let current: Vec<u64> = self.notices.iter().map(|n| n.number).collect();
        self.drawn.retain(|k, _| if let Key::Popup(n) = k { current.contains(n) } else { true });

        let (scale, (width, height)) = (menu::scale(size), (size.0 as f32, size.1 as f32));
        let edge = EDGE * scale;
        let (left, low) = if self.narrow().is_some() { (THIN_EDGE * scale, THIN_EDGE * scale) } else { (edge, edge) };
        let mut layers = Vec::new();
        let mut put = |d: &Drawn, x: f32, y: f32, alpha: f32| layers.push(Layer { id: d.id, size: d.size, pixels: d.pixels.clone(), at: (x.round() as i32, y.round() as i32), alpha });
        // The newest is the lowest.
        let mut below = 0.0;
        let seen = self.notices.len().min(AT_ONCE);
        for notice in self.notices.iter_mut().take(seen).rev() {
            let Some(drawn) = self.drawn.get(&Key::Popup(notice.number)) else { continue };
            let age = notice.since.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
            let there = (age / COME).min(1.0) * ((STAY.as_secs_f32() - age) / GO).clamp(0.0, 1.0);
            let h = drawn.size.1 as f32;
            put(drawn, left, height - low - h - below + (1.0 - (age / COME).min(1.0)) * 0.3 * h, there);
            below += (h - drawn.clear as f32 + 0.4 * edge) * there;
        }
        let (mut across, mut down, mut corner) = (edge, edge, 0.0);
        let again = self.again;
        for (key, drawn) in &self.drawn {
            let (w, h) = (drawn.size.0 as f32, drawn.size.1 as f32);
            match key {
                Key::Popup(_) => {}
                Key::Challenge(_) => {
                    put(drawn, width - across - w, height - edge - h, 0.9);
                    across += w + 0.3 * edge;
                }
                Key::Again(n) if Some(*n) != again => {}
                // From top to bottom, as the keys are in that order
                Key::Fps | Key::Delay | Key::Again(_) => {
                    put(drawn, 0.0, corner, 1.0);
                    corner += h;
                    down = down.max(corner + 0.3 * edge);
                }
                Key::Progress => put(drawn, width - w - edge, edge, 0.9),
                Key::Tracker(_) => {
                    put(drawn, edge, down, 0.9);
                    down += h + 0.3 * edge;
                }
            }
        }
        layers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(o: &mut Overlay, size: (u32, u32), count: usize) -> Vec<Layer> {
        let start = Instant::now();
        loop {
            let layers = o.layers(size, 0);
            if layers.len() == count || start.elapsed() > Duration::from_secs(20) {
                return layers;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn layers_stay_in_the_window() {
        let mut o = Overlay::new(std::env::temp_dir().join("rfe-no-such-folder"));
        for n in 0..5 {
            o.push(Popup { title: format!("Notice {n}"), about: "a & b <c>".into(), ..Default::default() });
        }
        o.challenge(7, Some(String::new()));
        o.tracker(1, Some("0:12.34".into()));
        o.progress(Some((String::new(), "3/10".into())));
        for size in [(1280, 800), (640, 480), (300, 1000)] {
            let layers = settle(&mut o, size, 6);
            // Three notices at most
            assert_eq!(layers.len(), 6, "{size:?}");
            for l in &layers {
                assert_eq!(l.pixels.len(), (l.size.0 * l.size.1 * 4) as usize);
                assert!(l.at.0 + (l.size.0 as i32) <= size.0 as i32 && l.size.1 < size.1, "{:?} {:?}", l.at, l.size);
                if l.size.0 > 100 {
                    assert!(l.pixels.iter().any(|p| *p > 0));
                }
            }
        }
        // The frames per second are in the corner, above the trackers, and no indicator.
        o.fps(Some(Speed { text: "45.3/60".into(), lockstep: None }));
        let layers = settle(&mut o, (300, 1000), 7);
        let corner = layers.iter().find(|l| l.at == (0, 0)).unwrap();
        assert!(layers.len() == 7 && layers.iter().all(|l| l.at.1 == 0 || l.at.0 > 20 || l.at.1 >= corner.size.1 as i32));
        // In netplay with a line each for the delay and the rollback, of which only the last number is seen
        for again in [0, 3, 7] {
            o.fps(Some(Speed { text: "45.3/60".into(), lockstep: Some(Lockstep { delay: 2, again: Some(again) }) }));
            let layers = settle(&mut o, (300, 1000), 9);
            let lines: Vec<_> = layers.iter().filter(|l| l.at.0 == 0).map(|l| l.at.1).collect();
            assert!(lines == [0, corner.size.1 as i32, 2 * corner.size.1 as i32], "{lines:?}");
        }
        o.fps(Some(Speed { text: "45.3/60".into(), lockstep: None }));
        o.clear_indicators();
        assert_eq!(o.layers((300, 1000), 0).len(), 4);
        o.fps(None);
        assert_eq!(o.layers((300, 1000), 0).len(), 3);
        // The others come once those are gone.
        o.notices.iter_mut().for_each(|n| if n.since.is_some() { n.since = Instant::now().checked_sub(STAY) });
        assert_eq!(settle(&mut o, (300, 1000), 2).len(), 2);
    }

    #[test]
    fn beside_the_game() {
        let mut o = Overlay::new(std::env::temp_dir().join("rfe-no-such-folder"));
        o.push(Popup { title: "Final Fantasy Tactics Advance".into(), about: "Download complete".into(), ..Default::default() });
        // 4:3 in 16:9
        let there = |o: &mut Overlay, size, bar| {
            let start = Instant::now();
            while o.layers(size, bar).is_empty() && start.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let l = o.layers(size, bar).remove(0);
            (l.at.0, l.at.0 + l.size.0 as i32)
        };
        let (from, to) = there(&mut o, (1920, 1080), 240);
        assert!(from > 0 && from < 20 && to < 240 && to > 200, "{from} {to}");
        // Too little room, and more than enough
        assert!(there(&mut o, (1280, 960), 20).1 > 600);
        assert!((600..1400).contains(&there(&mut o, (3000, 800), 1400).1));
    }

    #[test]
    fn same_value_is_not_drawn_again() {
        let mut o = Overlay::new(std::env::temp_dir().join("rfe-no-such-folder"));
        o.layers((800, 600), 0);
        o.tracker(1, Some("5".into()));
        let first = settle(&mut o, (800, 600), 1)[0].id;
        o.tracker(1, Some("5".into()));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(o.layers((800, 600), 0)[0].id, first);
        o.tracker(1, None);
        assert!(o.layers((800, 600), 0).is_empty());
    }
}
