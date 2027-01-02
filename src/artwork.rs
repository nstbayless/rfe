//! The pictures on the main screen. Categories are in a window of materia-ui's; games have no
//! background, only their own shadow. They are box art, or
//! where there is none a cartridge or disc of the game's system. Those are RetroArch's icons, and
//! their labels are made here for each game from a texture, two colours and the title, always
//! the same ones for the same name (assets/home).
use crate::warm::Whereabouts;
use crate::menu::Sprite;
use anyrender::types::AntiAliasing;
use anyrender::{ImageRenderer, PaintScene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use image::{imageops, RgbaImage};
use kurbo::{Affine, BezPath, Cap, Join, RoundedRect, Shape, Stroke};
use peniko::{Color, Fill, Gradient};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use std::path::PathBuf;

/// MEDIA, TEXTURES and FONTS: names and contents of what is in assets/home
mod assets {
    include!(concat!(env!("OUT_DIR"), "/home_assets.rs"));
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// Up to four boxes. If there are none:
    pub boxes: Vec<PathBuf>,
    /// The name of one in assets/home/media
    pub shape: String,
    /// Written on it
    pub title: String,
    /// What its lower part fades into
    pub below: Option<Box<Picture>>,
}

// In parts of the picture's side
/// What is left free around it, for the shadow and the highlight
pub const AROUND: f64 = 0.07;
const SHADOW: f64 = 0.0644;
const HIGHLIGHT: f64 = 0.019;
const DARK_GREY: [u8; 3] = [38, 40, 46];
const GOLD: [u8; 3] = [255, 224, 138];

/// How far things are from the edge of a window
const INSET: f64 = 0.075;

/// The picture with its shadow, and the highlight that goes over it. `window`: what it is in, if
/// anything, as large as `side`, which is without what is around
pub fn draw(picture: &Picture, window: Option<Sprite>, side: u32) -> (Sprite, Sprite) {
    let around = (side as f64 * AROUND).round() as u32;
    let mut canvas = RgbaImage::new(side + 2 * around, side + 2 * around);
    let full = around;
    let (mut side, mut around, whole) = (side, around, side);
    if let Some(window) = window {
        let mut pixels = window.pixels;
        for p in pixels.chunks_exact_mut(4).filter(|p| p[3] > 0) {
            let a = p[3] as u32;
            p[..3].iter_mut().for_each(|c| *c = (*c as u32 * 255 / a).min(255) as u8);
        }
        if let Some(window) = RgbaImage::from_raw(window.size.0, window.size.1, pixels) {
            imageops::overlay(&mut canvas, &window, full as i64, full as i64);
        }
        let inset = (side as f64 * INSET).round() as u32;
        (side, around) = (side - 2 * inset, around + inset);
    }
    // In a window things are in the middle, otherwise they all stand on the same line.
    let low = if side == whole { 1.0 } else { 0.5 };
    let boxes: Vec<RgbaImage> = picture.boxes.iter().filter_map(|f| crate::library::open_picture(f)).collect();
    if let Some(below) = &picture.below {
        let both = faded(&alone(picture, side), &alone(below, side));
        let (x, y) = ((side - both.width()) / 2, ((side - both.height()) as f64 * low) as u32);
        imageops::overlay(&mut canvas, &both, (x + around) as i64, (y + around) as i64);
    } else if boxes.is_empty() {
        let shape = media(&picture.shape, &picture.title, side);
        let (x, y) = ((side - shape.width()) / 2, ((side - shape.height()) as f64 * low) as u32);
        imageops::overlay(&mut canvas, &shape, (x + around) as i64, (y + around) as i64);
    } else {
        let columns = if boxes.len() > 1 { 2 } else { 1 };
        let rows = boxes.len().div_ceil(columns);
        let gap = side as f64 * 0.045;
        let cell = |n: usize| (side as f64 - gap * (n as f64 - 1.0)) / n as f64;
        let (width, height) = (cell(columns), cell(rows));
        for (i, b) in boxes.iter().enumerate() {
            let small = fit(b, width, height);
            let x = (i % columns) as f64 * (width + gap) + (width - small.width() as f64) / 2.0;
            let y = (i / columns) as f64 * (height + gap) + (height - small.height() as f64) * low;
            imageops::overlay(&mut canvas, &small, x.round() as i64 + around as i64, y.round() as i64 + around as i64);
        }
    }
    let size = canvas.dimensions();
    let alpha: Vec<u8> = canvas.pixels().map(|p| p[3]).collect();
    let glow = highlight(&alpha, size, whole as f64 * HIGHLIGHT);
    let away = (whole as f64 * SHADOW).round() as u32;
    let mut pixels = Vec::with_capacity(alpha.len() * 4);
    for (x, y, p) in canvas.enumerate_pixels() {
        let shadow = if x >= away && y >= away { alpha[((y - away) * size.0 + x - away) as usize] as u32 } else { 0 };
        let (a, below) = (p[3] as u32, shadow * (255 - p[3] as u32) / 255);
        pixels.extend([0, 1, 2].map(|c| ((p[c] as u32 * a + DARK_GREY[c] as u32 * below) / 255) as u8));
        pixels.push((a + below) as u8);
    }
    (Sprite { size, pixels }, glow)
}

/// How far a blurred picture reaches out on each side. `side`: as for `draw`
pub fn blur_reach(side: u32) -> u32 {
    3 * (side as f64 * 0.013).round().max(1.0) as u32
}

/// The same picture out of focus, and larger by `reach` on each side
pub fn blur(sprite: &Sprite, reach: u32) -> Sprite {
    let (w, h, r) = (sprite.size.0 as usize, sprite.size.1 as usize, reach as usize);
    let size = (w + 2 * r, h + 2 * r);
    let mut pixels = vec![0u8; size.0 * size.1 * 4];
    for (y, row) in sprite.pixels.chunks_exact(w * 4).enumerate() {
        pixels[((y + r) * size.0 + r) * 4..][..w * 4].copy_from_slice(row);
    }
    // Three times the mean of what is near looks like a real blur. Each turns the picture on its
    // side, so that rows and columns are the same work.
    let near = r / 3;
    let (mut from, mut wide, mut high) = (pixels, size.0, size.1);
    for _ in 0..2 {
        for _ in 0..3 {
            let mut to = vec![0u8; from.len()];
            for (row, out) in from.chunks_exact(wide * 4).zip(to.chunks_exact_mut(wide * 4)) {
                for c in 0..4 {
                    let at = |x: usize| row[x * 4 + c] as u32;
                    let mut sum: u32 = (0..near.min(wide)).map(at).sum();
                    for x in 0..wide {
                        sum += if x + near < wide { at(x + near) } else { 0 };
                        out[x * 4 + c] = (sum / (2 * near as u32 + 1)) as u8;
                        sum -= if x >= near { at(x - near) } else { 0 };
                    }
                }
            }
            from = to;
        }
        let mut turned = vec![0u8; from.len()];
        for y in 0..high {
            for x in 0..wide {
                turned[(x * high + y) * 4..][..4].copy_from_slice(&from[(y * wide + x) * 4..][..4]);
            }
        }
        (from, wide, high) = (turned, high, wide);
    }
    Sprite { size: (size.0 as u32, size.1 as u32), pixels: from }
}

/// One box or cartridge, as large as there is room for
fn alone(picture: &Picture, side: u32) -> RgbaImage {
    match picture.boxes.iter().find_map(|f| crate::library::open_picture(f)) {
        Some(b) => fit(&b, side as f64, side as f64),
        None => media(&picture.shape, &picture.title, side),
    }
}

/// The upper third is of the first picture and the lower one of the second, and between them one becomes the other.
fn faded(above: &RgbaImage, below: &RgbaImage) -> RgbaImage {
    let (w, h) = above.dimensions();
    // The second takes the place of the first: what it has more is cut off at the sides or at the top.
    let scale = (w as f64 / below.width().max(1) as f64).max(h as f64 / below.height().max(1) as f64);
    let size = |n: u32, least: u32| ((n as f64 * scale).round() as u32).max(least);
    let below = imageops::resize(below, size(below.width(), w), size(below.height(), h), imageops::FilterType::CatmullRom);
    let (left, top) = ((below.width() - w) / 2, below.height() - h);
    RgbaImage::from_fn(w, h, |x, y| {
        let part = (((y as f64 + 0.5) / h as f64) * 3.0 - 1.0).clamp(0.0, 1.0);
        let (a, b) = (above.get_pixel(x, y), below.get_pixel(x + left, y + top));
        let (from, to) = (a[3] as f64 * (1.0 - part), b[3] as f64 * part);
        let alpha = from + to;
        let mix = |c: usize| if alpha > 0.0 { ((a[c] as f64 * from + b[c] as f64 * to) / alpha).round() as u8 } else { 0 };
        image::Rgba([mix(0), mix(1), mix(2), alpha.round() as u8])
    })
}

fn fit(image: &RgbaImage, width: f64, height: f64) -> RgbaImage {
    let (w, h) = (image.width().max(1) as f64, image.height().max(1) as f64);
    let scale = (width / w).min(height / h);
    imageops::resize(image, ((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1), imageops::FilterType::CatmullRom)
}

/// A golden line round everything that can be seen, with a thin dark one outside it: some
/// backgrounds are golden, too.
fn highlight(alpha: &[u8], (width, height): (u32, u32), thick: f64) -> Sprite {
    let (w, h) = (width as usize, height as usize);
    // How far it is to something in the same row
    let mut near = vec![f32::MAX; w * h];
    for y in 0..h {
        for backwards in [false, true] {
            let mut last = f32::MAX;
            for i in 0..w {
                let at = y * w + if backwards { w - 1 - i } else { i };
                last = if alpha[at] > 127 { 0.0 } else { last + 1.0 };
                near[at] = near[at].min(last);
            }
        }
    }
    let across = |thick: f64| -> Vec<(i64, f32)> {
        let reach = thick.floor() as i64;
        (-reach..=reach).map(|dy| (dy, (thick * thick - (dy * dy) as f64).sqrt() as f32)).collect()
    };
    let (gold, all) = (across(thick), across(thick * 1.3));
    let mut pixels = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let cover = |line: &[(i64, f32)]| line.iter().filter(|(dy, _)| (0..h as i64).contains(&(y as i64 + dy)))
                .map(|(dy, far)| far + 0.5 - near[(y as i64 + dy) as usize * w + x]).fold(0.0, f32::max).min(1.0);
            let free = (255 - alpha[y * w + x]) as f32 / 255.0;
            let (gold, all) = (cover(&gold) * free, cover(&all) * free);
            pixels.extend([0, 1, 2].map(|c| (GOLD[c] as f32 * gold + 20.0 * (all - gold)) as u8));
            pixels.push((all * 255.0) as u8);
        }
    }
    Sprite { size: (width, height), pixels }
}

fn asset(all: &'static [(&'static str, &'static [u8])], name: &str) -> Option<&'static [u8]> {
    all.iter().find(|a| a.0 == name).map(|a| a.1)
}

pub fn is_there(shape: &str) -> bool {
    asset(assets::MEDIA, shape).is_some()
}

struct Area {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

/// A cartridge, disc, folder or console, with a label made for this title
fn media(shape: &str, title: &str, side: u32) -> RgbaImage {
    let data = asset(assets::MEDIA, shape).or_else(|| asset(assets::MEDIA, "folder")).unwrap_or_default();
    let Ok(icon) = image::load_from_memory(data) else { return RgbaImage::new(1, 1) };
    let icon = icon.to_rgba8();
    // Without what is empty around it
    let seen: Vec<(u32, u32)> = icon.enumerate_pixels().filter(|p| p.2[3] > 40).map(|p| (p.0, p.1)).collect();
    let bounds = |f: fn(&(u32, u32)) -> u32| (seen.iter().map(f).min().unwrap_or(0), seen.iter().map(f).max().unwrap_or(0));
    let ((left, right), (top, bottom)) = (bounds(|p| p.0), bounds(|p| p.1));
    let icon = imageops::crop_imm(&icon, left, top, right - left + 1, bottom - top + 1).to_image();
    let mut icon = fit(&icon, side as f64, side as f64);
    if shape.starts_with("console-") {
        return icon;
    }

    // The label is what is bright blue, or of a folder everything yellow.
    let folder = shape == "folder";
    let bright = |p: &image::Rgba<u8>| p[0].max(p[1]).max(p[2]) as f64;
    let is_label = |p: &image::Rgba<u8>| {
        let (most, least) = (bright(p), p[0].min(p[1]).min(p[2]) as f64);
        p[3] > 0 && most > 140.0 && (most - least) / most > 0.6 && if folder { p[0] > p[2] } else { p[2] > p[0] }
    };
    let mut label: Vec<(u32, u32)> = icon.enumerate_pixels().filter(|p| is_label(p.2)).map(|p| (p.0, p.1)).collect();
    let (width, height) = (icon.width() as f64, icon.height() as f64);
    let printed = label.len() as f64 > width * height * 0.02;
    if !printed {
        // One that is stuck on, such as on an arcade board
        label = (0..icon.height()).flat_map(|y| (0..icon.width()).map(move |x| (x, y)))
            .filter(|p| (0.1..0.9).contains(&(p.0 as f64 / width)) && (0.32..0.68).contains(&(p.1 as f64 / height))).collect();
    }
    let seed = crc32fast::hash(title.as_bytes());
    let paint = Paint::new(seed, side);
    let mut lights: Vec<f64> = label.iter().map(|p| bright(icon.get_pixel(p.0, p.1))).collect();
    lights.sort_by(f64::total_cmp);
    let middle = lights.get(lights.len() / 2).copied().unwrap_or(1.0).max(1.0);
    let mut area = Area { left: width, top: height, right: 0.0, bottom: 0.0 };
    for &(x, y) in &label {
        let p = icon.get_pixel_mut(x, y);
        // The icon's own light and shade stay.
        let light = if printed { (bright(p) / middle).clamp(0.6, 1.2) } else { 1.0 };
        let colour = paint.at(x, y);
        for c in 0..3 {
            p[c] = (colour[c] * light * 255.0).min(255.0) as u8;
        }
        area = Area { left: area.left.min(x as f64), top: area.top.min(y as f64), right: area.right.max(x as f64 + 1.0), bottom: area.bottom.max(y as f64 + 1.0) };
    }
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    let has = |x: f64, y: f64| label.binary_search_by_key(&((area.top + h * y) as u32, (area.left + w * x) as u32), |p| (p.1, p.0)).is_ok();
    let words = if folder {
        // Its front is narrower at the bottom.
        Area { left: width * 0.13, right: width * 0.87, top: height * 0.42, bottom: height * 0.95 }
    } else if printed && !has(0.5, 0.5) && w > width * 0.7 {
        // A disc: above the hole, or below it if the top is something else
        let (from, to) = if shape == "xbox" { (0.70, 0.93) } else { (0.08, 0.32) };
        Area { left: area.left + w * 0.19, right: area.right - w * 0.19, top: area.top + h * from, bottom: area.top + h * to }
    } else {
        // More room than on a label that is only a strip
        let more = (height * 0.36 - h).max(0.0) / 2.0;
        let top = (area.top - more).max(0.0);
        let inset = w.min(h) * 0.05;
        Area { left: area.left + inset, right: area.right - inset, top: top + inset, bottom: (area.bottom + more + (more - (area.top - top))).min(height) - inset }
    };
    write(&mut icon, title, &words, &paint);
    icon
}

/// What a label is painted with
struct Paint {
    hue: f64,
    texture: image::GrayImage,
    start: (u32, u32),
}

impl Paint {
    fn new(seed: u32, side: u32) -> Paint {
        let texture = assets::TEXTURES[seed as usize / 7 % assets::TEXTURES.len()].1;
        let texture = image::load_from_memory(texture).map(|t| t.to_luma8()).unwrap_or_else(|_| image::GrayImage::new(1, 1));
        let texture = imageops::resize(&texture, side.max(1), side.max(1), imageops::FilterType::Triangle);
        Paint { hue: (seed % 360) as f64 / 360.0, texture, start: ((seed >> 8) % side.max(1), (seed >> 16) % side.max(1)) }
    }

    fn at(&self, x: u32, y: u32) -> [f64; 3] {
        let (w, h) = self.texture.dimensions();
        let light = self.texture.get_pixel((x + self.start.0) % w, (y + self.start.1) % h)[0] as f64 / 255.0;
        let (dark, bright) = (colour(self.hue, 0.85, 0.30), colour(self.hue + 0.12, 0.62, 0.95));
        [0, 1, 2].map(|c| dark[c] + (bright[c] - dark[c]) * light)
    }
}

/// From hue, saturation and value, all 0 to 1
fn colour(hue: f64, saturation: f64, value: f64) -> [f64; 3] {
    [5.0, 3.0, 1.0].map(|n: f64| {
        let k = (n + hue.rem_euclid(1.0) * 6.0) % 6.0;
        value - value * saturation * k.min(4.0 - k).clamp(0.0, 1.0)
    })
}

struct Pen(BezPath);

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x as f64, -y as f64));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x as f64, -y as f64));
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to((a as f64, -b as f64), (x as f64, -y as f64));
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.curve_to((a as f64, -b as f64), (c as f64, -d as f64), (x as f64, -y as f64));
    }
    fn close(&mut self) {
        self.0.close_path();
    }
}

/// Everything of a font at size 1
struct Letters<'a> {
    font: FontRef<'a>,
    high: f64,
}

impl Letters<'_> {
    fn new(data: &[u8]) -> Option<Letters<'_>> {
        let font = FontRef::new(data).ok()?;
        let high = font.metrics(Size::new(1.0), LocationRef::default()).cap_height.filter(|h| *h > 0.3).unwrap_or(0.7) as f64;
        Some(Letters { font, high })
    }

    fn has(&self, text: &str) -> bool {
        text.chars().all(|c| self.font.charmap().map(c).is_some())
    }

    fn width(&self, text: &str) -> f64 {
        let metrics = self.font.glyph_metrics(Size::new(1.0), LocationRef::default());
        text.chars().filter_map(|c| metrics.advance_width(self.font.charmap().map(c)?)).sum::<f32>() as f64
    }

    fn path(&self, text: &str) -> BezPath {
        const FINE: f64 = 1000.0;
        let metrics = self.font.glyph_metrics(Size::new(1.0), LocationRef::default());
        let (outlines, mut all, mut x) = (self.font.outline_glyphs(), BezPath::new(), 0.0);
        for glyph in text.chars().filter_map(|c| self.font.charmap().map(c)) {
            let mut pen = Pen(BezPath::new());
            if let Some(outline) = outlines.get(glyph) {
                let _ = outline.draw(DrawSettings::unhinted(Size::new(FINE as f32), LocationRef::default()), &mut pen);
            }
            all.extend((Affine::translate((x, 0.0)) * Affine::scale(1.0 / FINE) * pen.0).elements().iter().copied());
            x += metrics.advance_width(glyph).unwrap_or(0.0) as f64;
        }
        all
    }
}

/// From one line to the next, in font sizes
const LINE: f64 = 0.98;

/// The largest size at which the words fit, and their lines. One is only broken after a dash if that
/// makes the letters a good deal larger.
fn lines(letters: &Letters, text: &str, width: f64, height: f64) -> (f64, Vec<String>) {
    const WORTH: f64 = 1.25;
    let whole = fitted(letters, &text.split_whitespace().map(|w| (" ", w)).collect::<Vec<_>>(), width, height);
    let broken = fitted(letters, &text.split_whitespace().flat_map(at_dashes).collect::<Vec<_>>(), width, height);
    if broken.0 >= whole.0 * WORTH { broken } else { whole }
}

/// The parts of a word, each with what is between it and the one before. A single letter stays: "F-Zero"
fn at_dashes(word: &str) -> Vec<(&'static str, &str)> {
    let (mut parts, mut start) = (Vec::new(), 0);
    for (at, _) in word.match_indices('-') {
        let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).count();
        if letters(&word[start..at]) > 1 && letters(&word[at..]) > 1 {
            parts.push((if start == 0 { " " } else { "" }, &word[start..=at]));
            start = at + 1;
        }
    }
    parts.push((if start == 0 { " " } else { "" }, &word[start..]));
    parts
}

fn fitted(letters: &Letters, words: &[(&str, &str)], width: f64, height: f64) -> (f64, Vec<String>) {
    let mut size = height;
    loop {
        let mut lines: Vec<String> = Vec::new();
        for (between, word) in words {
            match lines.last_mut().filter(|l| letters.width(&format!("{l}{between}{word}")) * size <= width) {
                Some(line) => *line = format!("{line}{between}{word}"),
                None => lines.push(word.to_string()),
            }
        }
        let fits = lines.iter().all(|l| letters.width(l) * size <= width) && lines.len() as f64 * size * LINE <= height;
        if fits || size < 5.0 {
            return (size, lines);
        }
        size *= 0.96;
    }
}

/// A title as on a box: bright letters with a thick dark edge
fn write(image: &mut RgbaImage, title: &str, area: &Area, paint: &Paint) {
    let text = title.to_uppercase().replace(" - ", ": ");
    // Scripts that the font does not have are only written under the picture.
    let Some(letters) = assets::FONTS.iter().find_map(|f| Letters::new(f.1)).filter(|l| l.has(&text)) else { return };
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    // Room for the edge
    let (size, lines) = lines(&letters, &text, width * 0.92, height * 0.94);
    if lines.is_empty() || width < 8.0 {
        return;
    }
    let edge = size * 0.2;
    let to = |c: [f64; 3]| Color::from_rgb8((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8);
    let (dark, light) = (Color::from_rgb8(10, 10, 20), to(colour(paint.hue + 0.5, 0.75, 1.0)));
    let start = area.top + (height - lines.len() as f64 * size * LINE) / 2.0;
    let paths: Vec<(f64, BezPath)> = lines.iter().enumerate().map(|(i, line)| {
        let base = start + (i as f64 + 0.5) * size * LINE + letters.high * size / 2.0;
        let x = area.left + (width - letters.width(line) * size) / 2.0;
        (base, Affine::translate((x, base)) * Affine::scale(size) * letters.path(line))
    }).collect();
    let (w, h) = image.dimensions();
    let mut pixels = Vec::new();
    VelloCpuImageRenderer::new(w, h).render_to_vec(|scene| {
        for (_, path) in &paths {
            let stroke = Stroke::new(edge).with_join(Join::Round);
            for shift in [size * 0.06, 0.0] {
                scene.stroke(&stroke, Affine::translate((shift * 0.8, shift)), dark, None, path, AntiAliasing::Enabled);
            }
        }
        for (base, path) in &paths {
            let gradient = Gradient::new_linear((0.0, base - letters.high * size), (0.0, *base)).with_stops([Color::WHITE, light]);
            scene.fill(Fill::NonZero, Affine::IDENTITY, &gradient, None, path, AntiAliasing::Enabled);
        }
    }, &mut pixels);
    for (p, over) in image.pixels_mut().zip(pixels.chunks_exact(4)) {
        let rest = 255 - over[3] as u32;
        for c in 0..3 {
            p[c] = (over[c] as u32 + p[c] as u32 * rest / 255).min(255) as u8;
        }
        // It may stand out a little.
        p[3] = p[3].max(over[3]);
    }
}

/// The cartridge with a slot for another one: only what is behind a cartridge in there, or only the `front` with this
/// written on it
pub fn lock_on(label: &str, front: bool, size: (u32, u32)) -> Sprite {
    let drawing = roxmltree::Document::parse(include_str!("../assets/lockon-genesis.svg")).expect("a part of rfe");
    let number = |node: roxmltree::Node, name: &str| node.attribute(name).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    let scale = size.0 as f64 / LOCK_ON.0;
    let mut pixels = Vec::new();
    VelloCpuImageRenderer::new(size.0, size.1).render_to_vec(|scene| {
        let mut shapes = Vec::new();
        for node in drawing.root_element().children().filter(|n| !n.has_tag_name("defs")) {
            if (node.attribute("id") == Some("front")) == front {
                shapes.extend(node.descendants().filter(|n| n.has_tag_name("path") || n.has_tag_name("rect")));
            }
        }
        for node in shapes {
            // What a group says is for all in it.
            let of = |name: &str| node.ancestors().find_map(|n| n.attribute(name)).filter(|v| *v != "none");
            let path = match node.attribute("d") {
                Some(d) => BezPath::from_svg(d).unwrap_or_default(),
                None => {
                    let (x, y) = (number(node, "x"), number(node, "y"));
                    RoundedRect::new(x, y, x + number(node, "width"), y + number(node, "height"), number(node, "rx")).to_path(0.05)
                }
            };
            let fill = of("fill");
            if let Some(name) = fill.and_then(|f| f.strip_prefix("url(#")).and_then(|f| f.strip_suffix(')')) {
                let Some(gradient) = drawing.descendants().find(|n| n.attribute("id") == Some(name)) else { continue };
                let area = path.bounding_box();
                let at = |x, y| (area.x0 + area.width() * number(gradient, x), area.y0 + area.height() * number(gradient, y));
                let stops: Vec<(f32, Color)> = gradient.children().filter(|n| n.has_tag_name("stop")).map(|n| {
                    let opacity = n.attribute("stop-opacity").and_then(|o| o.parse().ok()).unwrap_or(1.0);
                    (number(n, "offset") as f32, colour_of(n.attribute("stop-color").unwrap_or_default()).with_alpha(opacity))
                }).collect();
                let gradient = Gradient::new_linear(at("x1", "y1"), at("x2", "y2")).with_stops(stops.as_slice());
                scene.fill(Fill::NonZero, Affine::scale(scale), &gradient, None, &path, AntiAliasing::Enabled);
            } else if let Some(fill) = fill {
                scene.fill(Fill::NonZero, Affine::scale(scale), colour_of(fill), None, &path, AntiAliasing::Enabled);
            }
            if let Some(stroke) = of("stroke") {
                let round = |name: &str| of(name) == Some("round");
                let width = of("stroke-width").and_then(|w| w.parse().ok()).unwrap_or(1.0);
                let style = Stroke::new(width).with_caps(if round("stroke-linecap") { Cap::Round } else { Cap::Butt }).with_join(if round("stroke-linejoin") { Join::Round } else { Join::Miter });
                scene.stroke(&style, Affine::scale(scale), colour_of(stroke), None, &path, AntiAliasing::Enabled);
            }
        }
        let room = drawing.descendants().find(|n| n.attribute("data-role") == Some("title")).filter(|_| front);
        if let Some((room, letters)) = room.zip(assets::FONTS.iter().find_map(|f| Letters::new(f.1)).filter(|l| l.has(label))) {
            let (width, height) = (number(room, "width"), number(room, "height"));
            let (size, lines) = lines(&letters, label, width * 0.94, height * 1.2);
            let start = number(room, "y") + (height - lines.len() as f64 * size * LINE) / 2.0;
            let (red, yellow) = (Color::from_rgb8(226, 24, 24), Color::from_rgb8(255, 221, 38));
            let paths: Vec<Affine> = lines.iter().enumerate().map(|(i, line)| {
                let x = number(room, "x") + (width - letters.width(line) * size) / 2.0;
                Affine::scale(scale) * Affine::translate((x, start + (i as f64 + 0.5) * size * LINE + letters.high * size / 2.0)) * Affine::scale(size)
            }).collect();
            for (place, line) in paths.iter().zip(&lines) {
                scene.stroke(&Stroke::new(0.17).with_join(Join::Round), *place, yellow, None, &letters.path(line), AntiAliasing::Enabled);
            }
            for (place, line) in paths.iter().zip(&lines) {
                scene.fill(Fill::NonZero, *place, red, None, &letters.path(line), AntiAliasing::Enabled);
            }
        }
    }, &mut pixels);
    Sprite { size, pixels }
}

/// That drawing's width and height, and how far down a cartridge's lower end goes, which is hidden there
pub const LOCK_ON: (f64, f64) = (600.0, 440.0);
pub const LOCK_ON_DEPTH: f64 = 196.0;

/// "#fff" or "#1e1f22"
fn colour_of(text: &str) -> Color {
    let hex = text.trim_start_matches('#');
    let long: String = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect() } else { hex.into() };
    let [_, r, g, b] = u32::from_str_radix(&long, 16).unwrap_or(0).to_be_bytes();
    Color::from_rgb8(r, g, b)
}

/// Draws the icon for where a game is in white into the middle of this.
pub fn cloud(on: &mut Sprite, place: Whereabouts) {
    stamp(on, icon(place, on.size, 0.66));
}

/// The same for something that is nowhere
pub fn cross(on: &mut Sprite) {
    stamp(on, shape(include_str!("../assets/home/icons/close.svg"), on.size, 0.66));
}

/// For an encrypted game: a key if it `opens`, else a padlock
pub fn lock(on: &mut Sprite, opens: bool) {
    let icon = if opens { include_str!("../assets/home/icons/vpn_key.svg") } else { include_str!("../assets/home/icons/lock.svg") };
    stamp(on, shape(icon, on.size, 0.7));
}

fn stamp(on: &mut Sprite, mask: Vec<u8>) {
    for (to, from) in on.pixels.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
        for i in 0..4 {
            to[i] = (from[i] as u32 + to[i] as u32 * (255 - from[3] as u32) / 255).min(255) as u8;
        }
    }
}

/// That icon alone, as RGBA. `part`: how much of the height it takes
pub fn icon(place: Whereabouts, (width, height): (u32, u32), part: f64) -> Vec<u8> {
    let icon = match place {
        Whereabouts::Own => return vec![0; (width * height * 4) as usize],
        Whereabouts::Cached => include_str!("../assets/home/icons/cloud_done.svg"),
        Whereabouts::Server => include_str!("../assets/home/icons/cloud_download.svg"),
        Whereabouts::Kept => include_str!("../assets/home/icons/push_pin.svg"),
    };
    shape(icon, (width, height), part)
}

fn shape(icon: &str, (width, height): (u32, u32), part: f64) -> Vec<u8> {
    let mut path = BezPath::new();
    // Some have a path that is only the area's size.
    for d in icon.split(" d=\"").skip(1).filter_map(|p| p.split('"').next()).filter(|d| !d.eq_ignore_ascii_case("M0 0h24v24H0z")) {
        path.extend(BezPath::from_svg(d).unwrap_or_default());
    }
    // It is 24 wide and high.
    let scale = height as f64 * part / 24.0;
    let place = Affine::translate((width as f64 / 2.0 - 12.0 * scale, height as f64 / 2.0 - 12.0 * scale)) * Affine::scale(scale);
    let mut mask = Vec::new();
    VelloCpuImageRenderer::new(width, height).render_to_vec(|scene| scene.fill(Fill::NonZero, place, Color::WHITE, None, &path, AntiAliasing::Enabled), &mut mask);
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_on_cartridge() {
        let at = |s: &Sprite, x: u32, y: u32| <[u8; 4]>::try_from(&s.pixels[((y * s.size.0 + x) * 4) as usize..][..4]).unwrap();
        let (back, front, other) = (lock_on("& Knuckles", false, (600, 440)), lock_on("& Knuckles", true, (600, 440)), lock_on("", true, (600, 440)));
        // Around it nothing is drawn. The slot is behind, the label before what is in it.
        assert!([(2, 2), (2, 400), (597, 437)].iter().all(|p| at(&back, p.0, p.1)[3] == 0 && at(&front, p.0, p.1)[3] == 0));
        assert!(at(&back, 300, 120)[3] == 255 && at(&front, 300, 120)[3] == 0);
        assert!(at(&front, 300, 380)[3] == 255 && at(&back, 300, 380)[3] == 0);
        let count = |s: &Sprite, f: fn(&[u8]) -> bool| s.pixels.chunks_exact(4).filter(|p| f(p)).count();
        let (red, yellow): (fn(&[u8]) -> bool, fn(&[u8]) -> bool) = (|p| p[0] > 200 && p[1] < 60, |p| p[0] > 200 && p[1] > 180 && p[2] < 90);
        assert!(count(&front, red) > 800 && count(&front, yellow) > 800, "{} {}", count(&front, red), count(&front, yellow));
        assert_eq!((count(&other, red), count(&other, yellow)), (0, 0));
    }

    #[test]
    fn one_fades_into_another() {
        let plain = |w, h, c: [u8; 4]| RgbaImage::from_pixel(w, h, image::Rgba(c));
        let both = faded(&plain(20, 30, [200, 0, 0, 255]), &plain(50, 60, [0, 100, 0, 255]));
        assert_eq!(both.dimensions(), (20, 30));
        assert_eq!([0, 9, 20, 29].map(|y| both.get_pixel(3, y).0), [[200, 0, 0, 255], [200, 0, 0, 255], [0, 100, 0, 255], [0, 100, 0, 255]]);
        let middle = both.get_pixel(3, 15).0;
        assert!((80..110).contains(&middle[0]) && (45..65).contains(&middle[1]), "{middle:?}");
    }

    #[test]
    fn every_system_has_a_shape() {
        for system in ["nes", "fds", "gb", "gba", "nds", "snes", "n64", "vb", "pokemini", "gc", "wii", "3ds", "xbox", "32x", "megadrive", "sms", "gg", "sg1000", "segacd", "a2600", "a7800", "lynx", "jaguar", "ws", "ngp", "pce", "psx", "ps2", "psp", "saturn", "dreamcast", "3do", "arcade"] {
            assert!(!crate::cores::for_system(system).is_empty());
            for shape in [system.to_string(), format!("console-{system}")] {
                assert!(is_there(&shape), "{shape}");
            }
        }
        assert!(is_there("folder") && !is_there("other"));
    }

    #[test]
    fn icons() {
        let drawn = |place| icon(place, (48, 48), 1.0).chunks_exact(4).filter(|p| p[3] > 128).count();
        let [own, cached, server, kept] = [Whereabouts::Own, Whereabouts::Cached, Whereabouts::Server, Whereabouts::Kept].map(drawn);
        assert!(own == 0 && cached > 500 && server > 500 && cached != server && kept > 300);
    }

    #[test]
    fn breaks_at_dashes() {
        let letters = assets::FONTS.iter().find_map(|f| Letters::new(f.1)).unwrap();
        let of = |text: &str, width: f64, height: f64| lines(&letters, text, width, height).1;
        assert_eq!(of("CV1-CONTROLS-CATCH-VCANCEL", 100.0, 100.0), ["CV1-", "CONTROLS-", "CATCH-", "VCANCEL"]);
        assert_eq!(of("F-ZERO", 100.0, 100.0), ["F-ZERO"]);
        // It has the room.
        assert_eq!(of("PUNCH-OUT!!", 400.0, 40.0), ["PUNCH-OUT!!"]);
        assert_eq!(of("ALL-STARS BASEBALL", 100.0, 40.0), ["ALL-STARS", "BASEBALL"]);
    }

    #[test]
    fn labels() {
        let picture = |shape: &str, title: &str| draw(&Picture { boxes: Vec::new(), shape: shape.into(), title: title.into(), below: None }, None, 200);
        let (one, glow) = picture("nes", "Clu Clu Land");
        assert_eq!((one.size, glow.size, one.pixels.len()), ((228, 228), (228, 228), 228 * 228 * 4));
        assert!(one.pixels == picture("nes", "Clu Clu Land").0.pixels && one.pixels != picture("nes", "Wrecking Crew").0.pixels);
        // At the bottom right corner there is only shadow, and at the top left nothing.
        let at = |s: &Sprite, x: usize, y: usize| s.pixels[(y * 228 + x) * 4..][..4].to_vec();
        assert_eq!((at(&one, 1, 1), at(&one, 227, 227)), (vec![0; 4], vec![0; 4]));
        assert!((0..228).any(|x| at(&one, x, 225) == [38, 40, 46, 255]));
        // In a window, whose corner is seen, and which has its own highlight
        let window = Sprite { size: (200, 200), pixels: [0, 0, 160, 255].repeat(200 * 200) };
        let (folder, _) = draw(&Picture { boxes: Vec::new(), shape: "folder".into(), title: "Mario".into(), below: None }, Some(window), 200);
        assert_eq!((at(&folder, 16, 16), at(&folder, 13, 13)), (vec![0, 0, 160, 255], vec![0; 4]));
        // Not in this font
        picture("psx", "ドラゴンクエスト");
        picture("folder", "");
        for (shape, ..) in assets::MEDIA {
            picture(shape, "The Legend of Zelda - A Link to the Past");
        }
    }

    #[test]
    fn out_of_focus() {
        // White at the left, wider than high
        let sprite = Sprite { size: (60, 40), pixels: (0..60 * 40).flat_map(|i| [if i % 60 < 30 { 255 } else { 0 }; 4]).collect() };
        let blurred = blur(&sprite, 9);
        assert_eq!(blurred.size, (78, 58));
        let at = |x: usize, y: usize| blurred.pixels[(y * 78 + x) * 4];
        assert!(at(9 + 15, 29) > 245 && at(9 + 50, 29) == 0 && (100..160).contains(&at(9 + 30, 29)), "{} {}", at(24, 29), at(39, 29));
        assert!((1..100).contains(&at(24, 6)) && (1..100).contains(&at(24, 51)), "beyond the edge");
    }

    #[test]
    fn colours() {
        assert_eq!((colour(0.0, 1.0, 1.0), colour(1.0 / 3.0, 1.0, 1.0), colour(0.5, 0.0, 0.5)), ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.5; 3]));
    }
}
