//! The picture of the gamepad setup in big picture mode: the system's pads on their cables, and
//! below them what the players hold.
use crate::input::{Bus, Host};
use crate::multitap::Socket;
use anyrender::PaintScene;
use kurbo::{Affine, BezPath, Cap, Circle, Join, Line, ParamCurve, PathEl, Point, Rect, Shape, Stroke, Vec2};
use peniko::{Blob, Color, Fill, ImageAlphaType, ImageBrushRef, ImageData, ImageFormat, ImageSampler};
use std::collections::{hash_map::Entry, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The files in assets/gamepads/emulated have one path on a line, and a comment that says where the
/// buttons are: see `Spot`.
fn parse(svg: &str) -> (BezPath, f64, f64) {
    let between = |text: &str, start: &str, end: &str| -> Option<String> {
        let from = text.find(start)? + start.len();
        Some(text[from..from + text[from..].find(end)?].to_string())
    };
    let numbers = |text: String| -> Vec<f64> { text.split([' ', ',']).filter_map(|n| n.parse().ok()).collect() };
    let size = numbers(between(svg, "viewBox=\"", "\"").unwrap_or_default());
    let mut all = BezPath::new();
    for line in svg.lines().filter(|l| l.starts_with("<path")) {
        let matrix = numbers(between(line, "matrix(", ")").unwrap_or_default());
        let path = between(line, " d=\"", "\"").and_then(|d| BezPath::from_svg(&d).ok());
        if let (Ok(m), Some(path)) = (<[f64; 6]>::try_from(matrix), path) {
            all.extend(Affine::new(m) * path);
        }
    }
    (all, size.get(2).copied().unwrap_or(200.0), size.get(3).copied().unwrap_or(200.0))
}

/// Where something is on a drawing. `ways`, `stick` and `right` have a middle, how far from there each
/// direction is, and maybe by how many degrees they are turned. All else has a point, and may be there
/// twice (`;`). The shape around that point lights up. With `~` there is no such shape, and this says how
/// large it is.
#[derive(Clone)]
struct Spot {
    name: String,
    drawn: bool,
    at: Vec<f64>,
}

fn spots(svg: &str) -> Vec<Spot> {
    let line = svg.lines().find_map(|l| l.strip_prefix("<!--buttons ")).unwrap_or_default();
    line.trim_end_matches("-->").split_whitespace().filter_map(|word| word.rsplit_once('=')).flat_map(|(name, places)| {
        places.split(';').map(|place| Spot {
            name: name.replace('_', " "), drawn: place.starts_with('~'), at: place.trim_start_matches('~').split(',').filter_map(|n| n.parse().ok()).collect(),
        })
    }).collect()
}

/// The part of a shape on one side of a line through `at`: where `inward` points
fn cut(shape: &[Point], at: Point, inward: Vec2) -> Vec<Point> {
    let far = |p: Point| (p - at).dot(inward);
    let mut out = Vec::new();
    for (i, to) in shape.iter().enumerate() {
        let from = shape[(i + shape.len() - 1) % shape.len()];
        let (a, b) = (far(from), far(*to));
        if (a < 0.0) != (b < 0.0) {
            out.push(from.lerp(*to, a / (a - b)));
        }
        if b >= 0.0 {
            out.push(*to);
        }
    }
    out
}

/// What a knob is called among the buttons
pub const DIAL: &str = "dial";

/// How far it is pressed
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum How {
    #[default]
    Fully,
    /// A trigger, from 0 to 1
    Partly(f32),
    /// Where a stick is, from -1 to 1, down being positive. `Pressed::target` is the first of its four.
    At(f32, f32),
}

impl How {
    fn far(self) -> f32 {
        match self {
            How::Fully => 1.0,
            How::Partly(far) => far,
            How::At(x, y) => x.hypot(y),
        }
    }
}

/// Something pressed on an emulated pad
#[derive(Clone, Debug, PartialEq)]
pub struct Pressed {
    pub port: usize,
    pub target: usize,
    /// What it is called, the best first
    pub names: Vec<String>,
    /// The player's colour
    pub colour: [u8; 3],
    pub how: How,
}

/// What a button is called that is pressed
struct Label {
    port: usize,
    /// Its middle on the pad's drawing
    at: Point,
    text: String,
    colour: [u8; 3],
}

/// Half the size of a sign such as a triangle on a label, for 1080 lines
const SIGN: f64 = 9.0;

/// Something with the opposite hue, bright enough for the dark ground around a button too. White has none.
fn opposite(colour: [u8; 3]) -> [u8; 3] {
    let (most, least) = (colour.into_iter().max().unwrap_or(0) as f64, colour.into_iter().min().unwrap_or(0) as f64);
    if most - least < 30.0 {
        return [255; 3];
    }
    colour.map(|c| (255.0 * (0.3 + 0.7 * (most - c as f64) / (most - least))) as u8)
}

/// What is written on a button, if it is one: nothing on the ways of a cross or a stick
fn written(target: usize, name: &str) -> Option<String> {
    match target {
        // The N64's four, which are buttons
        20..=23 if name.strip_prefix("C ").is_some_and(|way| crate::setup::WAYS.contains(&way)) => Some("C".into()),
        4..=7 | 16..=23 | usize::MAX => None,
        _ => Some(name.to_uppercase()),
    }
}

/// How wide the column is of a port that takes a multitap first
const NEXT: f64 = 0.5;

/// How many colours there are for players
const PLAYERS: usize = 8;

/// Heights in parts of the window's: sockets, emulated pads (top and height), hosts, their signs
const SOCKETS: f64 = 0.08;
/// The adapters' own
const ADAPTERS: f64 = 0.128;
const PADS: (f64, f64) = (0.19, 0.27);
const HOSTS: (f64, f64) = (0.6, 0.24);
const SIGNS: f64 = 0.9;

struct Outline {
    path: BezPath,
    spots: Vec<Spot>,
    size: (f64, f64),
}

/// A player's part of the picture: in the column of their port, which they may share.
pub struct Cell {
    pub host: Host,
    pub port: usize,
    /// Which one of how many in this port
    pub place: (usize, usize),
    /// Something is shown in place of what they hold.
    pub covered: bool,
}

/// A gamepad at another device, among those in its port
pub struct Far {
    pub port: usize,
    /// As in `Cell`
    pub place: (usize, usize),
}

pub struct Stage {
    ports: Vec<Outline>,
    /// None: the pads are not on cables.
    sockets: Vec<Socket>,
    /// The last port is not there yet.
    next: bool,
    pub cells: Vec<Cell>,
    pub far: Vec<Far>,
    /// What is pressed, and what of the pads that lights up, in which colour. None: no part in particular
    pressed: Vec<Pressed>,
    lights: Vec<(usize, Option<BezPath>, Color)>,
    labels: Vec<Label>,
    /// Scaled ones
    pictures: Pictures,
    /// Where what each player holds comes from and goes to, in parts of the window's width, and since when
    moves: HashMap<u32, (f64, f64, Instant)>,
    /// The same for how visible it is that somebody can join at a port, which is the next one or not
    joins: HashMap<(usize, bool), (f64, f64, Instant)>,
    /// The middle of what each of `cells` holds: see `go_on`
    middles: Vec<f64>,
    moving: bool,
}

/// How long it takes to another place
const MOVE: Duration = Duration::from_millis(150);

/// Slow at both ends, like a cosine
fn eased((from, to, since): (f64, f64, Instant)) -> f64 {
    let part = (since.elapsed().as_secs_f64() / MOVE.as_secs_f64()).min(1.0);
    if part < 1.0 { from + (to - from) * (1.0 - (part * std::f64::consts::PI).cos()) / 2.0 } else { to }
}

type Pictures = HashMap<(&'static str, u32), ImageData>;

impl Stage {
    /// Is it to be painted again soon?
    pub fn is_moving(&self) -> bool {
        self.moving
    }

    /// Everything goes to where it is now, for the next picture.
    pub fn go_on(&mut self, size: (u32, u32)) {
        let cells: Vec<_> = self.cells.iter().map(|c| (c.host.id, self.cell(c, size))).collect();
        self.moves.retain(|id, _| cells.iter().any(|c| c.0 == *id));
        let mut moving = false;
        let mut towards = |way: &mut (f64, f64, Instant), to: f64| {
            if (way.1 - to).abs() > 1e-9 {
                *way = (eased(*way), to, Instant::now());
            }
            moving |= way.0 != way.1 && way.2.elapsed() < MOVE;
            eased(*way)
        };
        // Whoever is new is there at once.
        let at = |to: f64| (to, to, Instant::now());
        self.middles = cells.into_iter().map(|(id, (left, width))| {
            let to = left + width / 2.0;
            towards(self.moves.entry(id).or_insert_with(|| at(to)), to)
        }).collect();
        let joins: Vec<_> = (0..self.ports.len()).map(|port| ((port, self.is_next(port)), if self.is_used(port) { 0.0 } else { 1.0 })).collect();
        self.joins.retain(|key, _| joins.iter().any(|j| j.0 == *key));
        for (key, to) in joins {
            towards(self.joins.entry(key).or_insert_with(|| at(to)), to);
        }
        self.moving = moving;
    }

    /// How far each of `cells` still is from its place, in parts of the window's width
    pub fn shifts(&self, size: (u32, u32)) -> Vec<f64> {
        self.cells.iter().zip(&self.middles).map(|(cell, middle)| {
            let (left, width) = self.cell(cell, size);
            middle - (left + width / 2.0)
        }).collect()
    }

    /// How visible it is that somebody can join at this port
    pub fn join(&self, port: usize) -> f64 {
        self.joins.get(&(port, self.is_next(port))).map_or(if self.is_used(port) { 0.0 } else { 1.0 }, |way| eased(*way))
    }

    /// `drawings`: the SVG of what is in each port. `before`: the last one, whose pictures are
    /// taken over.
    pub fn new(drawings: &[&str], sockets: Vec<Socket>, next: bool, cells: Vec<Cell>, far: Vec<Far>, before: Option<Stage>) -> Stage {
        let ports = drawings.iter().map(|svg| {
            let (path, width, height) = parse(svg);
            Outline { path, spots: spots(svg), size: (width, height) }
        }).collect();
        let (pictures, moves, joins) = before.map(|s| (s.pictures, s.moves, s.joins)).unwrap_or_default();
        Stage { ports, sockets, next, cells, far, pressed: Vec::new(), lights: Vec::new(), labels: Vec::new(), pictures, moves, joins, middles: Vec::new(), moving: false }
    }

    /// Which of the players' colours each of `cells` has: that of the port, or where several share one,
    /// for the others one that no port has.
    pub fn colours(&self) -> Vec<usize> {
        let mut spare = self.ports.len();
        self.cells.iter().map(|c| {
            if c.place.0 == 0 {
                return c.port % PLAYERS;
            }
            spare += 1;
            (spare - 1) % PLAYERS
        }).collect()
    }

    /// Returns whether anything changed.
    pub fn light(&mut self, pressed: Vec<Pressed>) -> bool {
        if self.pressed == pressed {
            return false;
        }
        self.lights.clear();
        self.labels.clear();
        for (i, one) in pressed.iter().enumerate() {
            let same = |p: &&Pressed| (p.port, p.target) == (one.port, one.target);
            if pressed[..i].iter().any(|p| same(&p)) {
                continue;
            }
            // Several players' are mixed.
            let all: Vec<_> = pressed.iter().filter(same).map(|p| p.colour).collect();
            let [r, g, b] = [0, 1, 2].map(|c| (all.iter().map(|a| a[c] as usize).sum::<usize>() / all.len()) as u8);
            let Some(outline) = self.ports.get(one.port) else { continue };
            // Of several, whoever goes the furthest
            let how = pressed.iter().filter(same).map(|p| p.how).max_by(|a, b| a.far().total_cmp(&b.far())).unwrap_or_default();
            let (shapes, name) = match how {
                How::At(x, y) => (outline.tilted(one.target, (x as f64, y as f64)).into_iter().collect(), None),
                _ => outline.lit(one.target, &one.names),
            };
            let name = name.or(one.names.first());
            let text = one.names.iter().find_map(|n| written(one.target, n).filter(|t| t == "C")).or_else(|| written(one.target, name?));
            if let Some(text) = text {
                let at = shapes.first().map_or_else(|| {
                    // Below each other if no part of the pad is theirs
                    let above = self.lights.iter().filter(|l| l.0 == one.port && l.1.is_none()).count();
                    Point::new(outline.size.0 / 2.0, outline.size.1 * (0.5 + 0.12 * above as f64))
                }, |s| s.bounding_box().center());
                self.labels.push(Label { port: one.port, at, text, colour: opposite([r, g, b]) });
            }
            let colour = Color::from_rgb8(r, g, b).with_alpha(if let How::Partly(far) = how { 0.15 + 0.85 * far.min(1.0) } else { 1.0 });
            if shapes.is_empty() {
                self.lights.push((one.port, None, colour));
            }
            self.lights.extend(shapes.into_iter().map(|s| (one.port, Some(s), colour)));
        }
        self.pressed = pressed;
        true
    }

    /// The left edge of a port's column and its width, in parts of the window's width.
    pub fn column(&self, port: usize, (width, height): (u32, u32)) -> (f64, f64) {
        let n = self.ports.len() as f64 - if self.next { 1.0 - NEXT } else { 0.0 };
        let column = (1.0 / n).min(0.6 * crate::menu::unit((width, height)) / width as f64);
        let part = if self.is_next(port) { NEXT } else { 1.0 };
        ((1.0 - column * n) / 2.0 + column * port as f64, column * part)
    }

    pub fn ports(&self) -> usize {
        self.ports.len()
    }

    pub fn is_next(&self, port: usize) -> bool {
        self.next && port + 1 == self.ports.len()
    }

    /// The same for a player's part of it.
    pub fn cell(&self, cell: &Cell, size: (u32, u32)) -> (f64, f64) {
        self.part(cell.port, cell.place, size)
    }

    pub fn part(&self, port: usize, place: (usize, usize), size: (u32, u32)) -> (f64, f64) {
        let (left, width) = self.column(port, size);
        let width = width / place.1 as f64;
        (left + width * place.0 as f64, width)
    }

    /// From a pad's drawing to where it is in the window
    fn drawn_at(&self, port: usize, size: (u32, u32)) -> Affine {
        let (width, height) = (size.0 as f64, size.1 as f64);
        let (left, column) = self.column(port, size);
        let outline = &self.ports[port];
        let scale = (column * width * 0.78 / outline.size.0).min(PADS.1 * height / outline.size.1);
        // An unused one hangs lower.
        let drop = if self.is_used(port) || self.sockets.is_empty() { 0.0 } else { 0.035 * height };
        let top = PADS.0 * height + drop + (PADS.1 * height - outline.size.1 * scale) / 2.0;
        Affine::translate(((left + column / 2.0) * width - outline.size.0 * scale / 2.0, top)) * Affine::scale(scale)
    }

    /// What to write over the pads: the middle of it, the text and its colour. Signs are drawn by `paint`.
    pub fn labels(&self, size: (u32, u32)) -> Vec<(Point, &str, [u8; 3])> {
        self.labels.iter().filter(|l| sign(&l.text, Point::ZERO, 1.0).is_none()).map(|l| (self.drawn_at(l.port, size) * l.at, l.text.as_str(), l.colour)).collect()
    }

    pub fn is_used(&self, port: usize) -> bool {
        self.cells.iter().any(|c| c.port == port) || self.far.iter().any(|f| f.port == port)
    }

    /// After `go_on`
    pub fn paint(&mut self, scene: &mut impl PaintScene, size: (u32, u32)) {
        let (width, height) = (size.0 as f64, size.1 as f64);
        // As if drawn for a full screen of 1080 lines
        let unit = crate::menu::unit(size) / 1080.0;
        let count = self.ports.len();
        let plugs = self.paint_sockets(scene, width, height, unit);
        for port in 0..count {
            let used = self.is_used(port);
            let colour = Color::WHITE.with_alpha(if used { 1.0 } else { 0.4 });
            let outline = &self.ports[port];
            let place = self.drawn_at(port, size);
            let pen = Stroke::new(2.0 * unit).with_caps(Cap::Round).with_join(Join::Round);
            let whole = self.lights.iter().find(|l| l.0 == port && l.1.is_none()).map(|l| l.2);
            // Its own colour is that of the background too.
            for (_, shape, light) in self.lights.iter().filter(|l| l.0 == port) {
                bloom(scene, &(place * shape.clone().unwrap_or_else(|| outline.path.clone())), *light, unit);
            }
            for (_, shape, light) in self.lights.iter().filter(|l| l.0 == port) {
                if let Some(shape) = shape {
                    scene.fill(Fill::NonZero, place, *light, None, shape, Default::default());
                }
            }
            if let Some(light) = whole {
                scene.stroke(&Stroke::new(9.0 * unit).with_join(Join::Round), Affine::IDENTITY, light, None, &(place * outline.path.clone()), Default::default());
            }
            let mut stroke = |style: &Stroke, shape: &BezPath| scene.stroke(style, Affine::IDENTITY, colour, None, shape, Default::default());
            stroke(&pen, &(place * outline.path.clone()));
            let Some(socket) = plugs.iter().find(|p| p.0 == port).map(|p| p.1) else { continue };
            if !used {
                stroke(&dashes(unit), &empty(socket, unit));
                continue;
            }
            stroke(&pen, &plug(socket, unit));
            let end = place * Point::new(outline.size.0 / 2.0, outline.top_middle());
            let fall = end.y - socket.y;
            let mut cable = BezPath::new();
            cable.move_to(socket);
            cable.curve_to((socket.x, socket.y + fall * 0.62), (end.x, end.y - fall * 0.7), end.into());
            stroke(&pen, &cable);
        }
        for l in &self.labels {
            let Some(shape) = sign(&l.text, self.drawn_at(l.port, size) * l.at, SIGN * unit) else { continue };
            let [r, g, b] = l.colour;
            for (thick, colour) in [(6.0, Color::BLACK), (3.0, Color::from_rgb8(r, g, b))] {
                scene.stroke(&Stroke::new(thick * unit).with_join(Join::Miter), Affine::IDENTITY, colour, None, &shape, Default::default());
            }
        }
        for far in &self.far {
            let (left, cell) = self.part(far.port, far.place, size);
            let side = (HOSTS.1 * height * 0.8).min(cell * width * 0.7);
            radiate(scene, Point::new((left + cell / 2.0) * width, (HOSTS.0 + 0.01) * height), side);
        }
        let cells: Vec<_> = self.cells.iter().zip(&self.middles).filter(|c| !c.0.covered).map(|(c, middle)| (*middle, self.cell(c, size).1, c.host.model.picture(), c.host.bus, c.host.steams)).collect();
        for (middle, cell, picture, bus, steams) in cells {
            let middle = middle * width;
            let area = Rect::from_center_size((middle, (HOSTS.0 + HOSTS.1 / 2.0) * height), (cell * width * 0.85, HOSTS.1 * height));
            draw(&mut self.pictures, scene, picture, area, None);
            let bus = match bus {
                // Its receiver is on USB.
                Bus::Usb | Bus::Wireless => Some((("usb", include_bytes!("../assets/gamepads/host/usb.png") as &[u8]), None)),
                Bus::Bluetooth => Some((("bluetooth", include_bytes!("../assets/gamepads/host/bluetooth.png") as &[u8]), Some([0x33, 0x66, 0xee]))),
                Bus::BuiltIn | Bus::Other => None,
            };
            let steam = steams.then_some((("steaminput", include_bytes!("../assets/gamepads/host/steaminput.png") as &[u8]), None));
            // Where, and how large
            let places = if bus.is_some() && steams { [(SIGNS - 0.02, 0.05), (SIGNS + 0.03, 0.045)] } else { [(SIGNS, 0.08), (SIGNS, 0.06)] };
            for ((sign, tint), (y, side)) in [bus, steam].into_iter().zip(places).filter_map(|(sign, place)| Some((sign?, place))) {
                let side = (side * height).min(cell * width * 0.2);
                draw(&mut self.pictures, scene, sign, Rect::from_center_size((middle - cell * width * 0.4, y * height), (side, side)), tint);
            }
        }
    }
}

/// The PlayStation's, which not every font has. `half`: of its size
fn sign(name: &str, at: Point, half: f64) -> Option<BezPath> {
    let around = |points: &[(f64, f64)]| polygon(&points.iter().map(|p| at + Vec2::new(p.0, p.1) * half).collect::<Vec<_>>());
    Some(match name {
        "TRIANGLE" => around(&[(0.0, -1.0), (1.1, 0.85), (-1.1, 0.85)]),
        "SQUARE" => around(&[(-0.9, -0.9), (0.9, -0.9), (0.9, 0.9), (-0.9, 0.9)]),
        "CIRCLE" => Circle::new(at, half).to_path(0.1),
        "CROSS" => {
            let mut both = Line::new(at - Vec2::new(half, half), at + Vec2::new(half, half)).to_path(0.1);
            both.extend(Line::new(at + Vec2::new(half, -half), at + Vec2::new(-half, half)).to_path(0.1));
            both
        }
        _ => return None,
    })
}

/// Something that sends: a dot with parts of circles above it. `top`: the middle of its upper edge
fn radiate(scene: &mut impl PaintScene, top: Point, side: f64) {
    let dot = top + (0.0, side * 0.86);
    scene.fill(Fill::NonZero, Affine::IDENTITY, Color::WHITE, None, &Circle::new(dot, side * 0.09), Default::default());
    let pen = Stroke::new(side * 0.075).with_caps(Cap::Round);
    for ring in 1..=3 {
        let radius = side * (0.05 + 0.25 * ring as f64);
        // From the upper left to the upper right
        let arc = kurbo::Arc::new(dot, (radius, radius), -0.75 * std::f64::consts::PI, 0.5 * std::f64::consts::PI, 0.0);
        scene.stroke(&pen, Affine::IDENTITY, Color::WHITE, None, &arc.to_path(0.1), Default::default());
    }
}

/// A glow around a shape: white, that quickly turns into `colour` and fades. The less opaque that is, the weaker
fn bloom(scene: &mut impl PaintScene, shape: &BezPath, colour: Color, unit: f64) {
    const RINGS: usize = 14;
    const REACH: f64 = 38.0;
    let mut before = 0.0;
    // The widest first; each adds what is missing to how strong it is that close.
    for ring in (1..=RINGS).rev() {
        let far = ring as f64 / RINGS as f64;
        let there = 0.95 * colour.components[3] as f64 * (1.0 - (ring - 1) as f64 / RINGS as f64).powf(1.9);
        let tint = Color::WHITE.lerp_rect(colour, (far * 1.5 - 0.3).clamp(0.0, 1.0) as f32).with_alpha(((there - before) / (1.0 - before)) as f32);
        let pen = Stroke::new(2.0 * REACH * far * unit).with_caps(Cap::Round).with_join(Join::Round);
        scene.stroke(&pen, Affine::IDENTITY, tint, None, shape, Default::default());
        before = there;
    }
}

/// An empty socket
fn empty(at: Point, unit: f64) -> BezPath {
    Circle::new((at.x, at.y - 15.0 * unit), 16.0 * unit).to_path(0.1)
}

fn dashes(unit: f64) -> Stroke {
    Stroke::new(2.0 * unit).with_dashes(0.0, [7.0 * unit, 6.0 * unit])
}

/// A plug, whose cable goes on from here
fn plug(at: Point, unit: f64) -> BezPath {
    let plug = Rect::new(-14.0, -30.0, 14.0, 0.0);
    let mut path = BezPath::new();
    path.move_to((plug.x0, plug.y0));
    path.line_to((plug.x0, -6.0));
    path.quad_to((plug.x0, 0.0), (plug.x0 + 6.0, 0.0));
    path.line_to((plug.x1 - 6.0, 0.0));
    path.quad_to((plug.x1, 0.0), (plug.x1, -6.0));
    path.line_to((plug.x1, plug.y0));
    Affine::translate(at.to_vec2()) * Affine::scale(unit) * path
}

impl Stage {
    /// The console's sockets with the adapters in them. Returns where each port's plug goes.
    fn paint_sockets(&self, scene: &mut impl PaintScene, width: f64, height: f64, unit: f64) -> Vec<(usize, Point)> {
        // In sockets' widths; adapters stand apart.
        const APART: f64 = 0.35;
        let part = |s: &Socket| s.players.len().max(1) as f64 + if s.adapter { APART } else { 0.0 };
        let all: f64 = self.sockets.iter().map(part).sum();
        let step = (165.0 * unit).min(0.94 * width / all.max(1.0));
        let mut left = (width - all * step) / 2.0;
        let pen = Stroke::new(2.0 * unit).with_caps(Cap::Round).with_join(Join::Round);
        let mut plugs = Vec::new();
        for s in &self.sockets {
            let whole = part(s) * step;
            let middle = left + whole / 2.0;
            if s.adapter {
                let y = ADAPTERS * height;
                plugs.extend(s.players.iter().enumerate().map(|(i, p)| (*p, Point::new(left + (i as f64 + 0.5 + APART / 2.0) * step, y))));
                let top = y - 42.0 * unit;
                let body = Rect::new(left + 0.15 * step, top, left + whole - 0.15 * step, y - 12.0 * unit).to_rounded_rect(8.0 * unit);
                let mut line = |shape: &BezPath| scene.stroke(&pen, Affine::IDENTITY, Color::WHITE, None, shape, Default::default());
                line(&body.to_path(0.1));
                for lead in 0..s.leads {
                    let at = Point::new(middle + (lead as f64 - (s.leads as f64 - 1.0) / 2.0) * step, SOCKETS * height);
                    line(&plug(at, unit));
                    line(&Line::new(at, (at.x, top)).to_path(0.1));
                }
            } else if let Some(player) = s.players.first() {
                plugs.push((*player, Point::new(middle, SOCKETS * height)));
            } else {
                let at = Point::new(middle, SOCKETS * height);
                scene.stroke(&dashes(unit), Affine::IDENTITY, Color::WHITE.with_alpha(0.4), None, &empty(at, unit), Default::default());
            }
            left += whole;
        }
        plugs
    }
}

impl Outline {
    /// The smallest shape around a point
    fn around(&self, at: Point) -> Option<BezPath> {
        let mut all: Vec<BezPath> = Vec::new();
        for e in self.path.elements() {
            if matches!(e, PathEl::MoveTo(_)) {
                all.push(BezPath::new());
            }
            all.last_mut()?.push(*e);
        }
        for shape in all.iter_mut().filter(|s| !matches!(s.elements().last(), Some(PathEl::ClosePath))) {
            shape.close_path();
        }
        all.into_iter().filter(|s| s.contains(at)).min_by(|a, b| a.area().abs().total_cmp(&b.area().abs()))
    }

    /// One direction of a cross or a stick: left, right, up, down
    fn way(&self, spot: &Spot, way: usize) -> Option<BezPath> {
        let [x, y, far] = *spot.at.get(..3)? else { return None };
        let middle = Point::new(x, y);
        let to = [Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, -1.0), Vec2::new(0.0, 1.0)][way];
        let (sin, cos) = spot.at.get(3).copied().unwrap_or(0.0).to_radians().sin_cos();
        let to = Vec2::new(to.x * cos - to.y * sin, to.x * sin + to.y * cos);
        let aside = Vec2::new(-to.y, to.x);
        if spot.drawn {
            let (near, far, half) = (middle + to * far * 0.3, middle + to * far, aside * far * 0.3);
            return Some(polygon(&[near + half, far + half, far - half, near - half]));
        }
        let shape = self.around(middle + to * far)?;
        if !shape.contains(middle) {
            return Some(shape);
        }
        // It is all one piece: only what is on this side
        let mut points = Vec::new();
        kurbo::flatten(shape.elements().iter().copied(), 0.1, |e| if let PathEl::MoveTo(p) | PathEl::LineTo(p) = e { points.push(p) });
        Some(polygon(&cut(&cut(&points, middle, to + aside), middle, to - aside)))
    }

    /// A stick's top where it is tilted to: as far as `way` is all the way
    fn tilted(&self, target: usize, (x, y): (f64, f64)) -> Option<BezPath> {
        let spot = self.spots.iter().find(|s| s.name == if target < 20 { "stick" } else { "right" })?;
        let [left, top, far] = *spot.at.get(..3)? else { return None };
        // The corners of a square are not further away.
        let by = Vec2::new(x, y) / x.hypot(y).max(1.0) * far;
        Some(Circle::new(Point::new(left, top) + by, far * 0.7).to_path(0.1))
    }

    /// What lights up for a target (see `input::TARGETS`), and by which of the names it was found
    fn lit<'a>(&self, target: usize, names: &'a [String]) -> (Vec<BezPath>, Option<&'a String>) {
        for name in names {
            let found: Vec<BezPath> = self.spots.iter().filter(|s| s.name.eq_ignore_ascii_case(name)).filter_map(|s| {
                let at = Point::new(*s.at.first()?, *s.at.get(1)?);
                if !s.drawn {
                    return self.around(at);
                }
                let (width, height) = (s.at.get(2)? * 2.0, s.at.get(3)? * 2.0);
                Some(Rect::from_center_size(at, (width, height)).to_rounded_rect(width.min(height) / 2.0).to_path(0.1))
            }).collect();
            if !found.is_empty() {
                return (found, Some(name));
            }
        }
        let (what, way) = match target {
            4 | 5 => ("ways", target - 2),
            6 | 7 => ("ways", target - 6),
            16..=19 => ("stick", target - 16),
            20..=23 => ("right", target - 20),
            _ => return (Vec::new(), None),
        };
        (self.spots.iter().find(|s| s.name == what).and_then(|s| self.way(s, way)).into_iter().collect(), None)
    }

    /// Where a vertical line through the middle first meets the outline: the cable goes there.
    fn top_middle(&self) -> f64 {
        let middle = self.size.0 / 2.0;
        let line = Line::new((middle, -10.0), (middle, self.size.1 + 10.0));
        self.path.segments().flat_map(|s| s.intersect_line(line).into_iter().map(move |i| s.eval(i.segment_t).y)).fold(f64::INFINITY, f64::min).min(self.size.1)
    }
}

fn polygon(points: &[Point]) -> BezPath {
    let mut path = BezPath::new();
    for (i, p) in points.iter().enumerate() {
        if i == 0 { path.move_to(*p) } else { path.line_to(*p) }
    }
    path.close_path();
    path
}

/// As large as fits. `tint`: another colour for a white one.
fn draw(pictures: &mut Pictures, scene: &mut impl PaintScene, (name, png): (&'static str, &[u8]), area: Rect, tint: Option<[u8; 3]>) {
    let key = (name, area.width() as u32);
    if let Entry::Vacant(missing) = pictures.entry(key) {
        let Ok(picture) = image::load_from_memory(png) else { return };
        let mut picture = picture.to_rgba8();
        for p in picture.pixels_mut() {
            let a = p.0[3] as u32;
            // Multiplied first, or the colour of what is transparent would show at the edges.
            (0..3).for_each(|i| p.0[i] = (tint.map_or(p.0[i], |t| t[i]) as u32 * a / 255) as u8);
        }
        let scale = (area.width() / picture.width() as f64).min(area.height() / picture.height() as f64);
        let size = |n: u32| ((n as f64 * scale) as u32).max(1);
        let small = image::imageops::resize(&picture, size(picture.width()), size(picture.height()), image::imageops::FilterType::CatmullRom);
        let (width, height) = small.dimensions();
        missing.insert(ImageData {
            data: Blob::new(Arc::new(small.into_raw())), format: ImageFormat::Rgba8, alpha_type: ImageAlphaType::AlphaPremultiplied, width, height,
        });
    }
    let image = &pictures[&key];
    let corner = area.center() - (image.width as f64 / 2.0, image.height as f64 / 2.0);
    scene.draw_image(ImageBrushRef { image, sampler: ImageSampler::default() }, Affine::translate((corner.x.round(), corner.y.round())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines() {
        for file in std::fs::read_dir("assets/gamepads/emulated").unwrap() {
            let path = file.unwrap().path();
            let (outline, width, height) = parse(&std::fs::read_to_string(&path).unwrap());
            let bounds = outline.bounding_box();
            assert!(bounds.x0 > -1.0 && bounds.y0 > -1.0 && bounds.x1 < width + 1.0 && bounds.y1 < height + 1.0, "{path:?}: {bounds:?} in {width} x {height}");
            assert!(bounds.width().max(bounds.height()) > 100.0, "{path:?}: {bounds:?}");
            let top = Outline { path: outline, spots: Vec::new(), size: (width, height) }.top_middle();
            assert!((-1.0..height).contains(&top), "{path:?}: {top}");
        }
    }

    fn pad(name: &str) -> Outline {
        let svg = std::fs::read_to_string(format!("assets/gamepads/emulated/{name}.svg")).unwrap();
        let (path, width, height) = parse(&svg);
        Outline { path, spots: spots(&svg), size: (width, height) }
    }

    /// All that is said of the drawings leads to something small, and no two buttons to the same.
    #[test]
    fn places_of_buttons() {
        for file in std::fs::read_dir("assets/gamepads/emulated").unwrap() {
            let name = file.unwrap().path().file_stem().unwrap().to_string_lossy().into_owned();
            let pad = pad(&name);
            assert!(!pad.spots.is_empty(), "{name}");
            let mut all: Vec<(String, Rect)> = Vec::new();
            for spot in &pad.spots {
                let shapes = match spot.name.as_str() {
                    "ways" | "stick" | "right" => (0..4).map(|w| pad.way(spot, w).unwrap_or_else(|| panic!("{name}: {} {w}", spot.name))).collect(),
                    other => pad.lit(usize::MAX, &[other.to_string()]).0,
                };
                assert!(!shapes.is_empty(), "{name}: {}", spot.name);
                for (i, shape) in shapes.iter().enumerate() {
                    let area = shape.area().abs();
                    assert!((4.0..5000.0).contains(&area) && area < 0.2 * pad.size.0 * pad.size.1, "{name}: {} {i} has {area}", spot.name);
                    all.push((spot.name.clone(), shape.bounding_box()));
                }
            }
            for (i, (a, box_a)) in all.iter().enumerate() {
                // A stick is also a button, and the Virtual Boy's left cross both.
                let stick = |n: &str| ["stick", "right", "L3", "R3"].contains(&n) || name == "vb";
                for (b, box_b) in all[..i].iter().filter(|o| o.0 != *a && !stick(a) && !stick(&o.0)) {
                    assert!(box_a.intersect(*box_b).area() < 0.4 * box_a.area().min(box_b.area()), "{name}: {a} and {b}");
                }
            }
        }
    }

    #[test]
    fn directions() {
        let nes = pad("nes");
        let of = |target| nes.lit(target, &[]).0[0].bounding_box().center();
        let (up, down, left, right) = (of(4), of(5), of(6), of(7));
        assert!(up.y < left.y && left.y < down.y && left.x < up.x && up.x < right.x, "{up:?} {down:?} {left:?} {right:?}");
        assert!(nes.lit(12, &["L2".into()]).0.is_empty());
        // The Wii Remote's is turned with it.
        let up = pad("wii").lit(4, &[]).0[0].bounding_box().center();
        assert!(up.x > 168.0 && up.y < 32.0, "{up:?}");
    }

    #[test]
    fn sticks_by_degrees() {
        let ps2 = pad("ps2");
        let at = |target, x, y| ps2.tilted(target, (x, y)).unwrap().bounding_box().center();
        let near = |a: Point, b: (f64, f64)| (a - Point::from(b)).hypot() < 0.1;
        assert!(near(at(16, 0.0, 0.0), (70.0, 78.0)) && near(at(16, 0.5, 0.0), (73.0, 78.0)) && near(at(20, 0.0, -1.0), (130.0, 72.0)));
        assert!((at(16, 1.0, 1.0) - Point::new(70.0, 78.0)).hypot() < 6.1);
        assert!(pad("nes").tilted(16, (1.0, 0.0)).is_none());
    }

    /// What a player holds goes over to another place, and does not jump.
    #[test]
    fn slides_to_another_port() {
        let nes = include_str!("../assets/gamepads/emulated/nes.svg");
        let size = (1280, 720);
        let at = |port, before| Stage::new(&[nes; 2], Vec::new(), false, vec![Cell { host: Host::keyboard(), port, place: (0, 1), covered: false }], Vec::new(), before);
        let mut stage = at(0, None);
        let middle = |stage: &mut Stage| {
            stage.go_on(size);
            stage.middles[0]
        };
        let from = middle(&mut stage);
        assert!(!stage.is_moving() && stage.shifts(size) == [0.0] && (stage.join(0), stage.join(1)) == (0.0, 1.0));
        let mut stage = at(1, Some(stage));
        let (first, to) = (middle(&mut stage), middle(&mut at(1, None)));
        // What is written goes with it, and who can join where changes meanwhile.
        assert!((stage.shifts(size)[0] - (first - to)).abs() < 1e-9 && stage.join(0) < 0.2 && stage.join(1) > 0.8);
        assert!(stage.is_moving() && first < from + 0.1 * (to - from) && to > from + 0.2);
        std::thread::sleep(MOVE);
        assert!(middle(&mut stage) == to && !stage.is_moving() && stage.shifts(size) == [0.0] && (stage.join(0), stage.join(1)) == (1.0, 0.0));
        let since = |part: f64| Instant::now() - MOVE.mul_f64(part);
        let half = eased((0.0, 1.0, since(0.5)));
        assert!((half - 0.5).abs() < 0.1 && eased((0.0, 1.0, since(0.25))) < 0.25, "{half}");
    }

    #[test]
    fn mixed_colours() {
        let mut stage = Stage::new(&[include_str!("../assets/gamepads/emulated/nes.svg")], Vec::new(), false, Vec::new(), Vec::new(), None);
        assert_eq!(opposite([0, 0, 255]), [255, 255, 76]);
        assert_eq!((written(8, "Select"), written(20, "C left"), written(20, "C stick left"), written(6, "D-pad left")), (Some("SELECT".into()), Some("C".into()), None, None));
        let a = |colour| Pressed { port: 0, target: 8, names: vec!["A".into()], colour, how: How::Fully };
        assert!(stage.light(vec![a([200, 0, 0]), a([0, 0, 100])]) && !stage.light(vec![a([200, 0, 0]), a([0, 0, 100])]));
        assert!(stage.lights.len() == 1 && stage.lights[0].1.is_some() && stage.lights[0].2 == Color::from_rgb8(100, 0, 50));
        assert!(stage.light(Vec::new()) && stage.lights.is_empty());
        let half = Pressed { how: How::Partly(0.5), ..a([200, 0, 0]) };
        assert!(stage.light(vec![half.clone()]) && (0.5..0.6).contains(&stage.lights[0].2.components[3]));
        assert!(stage.light(vec![half, a([200, 0, 0])]) && stage.lights[0].2.components[3] == 1.0);
    }
}
