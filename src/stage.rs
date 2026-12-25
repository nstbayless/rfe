//! The picture of the gamepad setup in big picture mode: the system's pads on their cables, and
//! below them what the players hold.
use crate::input::{Bus, Host};
use crate::multitap::Socket;
use anyrender::PaintScene;
use kurbo::{Affine, BezPath, Cap, Circle, Join, Line, ParamCurve, Point, Rect, Shape, Stroke};
use peniko::{Blob, Color, ImageAlphaType, ImageBrushRef, ImageData, ImageFormat, ImageSampler};
use std::collections::{hash_map::Entry, HashMap};
use std::sync::Arc;

/// The files in assets/gamepads/emulated have one path on a line, and nothing else to know.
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

/// How wide the column is of a port that takes a multitap first
const NEXT: f64 = 0.5;

/// Heights in parts of the window's: sockets, emulated pads (top and height), hosts, their signs
const SOCKETS: f64 = 0.08;
/// The adapters' own
const ADAPTERS: f64 = 0.128;
const PADS: (f64, f64) = (0.19, 0.27);
const HOSTS: (f64, f64) = (0.6, 0.24);
const SIGNS: f64 = 0.9;

struct Outline {
    path: BezPath,
    size: (f64, f64),
}

/// A player's part of the picture: in the column of their port, which they may share.
pub struct Cell {
    pub host: Host,
    pub port: usize,
    /// Which one of how many in this port
    pub place: (usize, usize),
}

pub struct Stage {
    ports: Vec<Outline>,
    /// None: the pads are not on cables.
    sockets: Vec<Socket>,
    /// The last port is not there yet.
    next: bool,
    pub cells: Vec<Cell>,
    /// Scaled ones
    pictures: Pictures,
}

type Pictures = HashMap<(&'static str, u32), ImageData>;

impl Stage {
    /// `drawings`: the SVG of what is in each port. `before`: the last one, whose pictures are
    /// taken over.
    pub fn new(drawings: &[&str], sockets: Vec<Socket>, next: bool, cells: Vec<Cell>, before: Option<Stage>) -> Stage {
        let ports = drawings.iter().map(|svg| {
            let (path, width, height) = parse(svg);
            Outline { path, size: (width, height) }
        }).collect();
        Stage { ports, sockets, next, cells, pictures: before.map(|s| s.pictures).unwrap_or_default() }
    }

    /// The left edge of a port's column and its width, in parts of the window's width.
    pub fn column(&self, port: usize, (width, height): (u32, u32)) -> (f64, f64) {
        let n = self.ports.len() as f64 - if self.next { 1.0 - NEXT } else { 0.0 };
        let column = (1.0 / n).min(0.6 * height as f64 / width as f64);
        let part = if self.is_next(port) { NEXT } else { 1.0 };
        ((1.0 - column * n) / 2.0 + column * port as f64, column * part)
    }

    pub fn is_next(&self, port: usize) -> bool {
        self.next && port + 1 == self.ports.len()
    }

    /// The same for a player's part of it.
    pub fn cell(&self, cell: &Cell, size: (u32, u32)) -> (f64, f64) {
        let (left, width) = self.column(cell.port, size);
        let width = width / cell.place.1 as f64;
        (left + width * cell.place.0 as f64, width)
    }

    pub fn paint(&mut self, scene: &mut impl PaintScene, size: (u32, u32)) {
        let (width, height) = (size.0 as f64, size.1 as f64);
        // As if drawn for a full screen of 1080 lines
        let unit = height / 1080.0;
        let count = self.ports.len();
        let cables = !self.sockets.is_empty();
        let plugs = self.paint_sockets(scene, width, height);
        for port in 0..count {
            let used = self.cells.iter().any(|c| c.port == port);
            let colour = Color::WHITE.with_alpha(if used { 1.0 } else { 0.4 });
            let (left, column) = self.column(port, size);
            let middle = (left + column / 2.0) * width;
            let outline = &self.ports[port];
            let scale = (column * width * 0.78 / outline.size.0).min(PADS.1 * height / outline.size.1);
            // An unused one hangs lower.
            let drop = if used || !cables { 0.0 } else { 0.035 * height };
            let top = PADS.0 * height + drop + (PADS.1 * height - outline.size.1 * scale) / 2.0;
            let place = Affine::translate((middle - outline.size.0 * scale / 2.0, top)) * Affine::scale(scale);
            let pen = Stroke::new(2.0 * unit).with_caps(Cap::Round).with_join(Join::Round);
            let mut stroke = |style: &Stroke, shape: &BezPath| scene.stroke(style, Affine::IDENTITY, colour, None, shape, Default::default());
            stroke(&pen, &(place * outline.path.clone()));
            let Some(socket) = plugs.iter().find(|p| p.0 == port).map(|p| p.1) else { continue };
            if !used {
                stroke(&dashes(unit), &empty(socket, unit));
                continue;
            }
            stroke(&pen, &plug(socket, unit));
            let end = Point::new(middle, top + outline.top_middle() * scale);
            let fall = end.y - socket.y;
            let mut cable = BezPath::new();
            cable.move_to(socket);
            cable.curve_to((socket.x, socket.y + fall * 0.62), (end.x, end.y - fall * 0.7), end.into());
            stroke(&pen, &cable);
        }
        let cells: Vec<_> = self.cells.iter().map(|c| (self.cell(c, size), c.host.model.kind.picture(), c.host.bus)).collect();
        for ((left, cell), picture, bus) in cells {
            let middle = (left + cell / 2.0) * width;
            let area = Rect::from_center_size((middle, (HOSTS.0 + HOSTS.1 / 2.0) * height), (cell * width * 0.85, HOSTS.1 * height));
            draw(&mut self.pictures, scene, picture, area, None);
            let (sign, tint) = match bus {
                Bus::Usb => (("usb", include_bytes!("../assets/gamepads/host/usb.png") as &[u8]), None),
                Bus::Bluetooth => (("bluetooth", include_bytes!("../assets/gamepads/host/bluetooth.png") as &[u8]), Some([0x33, 0x66, 0xee])),
                Bus::Wireless | Bus::BuiltIn | Bus::Other => continue,
            };
            let side = (0.08 * height).min(cell * width * 0.2);
            draw(&mut self.pictures, scene, sign, Rect::from_center_size((middle - cell * width * 0.4, SIGNS * height), (side, side)), tint);
        }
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
    fn paint_sockets(&self, scene: &mut impl PaintScene, width: f64, height: f64) -> Vec<(usize, Point)> {
        let unit = height / 1080.0;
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
    /// Where a vertical line through the middle first meets the outline: the cable goes there.
    fn top_middle(&self) -> f64 {
        let middle = self.size.0 / 2.0;
        let line = Line::new((middle, -10.0), (middle, self.size.1 + 10.0));
        self.path.segments().flat_map(|s| s.intersect_line(line).into_iter().map(move |i| s.eval(i.segment_t).y)).fold(f64::INFINITY, f64::min).min(self.size.1)
    }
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
            assert!(bounds.width() > 100.0, "{path:?}: {bounds:?}");
            let top = Outline { path: outline, size: (width, height) }.top_middle();
            assert!((-1.0..height).contains(&top), "{path:?}: {top}");
        }
    }
}
