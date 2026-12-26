//! A manual as a book to leaf through, for big picture mode: how its pages lie, where one looks at, and its
//! picture. That is worked out for each pixel by itself, as a shader would, on all processors.
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::object::{Dict, Name};
use hayro::hayro_syntax::Pdf;
use sha1::{Digest, Sha1};
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
use std::collections::HashMap;
use std::f32::consts::PI;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long a page takes to turn, and when there is another one waiting
const TURN: Duration = Duration::from_millis(720);
const HASTE: Duration = Duration::from_millis(330);
/// How fast the view gets to where it should be, in seconds
const GLIDE: f32 = 0.11;
/// The same while a page turns, to go along with it
const FOLLOW: f32 = 0.2;
/// How much of the window's height a page has
const FIT: f32 = 0.88;
const ZOOM: f32 = 2.0;
/// No page is drawn larger.
const MOST: u32 = 4096;
/// So many pages on both sides are kept.
const NEAR: usize = 7;
const PAPER: [u8; 3] = [240, 238, 232];

struct Image {
    width: usize,
    height: usize,
    /// RGBA
    pixels: Vec<u8>,
}

/// What lies open at once: a page that comes early in the book, and the one after it. One on its own is `late`,
/// unless it is the last of a book with two.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Spread {
    early: Option<usize>,
    late: Option<usize>,
}

impl Spread {
    fn is_pair(self) -> bool {
        self.early.is_some() && self.late.is_some()
    }
}

/// How the pages lie. They count from 1, as they do in the file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Single,
    OddLeft,
    OddRight,
}

impl Layout {
    const ALL: [Layout; 3] = [Layout::Single, Layout::OddLeft, Layout::OddRight];

    /// For the settings
    pub fn id(self) -> &'static str {
        ["single", "odd left", "odd right"][self as usize]
    }

    pub fn from_id(id: &str) -> Option<Layout> {
        Layout::ALL.into_iter().find(|l| l.id() == id)
    }

    pub fn name(self) -> &'static str {
        [t!("single page"), t!("odd on left"), t!("odd on right")][self as usize]
    }

    /// `layout`: what the file says about it, if it does
    fn of(layout: Option<&str>, sizes: &[(f32, f32)], mirrored: bool) -> Layout {
        let cover = match layout {
            Some("TwoPageRight" | "TwoColumnRight") => true,
            Some("TwoPageLeft" | "TwoColumnLeft") => false,
            Some("SinglePage" | "OneColumn") => return Layout::Single,
            // A booklet, most likely
            _ if sizes.len() > 2 && sizes.iter().filter(|(w, h)| h > w).count() * 2 > sizes.len() => true,
            _ => return Layout::Single,
        };
        if cover != mirrored { Layout::OddRight } else { Layout::OddLeft }
    }
}

fn spreads(layout: Layout, sizes: &[(f32, f32)], mirrored: bool) -> Vec<Spread> {
    // Handheld games have manuals that are wider than high. A page that is two already is much wider than the others.
    let shape = |i: usize| sizes[i].0 / sizes[i].1;
    let mut shapes: Vec<f32> = (0..sizes.len()).map(shape).collect();
    shapes.sort_by(f32::total_cmp);
    let usual = shapes.get(sizes.len() / 2).copied().unwrap_or(1.0);
    let single = |i: usize| shape(i) < usual * 1.5;
    let (pairs, cover) = (layout != Layout::Single, (layout == Layout::OddRight) != mirrored);
    let alone = |i| Spread { early: None, late: Some(i) };
    if !pairs {
        return (0..sizes.len()).map(alone).collect();
    }
    let mut all = Vec::new();
    let mut i = 0;
    if cover && !sizes.is_empty() {
        all.push(alone(0));
        i = 1;
    }
    while i < sizes.len() {
        if !single(i) {
            all.push(alone(i));
            i += 1;
        } else {
            let late = Some(i + 1).filter(|n| *n < sizes.len() && single(*n));
            all.push(Spread { early: Some(i), late });
            i += 1 + late.is_some() as usize;
        }
    }
    all
}

/// Pages to be drawn, so many pixels high, the most urgent first, and the one that is being drawn
#[derive(Default)]
struct Wanted {
    list: Vec<(usize, u32)>,
    busy: Option<(usize, u32)>,
    over: bool,
}

type Work = Arc<(Mutex<Wanted>, Condvar)>;

fn draw_pages(pdf: &Pdf, work: &Work, done: &Sender<(usize, u32, Image)>) {
    let cache = RenderCache::new();
    loop {
        let (page, height) = {
            let mut wanted = work.0.lock().unwrap_or_else(|e| e.into_inner());
            wanted.busy = None;
            loop {
                if wanted.over {
                    return;
                }
                if !wanted.list.is_empty() {
                    break;
                }
                wanted = work.1.wait(wanted).unwrap_or_else(|e| e.into_inner());
            }
            let next = wanted.list.remove(0);
            wanted.busy = Some(next);
            next
        };
        // Whatever is wrong with one page, the others may be fine.
        let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let page = &pdf.pages()[page];
            let scale = height as f32 / page.render_dimensions().1;
            let look = PixmapSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE };
            let picture = render(page, &cache, &InterpreterSettings::default(), &RenderSettings::default(), &look);
            Image { width: picture.width() as usize, height: picture.height() as usize, pixels: picture.data_as_u8_slice().to_vec() }
        }));
        let image = image.ok().filter(|i| i.width > 0 && i.height > 0).unwrap_or(Image { width: 1, height: 1, pixels: vec![PAPER[0], PAPER[1], PAPER[2], 255] });
        if done.send((page, height, image)).is_err() {
            return;
        }
    }
}

/// What is in the middle of the window, in page heights from the spine, and how many pixels a page is high
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Camera {
    x: f32,
    y: f32,
    scale: f32,
}

/// A page on its way over. Backwards it is the same, from its end to its start.
#[derive(Clone, Copy)]
struct Turn {
    before: Spread,
    after: Spread,
    forward: bool,
    start: Instant,
    length: Duration,
}

impl Turn {
    /// How far over it is
    fn part(&self) -> f32 {
        let t = (self.start.elapsed().as_secs_f32() / self.length.as_secs_f32()).min(1.0);
        let t = t * t * (3.0 - 2.0 * t);
        if self.forward { t } else { 1.0 - t }
    }

    fn is_over(&self) -> bool {
        self.start.elapsed() >= self.length
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    Up,
    Down,
    Left,
    Right,
}

pub struct Booklet {
    sizes: Vec<(f32, f32)>,
    /// The file, whatever its name is
    id: String,
    /// As the file has it, and as it is
    own: Layout,
    layout: Layout,
    spreads: Vec<Spread>,
    /// Its pages go from right to left.
    mirrored: bool,
    at: usize,
    /// The page that is looked at is the later one of the two.
    late: bool,
    both: bool,
    zoomed: bool,
    pan: (f32, f32),
    turn: Option<Turn>,
    camera: Option<Camera>,
    moved: Instant,
    size: (u32, u32),
    /// Each page as large as it is seen usually, and those that are open as large as they are now
    usual: HashMap<usize, (u32, Image)>,
    exact: HashMap<usize, (u32, Image)>,
    work: Work,
    done: Receiver<(usize, u32, Image)>,
    dirty: bool,
}

impl Drop for Booklet {
    fn drop(&mut self) {
        self.work.0.lock().unwrap_or_else(|e| e.into_inner()).over = true;
        self.work.1.notify_all();
    }
}

impl Booklet {
    pub fn open(file: &Path) -> Result<Booklet, String> {
        let data = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let id = Sha1::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
        let read = std::panic::catch_unwind(move || {
            let pdf = Pdf::new(data).ok()?;
            let sizes: Vec<(f32, f32)> = pdf.pages().iter().map(|p| p.render_dimensions()).map(|(w, h)| (w.max(1.0), h.max(1.0))).collect();
            let xref = pdf.xref();
            let root = xref.get::<Dict>(xref.root_id());
            let name = |dict: &Dict, key: &str| dict.get::<Name>(key.as_bytes()).map(|n| n.as_str().to_string());
            let layout = root.as_ref().and_then(|r| name(r, "PageLayout"));
            let mirrored = root.and_then(|r| r.get::<Dict>("ViewerPreferences".as_bytes())).and_then(|v| name(&v, "Direction")).as_deref() == Some("R2L");
            Some((pdf, sizes, layout, mirrored))
        });
        let (pdf, sizes, layout, mirrored) = read.ok().flatten().filter(|r| !r.1.is_empty()).ok_or_else(|| t!("{file}: cannot read PDF", file = file.display()))?;
        let (work, (send, done)) = (Work::default(), channel());
        let shared = work.clone();
        std::thread::spawn(move || draw_pages(&pdf, &shared, &send));
        let mut book = Booklet::with(sizes, layout.as_deref(), mirrored, work, done);
        book.id = id;
        Ok(book)
    }

    fn with(sizes: Vec<(f32, f32)>, layout: Option<&str>, mirrored: bool, work: Work, done: Receiver<(usize, u32, Image)>) -> Booklet {
        let own = Layout::of(layout, &sizes, mirrored);
        Booklet {
            id: String::new(), own, layout: own, spreads: spreads(own, &sizes, mirrored), sizes, mirrored, at: 0, late: true, both: false, zoomed: false, pan: (0.0, 0.0), turn: None, camera: None,
            moved: Instant::now(), size: (0, 0), usual: HashMap::new(), exact: HashMap::new(), work, done, dirty: true,
        }.settled()
    }

    fn settled(mut self) -> Booklet {
        self.late = self.spreads[0].early.is_none();
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// None: there is only one page.
    pub fn layout(&self) -> Option<Layout> {
        (self.sizes.len() > 1).then_some(self.layout)
    }

    /// None: it is as the file has it.
    pub fn chosen(&self) -> Option<Layout> {
        Some(self.layout).filter(|l| *l != self.own)
    }

    pub fn next_layout(&mut self) -> bool {
        self.lay_out(Layout::ALL[(self.layout as usize + 1) % 3]);
        self.sizes.len() > 1
    }

    /// The same page is looked at as before.
    pub fn lay_out(&mut self, layout: Layout) {
        let page = self.page();
        (self.layout, self.spreads) = (layout, spreads(layout, &self.sizes, self.mirrored));
        self.at = self.spreads.iter().position(|s| s.early == Some(page) || s.late == Some(page)).unwrap_or(0);
        self.late = self.spreads[self.at].late == Some(page);
        self.both &= self.spreads[self.at].is_pair();
        (self.turn, self.camera, self.pan, self.dirty) = (None, None, (0.0, 0.0), true);
    }

    /// The pages that are looked at, and how many there are
    pub fn label(&self) -> String {
        let now = self.spreads[self.at];
        let pages = match (now.early, now.late) {
            (Some(a), Some(b)) if self.both => format!("{}-{}", a + 1, b + 1),
            _ => (self.page() + 1).to_string(),
        };
        format!("{pages} / {}", self.sizes.len())
    }

    fn page(&self) -> usize {
        let now = self.spreads[self.at];
        if self.late { now.late.or(now.early) } else { now.early.or(now.late) }.unwrap_or(0)
    }

    /// Are two pages open? Whether both are looked at
    pub fn pair(&self) -> Option<bool> {
        self.spreads[self.at].is_pair().then_some(self.both)
    }

    pub fn is_zoomed(&self) -> bool {
        self.zoomed
    }

    pub fn zoom(&mut self) {
        (self.zoomed, self.pan) = (!self.zoomed, (0.0, 0.0));
    }

    /// Looks at both pages, or at one again. False: only one is open.
    pub fn look_at_both(&mut self) -> bool {
        let can = self.spreads[self.at].is_pair();
        if can {
            (self.both, self.pan) = (!self.both, (0.0, 0.0));
        }
        can
    }

    /// Turns a page, looks at the one beside it, or moves about when it is large. False: there is nothing there.
    pub fn go(&mut self, way: Way) -> bool {
        if self.zoomed {
            let before = self.pan;
            let step = 0.13;
            match way {
                Way::Up => self.pan.1 -= step,
                Way::Down => self.pan.1 += step,
                Way::Left => self.pan.0 -= step,
                Way::Right => self.pan.0 += step,
            }
            let most = self.room();
            self.pan = (self.pan.0.clamp(-most.0, most.0), self.pan.1.clamp(-most.1, most.1));
            return self.pan != before;
        }
        match way {
            Way::Left => self.leaf(self.mirrored),
            Way::Right => self.leaf(!self.mirrored),
            _ => false,
        }
    }

    fn leaf(&mut self, forward: bool) -> bool {
        let now = self.spreads[self.at];
        if now.is_pair() && (self.both || self.late != forward) {
            (self.both, self.late) = (false, forward);
            return true;
        }
        let next = if forward { self.at + 1 } else { self.at.wrapping_sub(1) };
        if next >= self.spreads.len() {
            return false;
        }
        let then = self.spreads[next];
        let (before, after) = if forward { (now, then) } else { (then, now) };
        let length = if self.turn.is_some() { HASTE } else { TURN };
        // Without anything on it, there is no page to turn.
        self.turn = before.late.map(|_| Turn { before, after, forward, start: Instant::now(), length });
        self.at = next;
        self.late = if forward { then.early.is_none() } else { then.late.is_some() };
        self.dirty = true;
        true
    }

    /// Where the mouse button was pressed
    pub fn click(&mut self, x: i32) -> bool {
        let third = self.size.0 as i32 / 3;
        !self.zoomed && if x < third { self.go(Way::Left) } else { x > third * 2 && self.go(Way::Right) }
    }

    /// How wide a page is, if it is as high as 1
    fn wide(&self, page: usize) -> f32 {
        self.sizes[page].0 / self.sizes[page].1
    }

    fn widths(&self, spread: Spread) -> (f32, f32) {
        (spread.early.map_or(0.0, |p| self.wide(p)), spread.late.map_or(0.0, |p| self.wide(p)))
    }

    /// The part of the book that is looked at: from where to where
    fn sight(&self) -> (f32, f32) {
        let now = self.spreads[self.at];
        let (early, late) = self.widths(now);
        match (now.is_pair() && self.both, self.late && now.late.is_some() || now.early.is_none()) {
            (true, _) => (-early, late),
            (_, true) => (0.0, late),
            _ => (-early, 0.0),
        }
    }

    fn scale(&self) -> f32 {
        let (from, to) = self.sight();
        let (width, height) = (self.size.0 as f32, self.size.1 as f32);
        let fit = (height * FIT).min(width * 0.96 / (to - from).max(0.01));
        (if self.zoomed { fit * ZOOM } else { fit }).round().max(1.0)
    }

    /// How far one can move from the middle
    fn room(&self) -> (f32, f32) {
        let ((from, to), scale) = (self.sight(), self.scale());
        let room = |page: f32, window: u32| ((page + 0.06 - window as f32 / scale) / 2.0).max(0.0);
        (room(to - from, self.size.0), room(1.0, self.size.1) + if self.zoomed { 0.05 } else { 0.0 })
    }

    fn target(&self) -> Camera {
        let ((from, to), scale) = (self.sight(), self.scale());
        let (width, height) = (self.size.0 as f32, self.size.1 as f32);
        let across = if self.mirrored { -self.pan.0 } else { self.pan.0 };
        // Above the prompts
        let lift = if self.zoomed { 0.0 } else { 0.04 * height / scale };
        let (x, y) = ((from + to) / 2.0 + across, self.pan.1 + lift);
        // Pixels of the page on pixels of the window
        let exact = |at: f32, edge: f32, window: f32| {
            let place = window / 2.0 + (edge - at) * scale;
            at + (place - place.round()) / scale
        };
        Camera { x: exact(x, from, width), y: exact(y, -0.5, height), scale }
    }

    /// Goes on with whatever moves. Is there something new to see?
    pub fn go_on(&mut self, size: (u32, u32)) -> bool {
        let seconds = self.moved.elapsed().as_secs_f32().min(0.1);
        self.moved = Instant::now();
        if self.size != size {
            (self.size, self.camera, self.dirty) = (size, None, true);
        }
        let target = self.target();
        let mut new = std::mem::take(&mut self.dirty);
        let now = self.camera.unwrap_or(target);
        let part = 1.0 - (-seconds / if self.turn.is_some() { FOLLOW } else { GLIDE }).exp();
        let near = (now.x - target.x).abs() * target.scale < 0.4 && (now.y - target.y).abs() * target.scale < 0.4 && (now.scale - target.scale).abs() < 0.6;
        let next = if near { target } else { Camera { x: now.x + (target.x - now.x) * part, y: now.y + (target.y - now.y) * part, scale: now.scale + (target.scale - now.scale) * part } };
        new |= self.camera != Some(next);
        self.camera = Some(next);
        if self.turn.is_some() {
            new = true;
            self.turn.take_if(|t| t.is_over());
        }
        let usual = self.usual_height();
        while let Ok((page, height, image)) = self.done.try_recv() {
            (if height == usual { &mut self.usual } else { &mut self.exact }).insert(page, (height, image));
            new = true;
        }
        self.order(usual, (target.scale as u32).min(MOST));
        new
    }

    fn usual_height(&self) -> u32 {
        ((self.size.1 as f32 * FIT).round() as u32).clamp(1, MOST)
    }

    /// Has the pages drawn that will be needed.
    fn order(&mut self, usual: u32, exact: u32) {
        let now = self.spreads[self.at];
        let open = |p: &usize| now.early == Some(*p) || now.late == Some(*p);
        let here = self.page();
        self.usual.retain(|p, i| i.0 == usual && p.abs_diff(here) <= NEAR);
        self.exact.retain(|p, i| i.0 == exact && open(p));
        let mut pages = vec![here];
        for i in [self.at, self.at + 1, self.at.wrapping_sub(1), self.at + 2] {
            pages.extend(self.spreads.get(i).into_iter().flat_map(|s| [s.early, s.late]).flatten());
        }
        let mut list: Vec<(usize, u32)> = pages.iter().filter(|p| !self.usual.contains_key(p)).map(|p| (*p, usual)).collect();
        if exact != usual {
            let large = pages.iter().filter(|p| open(p) && !self.exact.contains_key(p)).map(|p| (*p, exact));
            // After what is to be seen at all
            let at = list.iter().position(|(p, _)| !open(p)).unwrap_or(list.len());
            list.splice(at..at, large.collect::<Vec<_>>());
        }
        let mut wanted = self.work.0.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|w| wanted.busy != Some(*w));
        let mut seen = std::collections::HashSet::new();
        list.retain(|w| seen.insert(*w));
        if wanted.list != list {
            wanted.list = list;
            self.work.1.notify_all();
        }
    }

    fn sheet(&self, page: Option<usize>) -> Option<Sheet<'_>> {
        let page = page?;
        let image = self.exact.get(&page).or(self.usual.get(&page)).map(|i| &i.1);
        Some(Sheet { image, wide: self.wide(page) })
    }

    /// `desk`: what it lies on, RGBA like `out`
    pub fn paint(&self, desk: &[u8], out: &mut [u8]) {
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let Some(camera) = self.camera.filter(|_| desk.len() == width * height * 4 && out.len() == desk.len()) else { return };
        let now = self.spreads[self.at];
        let (early, late, leaf) = match &self.turn {
            None => (now.early, now.late, None),
            Some(t) => {
                let part = t.part();
                let (front, back) = (self.sheet(t.before.late), self.sheet(t.after.early));
                let (a, b) = (front.as_ref().map_or(0.0, |s| s.wide), back.as_ref().map(|s| s.wide));
                let wide = b.map_or(a, |b| a + (b - a) * part);
                // With nothing on its back it has nowhere to lie.
                let solid = if back.is_some() { 1.0 } else { 1.0 - ((part - 0.5) / 0.4).clamp(0.0, 1.0) };
                (t.before.early, t.after.late, Some(Leaf { front, back, wide, part, solid }))
            }
        };
        let pairs = self.spreads.iter().any(|s| s.is_pair());
        let stack = |pages: usize| if pairs { (pages as f32 * 0.0003).min(0.015) } else { 0.0 };
        let page = self.page();
        let view = View {
            width, height, camera, mirrored: self.mirrored, early: self.sheet(early), late: self.sheet(late), leaf, pairs,
            stacks: (stack(page), stack(self.sizes.len() - 1 - page)),
        };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
        let rows = height.div_ceil(threads);
        std::thread::scope(|s| {
            for (i, (out, desk)) in out.chunks_mut(rows * width * 4).zip(desk.chunks(rows * width * 4)).enumerate() {
                let view = &view;
                s.spawn(move || view.paint(i * rows, desk, out));
            }
        });
    }
}

struct Sheet<'a> {
    /// None: not drawn yet
    image: Option<&'a Image>,
    wide: f32,
}

impl Sheet<'_> {
    /// The colour at a place, both from 0 to 1
    fn at(&self, u: f32, v: f32) -> [f32; 3] {
        let Some(image) = self.image else { return PAPER.map(f32::from) };
        let place = |at: f32, count: usize| {
            let at = ((at * count as f32 - 0.5).clamp(0.0, (count - 1) as f32) * 256.0) as usize;
            (at >> 8, ((at >> 8) + 1).min(count - 1), (at & 255) as u32)
        };
        let ((x0, x1, fx), (y0, y1, fy)) = (place(u, image.width), place(v, image.height));
        let pixel = |x: usize, y: usize| &image.pixels[(y * image.width + x) * 4..][..3];
        let (a, b, c, d) = (pixel(x0, y0), pixel(x1, y0), pixel(x0, y1), pixel(x1, y1));
        [0, 1, 2].map(|i| {
            let above = a[i] as u32 * (256 - fx) + b[i] as u32 * fx;
            let below = c[i] as u32 * (256 - fx) + d[i] as u32 * fx;
            (above * (256 - fy) + below * fy) as f32 / 65536.0
        })
    }
}

struct Leaf<'a> {
    front: Option<Sheet<'a>>,
    back: Option<Sheet<'a>>,
    wide: f32,
    /// From 0, where it lies among the later pages, to 1, where it lies on the early ones
    part: f32,
    solid: f32,
}

/// How far the eye is from the desk, in page heights
const EYE: f32 = 2.7;
/// How much later the paper near the spine follows its edge, and the upper corner the lower one
const LAG: f32 = 0.62;
const CORNER: f32 = 0.22;

struct View<'a> {
    width: usize,
    height: usize,
    camera: Camera,
    mirrored: bool,
    early: Option<Sheet<'a>>,
    late: Option<Sheet<'a>>,
    leaf: Option<Leaf<'a>>,
    pairs: bool,
    /// How thick the pages below are at both sides
    stacks: (f32, f32),
}

/// What of the leaf is seen in a column of the window
#[derive(Clone, Copy)]
struct Hit {
    height: f32,
    /// From the spine
    along: f32,
    angle: f32,
    back: bool,
}

const NOTHING: Hit = Hit { height: -1.0, along: 0.0, angle: 0.0, back: false };

fn blend(out: &mut [u8], colour: [f32; 3], light: f32, part: f32) {
    for i in 0..3 {
        out[i] = (out[i] as f32 * (1.0 - part) + (colour[i] * light).clamp(0.0, 255.0) * part) as u8;
    }
}

impl View<'_> {
    fn paint(&self, first: usize, desk: &[u8], out: &mut [u8]) {
        let (mut hits, mut shadow, mut sums) = (vec![NOTHING; self.width], vec![0.0f32; self.width], vec![0.0f32; self.width + 1]);
        for (i, (out, desk)) in out.chunks_exact_mut(self.width * 4).zip(desk.chunks_exact(self.width * 4)).enumerate() {
            out.copy_from_slice(desk);
            let y = ((first + i) as f32 + 0.5 - self.height as f32 / 2.0) / self.camera.scale + self.camera.y;
            self.shade_desk(y, out);
            let bent = self.leaf.as_ref().filter(|_| y.abs() < 0.75).is_some_and(|leaf| {
                self.bend(leaf, y, &mut hits, &mut shadow, &mut sums);
                true
            });
            if y.abs() < 0.5 + 1.0 / self.camera.scale {
                self.paint_flat(y, out, bent.then_some(&shadow[..]));
            }
            if let Some(leaf) = self.leaf.as_ref().filter(|_| bent) {
                self.paint_leaf(leaf, y, &hits, out);
            }
        }
    }

    fn column(&self, x: f32) -> f32 {
        self.width as f32 / 2.0 + (x - self.camera.x) * self.camera.scale
    }

    /// The columns between two places, and those places
    fn columns(&self, from: f32, to: f32) -> impl Iterator<Item = (usize, f32)> + '_ {
        let start = (self.column(from) - 0.5).ceil().clamp(0.0, self.width as f32) as usize;
        let end = (self.column(to) + 0.5).ceil().clamp(0.0, self.width as f32) as usize;
        (start..end).map(|c| (c, (c as f32 + 0.5 - self.width as f32 / 2.0) / self.camera.scale + self.camera.x))
    }

    fn pixel<'p>(&self, out: &'p mut [u8], column: usize) -> &'p mut [u8] {
        let column = if self.mirrored { self.width - 1 - column } else { column };
        &mut out[column * 4..][..3]
    }

    fn colour(&self, sheet: &Sheet, u: f32, v: f32) -> [f32; 3] {
        sheet.at(if self.mirrored { 1.0 - u } else { u }, v)
    }

    /// Where the pages begin and end
    fn edges(&self) -> (f32, f32) {
        let (mut from, mut to) = (self.early.as_ref().map_or(0.0, |s| -s.wide - self.stacks.0), self.late.as_ref().map_or(0.0, |s| s.wide + self.stacks.1));
        if let Some(leaf) = &self.leaf {
            let landing = ((leaf.part - 0.6) / 0.4).clamp(0.0, 1.0);
            let left = 1.0 - (leaf.part / 0.4).clamp(0.0, 1.0);
            if leaf.back.is_some() {
                from = from.min(-leaf.wide * landing);
            }
            to = to.max(leaf.wide * left);
        }
        (from, to)
    }

    fn shade_desk(&self, y: f32, out: &mut [u8]) {
        const REACH: f32 = 0.07;
        let (from, to) = self.edges();
        let down = ((y - 0.012).abs() - 0.5).max(0.0);
        if down >= REACH || to <= from {
            return;
        }
        for (column, x) in self.columns(from - REACH, to + REACH) {
            let aside = (from - x).max(x - to).max(0.0);
            let near = 1.0 - (aside * aside + down * down).sqrt() / REACH;
            if near > 0.0 {
                let light = 1.0 - 0.6 * near * near;
                self.pixel(out, column).iter_mut().for_each(|c| *c = (*c as f32 * light) as u8);
            }
        }
    }

    fn paint_flat(&self, y: f32, out: &mut [u8], shadow: Option<&[f32]>) {
        let scale = self.camera.scale;
        let v = y + 0.5;
        let cover = (v.min(1.0 - v) * scale + 0.5).clamp(0.0, 1.0);
        let dark = |column: usize| 1.0 - shadow.map_or(0.0, |s| s[column]);
        for (sheet, early, stack) in [(&self.early, true, self.stacks.0), (&self.late, false, self.stacks.1)] {
            let Some(sheet) = sheet else { continue };
            let (from, to) = if early { (-sheet.wide, 0.0) } else { (0.0, sheet.wide) };
            // The edges of the pages below
            let edge = if early { (from - stack, from) } else { (to, to + stack) };
            if stack * scale >= 1.0 {
                for (column, x) in self.columns(edge.0, edge.1) {
                    let depth = (x - if early { from } else { to }).abs();
                    let line = if (depth * scale / 1.5) as i32 % 2 == 0 { 0.62 } else { 0.86 };
                    blend(self.pixel(out, column), PAPER.map(f32::from), line * (1.0 - 9.0 * depth) * dark(column), cover);
                }
            }
            for (column, x) in self.columns(from, to) {
                let u = (x - from) / sheet.wide;
                let outside = if early { u } else { 1.0 - u } * sheet.wide * scale;
                // Pages go down towards the spine.
                let deep = if self.pairs { (1.0 - x.abs() / 0.07).max(0.0) } else { 0.0 };
                let light = (1.0 - 0.3 * deep * deep) * dark(column);
                blend(self.pixel(out, column), self.colour(sheet, u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)), light, cover * (outside + 0.5).clamp(0.0, 1.0));
            }
        }
    }

    /// Follows the paper from the spine to its edge: where it is seen, and what it keeps the light from.
    fn bend(&self, leaf: &Leaf, y: f32, hits: &mut [Hit], shadow: &mut [f32], sums: &mut [f32]) {
        hits.fill(NOTHING);
        shadow.fill(0.0);
        let v = (y + 0.5).clamp(0.0, 1.0);
        let part = (leaf.part * (1.0 + CORNER) - CORNER * (1.0 - v)).clamp(0.0, 1.0);
        let steps = (leaf.wide * self.camera.scale / 3.0).ceil().clamp(8.0, 2000.0);
        let step = leaf.wide / steps;
        let dim = 0.55 * (PI * leaf.part).sin().max(0.0).sqrt() * leaf.solid;
        let (mut x, mut z) = (0.0f32, 0.0f32);
        let mut last: Option<(f32, f32, f32)> = None;
        for i in 0..=steps as usize {
            let along = i as f32 * step;
            let turned = (part * (1.0 + LAG) - LAG * (1.0 - along / leaf.wide)).clamp(0.0, 1.0);
            let angle = PI * turned * turned * (3.0 - 2.0 * turned);
            if i > 0 {
                x += angle.cos() * step;
                z += angle.sin() * step;
            }
            let near = EYE / (EYE - z);
            let column = self.width as f32 / 2.0 + (x - self.camera.x) * near * self.camera.scale;
            let shade = self.column(x + z * 0.24);
            if let Some((before, height, shaded)) = last {
                let back = column < before;
                let (from, to) = if back { (column, before) } else { (before, column) };
                let start = (from - 0.5).ceil().clamp(0.0, self.width as f32) as usize;
                let end = (to - 0.5).ceil().clamp(0.0, self.width as f32) as usize;
                for (c, hit) in hits.iter_mut().enumerate().take(end).skip(start) {
                    let share = ((c as f32 + 0.5 - before) / (column - before)).clamp(0.0, 1.0);
                    let height = height + (z - height) * share;
                    if height >= hit.height {
                        *hit = Hit { height, along: along - step * (1.0 - share), angle, back };
                    }
                }
                let (from, to) = (shaded.min(shade), shaded.max(shade));
                let start = (from - 0.5).ceil().clamp(0.0, self.width as f32) as usize;
                let end = (to + 0.5).ceil().clamp(0.0, self.width as f32) as usize;
                let deep = dim * (1.0 - 0.55 * (z / leaf.wide).min(1.0));
                shadow[start.min(end)..end].iter_mut().for_each(|s| *s = s.max(deep));
            }
            last = Some((column, z, shade));
        }
        // Soft
        let reach = ((0.035 * self.camera.scale) as usize).max(1);
        for _ in 0..2 {
            for i in 0..self.width {
                sums[i + 1] = sums[i] + shadow[i];
            }
            for (i, s) in shadow.iter_mut().enumerate() {
                let (from, to) = (i.saturating_sub(reach), (i + reach + 1).min(self.width));
                *s = (sums[to] - sums[from]) / (to - from) as f32;
            }
        }
    }

    fn paint_leaf(&self, leaf: &Leaf, y: f32, hits: &[Hit], out: &mut [u8]) {
        let blank = Sheet { image: None, wide: leaf.wide };
        for (column, hit) in hits.iter().enumerate().filter(|(_, h)| h.height > NOTHING.height) {
            let near = EYE / (EYE - hit.height);
            let v = (y - self.camera.y) / near + self.camera.y + 0.5;
            let scale = self.camera.scale * near;
            let cover = (v.min(1.0 - v) * scale + 0.5).clamp(0.0, 1.0) * leaf.solid;
            if cover <= 0.0 {
                continue;
            }
            let u = hit.along / leaf.wide;
            let (sheet, u) = if hit.back { (&leaf.back, 1.0 - u) } else { (&leaf.front, u) };
            let sheet = sheet.as_ref().unwrap_or(&blank);
            // The light comes from the early side, and glossy paper shines where it is bent towards it.
            let gleam = |angle: f32, at: f32| (-((angle - at) / 0.24).powi(2)).exp();
            let light = if hit.back {
                let angle = PI - hit.angle;
                1.0 - 0.5 * (1.0 - angle.cos()) + 0.07 * gleam(angle, 0.5)
            } else {
                1.0 - 0.3 * (1.0 - hit.angle.cos()) + 0.16 * gleam(hit.angle, 0.6)
            };
            let deep = if self.pairs { (1.0 - hit.along / 0.07).max(0.0) } else { 0.0 };
            blend(self.pixel(out, column), self.colour(sheet, u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)), light * (1.0 - 0.3 * deep * deep), cover);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPRIGHT: (f32, f32) = (300.0, 400.0);
    const WIDE: (f32, f32) = (600.0, 400.0);

    fn pages(all: &[Spread]) -> Vec<(usize, usize)> {
        all.iter().map(|s| (s.early.map_or(0, |p| p + 1), s.late.map_or(0, |p| p + 1))).collect()
    }

    fn book(count: usize, layout: Option<&str>, mirrored: bool) -> Booklet {
        let mut book = Booklet::with(vec![UPRIGHT; count], layout, mirrored, Work::default(), channel().1);
        book.go_on((1280, 800));
        book
    }

    #[test]
    fn laying_out() {
        let spreads = |layout, sizes: &[(f32, f32)]| spreads(Layout::of(layout, sizes, false), sizes, false);
        assert_eq!(pages(&spreads(Some("TwoPageRight"), &[UPRIGHT; 4])), [(0, 1), (2, 3), (4, 0)]);
        assert_eq!(pages(&spreads(Some("TwoPageLeft"), &[UPRIGHT; 4])), [(1, 2), (3, 4)]);
        assert_eq!(pages(&spreads(Some("SinglePage"), &[UPRIGHT; 3])), [(0, 1), (0, 2), (0, 3)]);
        assert_eq!(pages(&spreads(None, &[UPRIGHT; 5])), [(0, 1), (2, 3), (4, 5)]);
        assert_eq!(pages(&spreads(None, &[WIDE; 2])), [(0, 1), (0, 2)]);
        assert_eq!(pages(&spreads(None, &[UPRIGHT, UPRIGHT, WIDE, UPRIGHT, UPRIGHT])), [(0, 1), (2, 0), (0, 3), (4, 5)]);
        // Booklets of handheld games, and a square one
        for size in [(480.0, 360.0), (400.0, 400.0)] {
            assert_eq!(pages(&spreads(Some("TwoPageRight"), &[size; 4])), [(0, 1), (2, 3), (4, 0)]);
            assert_eq!(pages(&spreads(None, &[size; 3])), [(0, 1), (0, 2), (0, 3)]);
        }
        assert_eq!(pages(&super::spreads(Layout::OddRight, &[(480.0, 360.0); 3], false)), [(0, 1), (2, 3)]);
    }

    #[test]
    fn leafing() {
        let mut b = book(6, None, false);
        // The cover: nothing before it, and no pair
        assert_eq!((b.label().as_str(), b.pair(), b.look_at_both(), b.go(Way::Left)), ("1 / 6", None, false, false));
        assert!(b.go(Way::Right) && b.turn.is_some());
        assert_eq!((b.label().as_str(), b.pair()), ("2 / 6", Some(false)));
        // The next page is open already.
        b.turn = None;
        assert!(b.go(Way::Right) && b.turn.is_none());
        assert_eq!(b.label(), "3 / 6");
        // Both, and to one of them again
        assert!(b.look_at_both());
        assert_eq!((b.label().as_str(), b.pair()), ("2-3 / 6", Some(true)));
        assert!(b.go(Way::Left) && b.turn.is_none());
        assert_eq!((b.label().as_str(), b.pair()), ("2 / 6", Some(false)));
        assert!(b.look_at_both() && b.go(Way::Right) && b.label() == "3 / 6");
        assert!(b.go(Way::Right) && b.turn.is_some_and(|t| t.forward) && b.label() == "4 / 6");
        assert!(b.go(Way::Left) && b.turn.is_some_and(|t| !t.forward && t.length == HASTE) && b.label() == "3 / 6");
        for _ in 0..3 {
            b.go(Way::Right);
        }
        assert_eq!((b.label().as_str(), b.go(Way::Right)), ("6 / 6", false));
    }

    #[test]
    fn choosing_a_layout() {
        for mirrored in [false, true] {
            let mut b = book(6, None, mirrored);
            let forward = if mirrored { Way::Left } else { Way::Right };
            // From right to left, the cover is a left page.
            let (own, other) = if mirrored { (Layout::OddLeft, Layout::OddRight) } else { (Layout::OddRight, Layout::OddLeft) };
            assert_eq!((b.layout(), b.chosen()), (Some(own), None));
            assert!(b.go(forward) && b.look_at_both() && b.label() == "2-3 / 6");
            b.lay_out(other);
            assert_eq!((b.label().as_str(), b.pair(), b.chosen()), ("1-2 / 6", Some(true), Some(other)));
            assert!(b.go(forward) && b.label() == "2 / 6" && b.go(forward) && b.label() == "3 / 6");
            b.lay_out(Layout::Single);
            assert_eq!((b.label().as_str(), b.pair()), ("3 / 6", None));
            // All of them, and back again
            assert!(b.next_layout() && b.layout() == Some(Layout::OddLeft) && b.next_layout() && b.next_layout());
            assert_eq!((b.layout(), b.label().as_str(), b.turn.is_none()), (Some(Layout::Single), "3 / 6", true));
            b.go_on((1280, 800));
        }
        assert!(Layout::ALL.iter().all(|l| Layout::from_id(l.id()) == Some(*l)) && Layout::from_id("").is_none());
        let mut one = book(1, None, false);
        assert!(!one.next_layout() && one.layout().is_none());
    }

    #[test]
    fn from_right_to_left() {
        let mut b = book(4, Some("TwoPageRight"), true);
        assert!(!b.go(Way::Right) && b.go(Way::Left));
        assert_eq!(b.label(), "2 / 4");
        assert!(b.go(Way::Left) && b.label() == "3 / 4");
    }

    #[test]
    fn moving_about() {
        let mut b = book(3, None, false);
        assert!(!b.go(Way::Down));
        b.zoom();
        assert!(b.go(Way::Down) && b.go(Way::Up));
        assert!((0..30).filter(|_| b.go(Way::Down)).count() < 10);
        assert_eq!(b.label(), "1 / 3");
        b.zoom();
        assert_eq!(b.pan, (0.0, 0.0));
    }

    /// Pages in one colour each, so that it can be told what is where
    #[test]
    fn painting() {
        const COLOURS: [[u8; 3]; 5] = [[200, 0, 0], [0, 200, 0], [0, 0, 200], [200, 200, 0], [0, 200, 200]];
        for mirrored in [false, true] {
            let mut b = book(5, None, mirrored);
            for (i, c) in COLOURS.iter().enumerate() {
                b.usual.insert(i, (704, Image { width: 1, height: 1, pixels: vec![c[0], c[1], c[2], 255] }));
            }
            let desk = vec![9u8; 1280 * 800 * 4];
            let mut out = desk.clone();
            let forward = if mirrored { Way::Left } else { Way::Right };
            let at = |out: &[u8], x: usize, y: usize| <[u8; 3]>::try_from(&out[(y * 1280 + if mirrored { 1279 - x } else { x }) * 4..][..3]).unwrap();
            b.paint(&desk, &mut out);
            assert_eq!((at(&out, 640, 368), at(&out, 40, 40)), (COLOURS[0], [9; 3]));
            // Turned half way, there is the old page, its back and the new one below.
            assert!(b.go(forward));
            b.turn.as_mut().unwrap().start = Instant::now() - TURN / 2;
            b.camera = Some(Camera { x: 0.0, ..b.target() });
            let since = Instant::now();
            b.paint(&desk, &mut out);
            assert!(since.elapsed() < Duration::from_millis(1500));
            let row: Vec<usize> = (0..1280).map(|x| at(&out, x, 500)).filter_map(|p| COLOURS.iter().position(|c| (0..3).all(|i| (c[i] == 0) == (p[i] == 0)))).collect();
            assert!([1, 2].iter().all(|c| row.contains(c)), "{mirrored}");
            // Just before it is over, it lies there as a whole.
            b.turn.as_mut().unwrap().start = Instant::now() - TURN;
            b.paint(&desk, &mut out);
            assert!([20, 300, 700].iter().all(|y| at(&out, 500, *y) == COLOURS[1]), "{mirrored}");
            // Both open
            (b.turn, b.camera, b.both) = (None, None, true);
            b.go_on((1280, 800));
            b.paint(&desk, &mut out);
            assert_eq!((at(&out, 400, 368), at(&out, 880, 368)), (COLOURS[1], COLOURS[2]));
        }
    }

    #[test]
    fn broken_files() {
        let file = std::env::temp_dir().join(format!("rfe-booklet-{}.pdf", std::process::id()));
        for data in [&b""[..], b"%PDF-1.4\n", b"%PDF-1.4\ntrailer<</Root 1 0 R>>\n"] {
            std::fs::write(&file, data).unwrap();
            assert!(Booklet::open(&file).is_err());
        }
        std::fs::remove_file(&file).unwrap();
        assert!(Booklet::open(&file).is_err());
    }
}
