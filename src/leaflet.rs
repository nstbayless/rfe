//! The manual that is in a 3DS game itself, as a PDF file. On the console it is a set of layouts, as its menus have: lines of text
//! and pictures, each with its place. Here they are put on pages in the same way, with fonts that every viewer has, and a long
//! chapter is cut into several pages.
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

type Files = BTreeMap<String, Vec<u8>>;

/// As wide as the lower screen
const WIDE: f32 = 320.0;
const HIGH: f32 = 440.0;
const MARGIN: f32 = 14.0;
/// Nothing in a manual unpacks to more.
const MOST: usize = 64 << 20;

fn u16_at(d: &[u8], at: usize) -> usize {
    u16::from_le_bytes([d[at], d[at + 1]]) as usize
}

fn u32_at(d: &[u8], at: usize) -> usize {
    u32::from_le_bytes(d[at..at + 4].try_into().unwrap()) as usize
}

fn f32_at(d: &[u8], at: usize) -> f32 {
    f32::from_bits(u32_at(d, at) as u32)
}

fn utf16(d: &[u8]) -> String {
    let all: Vec<u16> = d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&all)
}

fn ascii(d: &[u8]) -> String {
    d.iter().take_while(|b| **b != 0).map(|b| *b as char).collect()
}

/// Nintendo's LZ77, in both of its kinds
fn unpack(d: &[u8]) -> Vec<u8> {
    if !matches!(d.first(), Some(0x10 | 0x11)) {
        return d.to_vec();
    }
    let size = (u32_at(d, 0) >> 8).min(MOST);
    let (mut out, mut i) = (Vec::with_capacity(size), 4);
    while out.len() < size {
        let flags = d[i];
        i += 1;
        for bit in (0..8).rev() {
            if out.len() >= size {
                break;
            }
            if flags >> bit & 1 == 0 {
                out.push(d[i]);
                i += 1;
                continue;
            }
            let high = d[i] as usize >> 4;
            let (long, skip) = match (d[0], high) {
                (0x10, _) => (high + 3, 0),
                (_, 0) => (((d[i] as usize & 15) << 4 | d[i + 1] as usize >> 4) + 0x11, 1),
                (_, 1) => (((d[i] as usize & 15) << 12 | (d[i + 1] as usize) << 4 | d[i + 2] as usize >> 4) + 0x111, 2),
                _ => (high + 1, 0),
            };
            i += skip;
            let back = ((d[i] as usize & 15) << 8 | d[i + 1] as usize) + 1;
            i += 2;
            for _ in 0..long {
                out.push(out[out.len() - back]);
            }
        }
    }
    out
}

/// The files of an archive (darc), by their names without the folders
fn files(d: &[u8]) -> Files {
    let mut all = Files::new();
    if d.get(..4) != Some(b"darc") {
        return all;
    }
    let table = u32_at(d, 16);
    let count = u32_at(d, table + 8);
    for i in 1..count {
        let e = table + i * 12;
        let (name, at, long) = (u32_at(d, e), u32_at(d, e + 4), u32_at(d, e + 8));
        if name >> 24 == 0 {
            all.insert(utf16(&d[table + count * 12 + (name & 0xff_ffff)..]), d[at..at + long].to_vec());
        }
    }
    all
}

/// `f`, if nothing is wrong with the file. What is read has checks of its own only where they matter.
fn safely<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok().flatten()
}

/// The languages that a manual is there in: what its files begin with, and what each is called
pub fn languages(manual: &[u8]) -> Vec<(String, String)> {
    safely(|| {
        let all = files(manual);
        let mut names = HashMap::new();
        for layout in all.get("BcmaInfo.arc").map(|a| files(&unpack(a))).unwrap_or_default().values() {
            sections(layout, &mut |kind, s| if kind == b"txt1" { names.insert(ascii(&s[0xC..0x1C]), text_of(s)); });
        }
        Some(all.keys().filter_map(|k| k.strip_suffix("_index.arc")).map(|id| (id.to_string(), names.get(id).cloned().unwrap_or(id.into()))).collect())
    }).unwrap_or_default()
}

/// Gives every part of a layout.
fn sections(d: &[u8], each: &mut dyn FnMut(&[u8], &[u8])) {
    let mut at = u16_at(d, 6);
    while at + 8 <= d.len() {
        let long = u32_at(d, at + 4).max(8);
        each(&d[at..at + 4], &d[at..(at + long).min(d.len())]);
        at += long;
    }
}

fn text_of(s: &[u8]) -> String {
    utf16(&s[u32_at(s, 0x58)..])
}

#[derive(Clone, Debug)]
enum What {
    /// With how wide and high a letter is, and the colour
    Text(String, (f32, f32), [u8; 3]),
    /// By its name, and the colour that it is multiplied by
    Picture(String, Colour),
    /// With a picture for its corners, if it has any: one for all, which is mirrored, or one for each
    Box(Colour, Vec<Corner>),
}

/// Red, green, blue and alpha
type Colour = [u8; 4];

/// The corner of a box. Its edge is what is at the picture's end, as often as it takes.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Corner {
    picture: String,
    /// The whole picture is repeated, across and down.
    repeats: (bool, bool),
    /// Mirrored, likewise
    flips: (bool, bool),
}

/// From the left and the top of its chapter
#[derive(Clone, Debug)]
struct Item {
    x: f32,
    y: f32,
    wide: f32,
    high: f32,
    what: What,
}

/// What there is to be seen of a layout
fn items(layout: &[u8], all: &mut Vec<Item>) {
    let (mut pictures, mut uses): (Vec<String>, Vec<Option<(usize, bool, bool)>>) = Default::default();
    // Where what is within begins, and where the last one was
    let (mut within, mut last) = (vec![(0.0f32, 0.0f32)], (0.0, 0.0));
    sections(layout, &mut |kind, s| match kind {
        b"txl1" => pictures = (0..u32_at(s, 8)).map(|i| ascii(&s[12 + u32_at(s, 12 + i * 4)..])).collect(),
        b"mat1" => uses = (0..u32_at(s, 8)).map(|i| {
            let m = &s[u32_at(s, 12 + i * 4)..];
            (u32_at(m, 0x30) & 3 > 0).then(|| (u16_at(m, 0x34), m[0x36] & 3 == 1, m[0x37] & 3 == 1))
        }).collect(),
        b"pas1" => within.push(last),
        b"pae1" if within.len() > 1 => last = within.pop().unwrap(),
        b"pan1" | b"txt1" | b"pic1" | b"wnd1" | b"bnd1" => {
            let base = *within.last().unwrap();
            last = (base.0 + f32_at(s, 0x24), base.1 - f32_at(s, 0x28));
            let (wide, high, origin) = (f32_at(s, 0x44), f32_at(s, 0x48), s[9] as usize);
            let (x, y) = (last.0 - wide * (origin % 3) as f32 / 2.0, last.1 - high * (origin / 3) as f32 / 2.0);
            if s[8] & 1 == 0 {
                return;
            }
            let what = match kind {
                b"txt1" => What::Text(text_of(s), (f32_at(s, 0x64), f32_at(s, 0x68)), [s[0x5C], s[0x5D], s[0x5E]]),
                b"pic1" => {
                    let colour = s[0x4C..0x50].try_into().unwrap();
                    match uses.get(u16_at(s, 0x5C)).copied().flatten().and_then(|t| pictures.get(t.0)) {
                        Some(name) => What::Picture(name.clone(), colour),
                        None => What::Box(colour, Vec::new()),
                    }
                }
                b"wnd1" => {
                    let (fill, corners) = (u32_at(s, 0x60), u32_at(s, 0x64));
                    What::Box(s[fill..fill + 4].try_into().unwrap(), (0..s[0x5C] as usize).filter_map(|i| {
                        let c = u32_at(s, corners + i * 4);
                        let (picture, across, down) = (*uses.get(u16_at(s, c))?)?;
                        Some(Corner { picture: pictures.get(picture)?.clone(), repeats: (across, down), flips: (matches!(s[c + 2], 1 | 4), matches!(s[c + 2], 2 | 4)) })
                    }).collect())
                }
                _ => return,
            };
            if [x, y, wide, high].iter().all(|v| v.is_finite()) && !matches!(&what, What::Text(t, ..) if t.trim().is_empty()) {
                all.push(Item { x, y, wide, high, what });
            }
        }
        _ => {}
    });
}

#[derive(Clone)]
struct Image {
    wide: usize,
    high: usize,
    pixels: Vec<Colour>,
}

impl Image {
    fn tinted(mut self, by: Colour) -> Image {
        self.pixels.iter_mut().flatten().zip(by.iter().cycle()).for_each(|(p, b)| *p = (*p as u32 * *b as u32 / 255) as u8);
        self
    }
}

/// A box of so many pixels, from the pictures of its corners
fn framed(wide: usize, high: usize, fill: Colour, corners: &[(Image, Corner)]) -> Option<Image> {
    let one = corners.len() < 4;
    let of = |n: usize| &corners[if one { 0 } else { n }];
    // The pixel of corner `n` that is so far from it, towards the middle
    let at = |n: usize, x: usize, y: usize| {
        let (image, c) = of(n);
        let (right, low) = (n & 1 == 1, n & 2 == 2);
        let end = |v: usize, size: usize, repeats: bool| if repeats { v % size } else { v.min(size - 1) };
        let (x, y) = (end(x, image.wide, c.repeats.0), end(y, image.high, c.repeats.1));
        // One for all is that of the upper left.
        let (mirror_x, mirror_y) = if one { (false, false) } else { (right != c.flips.0, low != c.flips.1) };
        image.pixels[if mirror_y { image.high - 1 - y } else { y } * image.wide + if mirror_x { image.wide - 1 - x } else { x }]
    };
    let size = |n: usize| (of(n).0.wide, of(n).0.high);
    let pixels = (0..high).flat_map(|y| (0..wide).map(move |x| (x, y))).map(|(x, y)| {
        let (right, low) = (wide - 1 - x, high - 1 - y);
        if y < size(0).1 && right >= size(1).0 {
            at(0, x, y)
        } else if right < size(1).0 && low >= size(3).1 {
            at(1, right, y)
        } else if low < size(3).1 && x >= size(2).0 {
            at(3, right, low)
        } else if x < size(2).0 && y >= size(0).1 {
            at(2, x, low)
        } else {
            fill
        }
    }).collect();
    (1..=2048).contains(&wide).then_some(Image { wide, high, pixels }).filter(|i| (1..=4096).contains(&i.high))
}

fn etc1(block: u64, x: usize, y: usize) -> [u8; 4] {
    const SHADES: [[i32; 2]; 8] = [[2, 8], [5, 17], [9, 29], [13, 42], [18, 60], [24, 80], [33, 106], [47, 183]];
    let bits = |at: u32, n: u32| (block >> at & ((1 << n) - 1)) as i32;
    let (flip, diff) = (bits(32, 1) == 1, bits(33, 1) == 1);
    let second = if flip { y > 1 } else { x > 1 };
    let base = [56, 48, 40].map(|at| if diff {
        let (one, by) = (bits(at + 3, 5), bits(at, 3));
        let c = if second { one + if by > 3 { by - 8 } else { by } } else { one } & 31;
        c << 3 | c >> 2
    } else {
        bits(if second { at } else { at + 4 }, 4) * 17
    });
    let shade = SHADES[bits(if second { 34 } else { 37 }, 3) as usize];
    let n = (x * 4 + y) as u32;
    let by = shade[bits(n, 1) as usize] * if bits(n + 16, 1) == 1 { -1 } else { 1 };
    let [r, g, b] = base.map(|c| (c + by).clamp(0, 255) as u8);
    [r, g, b, 255]
}

/// A picture (bclim). It is stored in squares of 8 x 8, in which those of 4 and of 2 follow each other likewise.
fn image(d: &[u8]) -> Option<Image> {
    let foot = d.len().checked_sub(0x28)?;
    let (wide, high, format) = (u16_at(d, foot + 0x1C), u16_at(d, foot + 0x1E), u32_at(d, foot + 0x20));
    if &d[foot..foot + 4] != b"CLIM" || wide == 0 || high == 0 || wide > 2048 || high > 2048 {
        return None;
    }
    let row = wide.next_power_of_two().max(8);
    let nibble = |n: u8| n * 17;
    let five = |n: usize| ((n & 31) << 3 | (n & 31) >> 2) as u8;
    let half = |i: usize| nibble(d[i / 2] >> (i % 2 * 4) & 15);
    let mut pixels = Vec::with_capacity(wide * high);
    for (y, x) in (0..high).flat_map(|y| (0..wide).map(move |x| (y, x))) {
        let square = (y / 8 * (row / 8) + x / 8) * 64;
        let i = square + (0..3).map(|b| (x >> b & 1) << (2 * b) | (y >> b & 1) << (2 * b + 1)).sum::<usize>();
        let part = (x / 4 % 2) + (y / 4 % 2) * 2;
        let block = |at: usize| u64::from_le_bytes(d[at..at + 8].try_into().unwrap());
        pixels.push(match format {
            0 => [d[i], d[i], d[i], 255],
            1 => [0, 0, 0, d[i]],
            2 => { let l = nibble(d[i] >> 4); [l, l, l, nibble(d[i] & 15)] }
            3 => { let l = d[i * 2 + 1]; [l, l, l, d[i * 2]] }
            5 => { let c = u16_at(d, i * 2); let g = c >> 5 & 63; [five(c >> 11), (g << 2 | g >> 4) as u8, five(c), 255] }
            6 => [d[i * 3 + 2], d[i * 3 + 1], d[i * 3], 255],
            7 => { let c = u16_at(d, i * 2); [five(c >> 11), five(c >> 6), five(c >> 1), (c & 1) as u8 * 255] }
            8 => { let c = u16_at(d, i * 2); [12, 8, 4, 0].map(|s| nibble((c >> s & 15) as u8)) }
            9 => [d[i * 4 + 3], d[i * 4 + 2], d[i * 4 + 1], d[i * 4]],
            10 => etc1(block(square / 2 + part * 8), x % 4, y % 4),
            11 => {
                let at = square + part * 16;
                let [r, g, b, _] = etc1(block(at + 8), x % 4, y % 4);
                [r, g, b, nibble((block(at) >> ((x % 4 * 4 + y % 4) * 4) & 15) as u8)]
            }
            12 => [half(i), half(i), half(i), 255],
            13 => [0, 0, 0, half(i)],
            _ => return None,
        });
    }
    Some(Image { wide, high, pixels })
}

/// How wide Helvetica's letters are, from the space on, in thousandths
const WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// Of the fonts that a viewer has to have: Helvetica, the same in bold, Symbol and ZapfDingbats
type Glyph = (u8, u8);

/// How a letter is written, and how wide that is. The console's own signs are its buttons. None: these fonts do not have it.
fn glyphs(c: char) -> Option<Vec<(Glyph, f32)>> {
    let plain = |b: u8| ((1, b), WIDTHS.get((b as usize).wrapping_sub(32)).map_or(0.556, |w| *w as f32 / 1000.0));
    let bold = |b: u8| ((2, b), 0.7);
    // Arrows of Symbol: left, up, right, down
    let arrow = |n: u8| ((3, 172 + n), if n % 2 == 0 { 0.987 } else { 0.603 });
    let cross = ((4, 58), 0.76);
    Some(match c {
        ' '..='~' => vec![plain(c as u8)],
        '\u{a0}'..='\u{ff}' => vec![(((1, c as u32 as u8)), if c.is_uppercase() { 0.7 } else if "ìíîï¡·\u{a0}".contains(c) { 0.278 } else { 0.556 })],
        '€' => vec![plain(0x80)],
        '…' => vec![((1, 0x85), 1.0)],
        'Œ' => vec![((1, 0x8C), 1.0)],
        '‘' => vec![((1, 0x91), 0.222)],
        '’' => vec![((1, 0x92), 0.222)],
        '“' => vec![((1, 0x93), 0.333)],
        '”' => vec![((1, 0x94), 0.333)],
        '•' | '・' => vec![((1, 0x95), 0.35)],
        '–' | '‐' | '−' => vec![plain(0x96)],
        '—' | '―' => vec![((1, 0x97), 1.0)],
        '™' => vec![((1, 0x99), 1.0)],
        'œ' => vec![((1, 0x9C), 0.944)],
        '←' => vec![arrow(0)],
        '↑' => vec![arrow(1)],
        '→' => vec![arrow(2)],
        '↓' => vec![arrow(3)],
        '♣' | '♦' | '♥' | '♠' => vec![((3, [167, 168, 169, 170]["♣♦♥♠".chars().position(|s| s == c)?]), 0.753)],
        '●' => vec![((4, 108), 0.791)],
        '■' => vec![((4, 110), 0.761)],
        '▲' => vec![((4, 115), 0.892)],
        '▼' => vec![((4, 116), 0.892)],
        '◆' => vec![((4, 117), 0.788)],
        '★' => vec![((4, 72), 0.816)],
        '①'..='⑩' => vec![((4, 172 + (c as u32 - '①' as u32) as u8), 0.788)],
        '❶'..='❿' => vec![((4, 182 + (c as u32 - '❶' as u32) as u8), 0.788)],
        '\u{e000}'..='\u{e005}' => vec![bold(b"ABXYLR"[c as usize - 0xE000])],
        '\u{e006}' => vec![cross],
        '\u{e073}' => b"HOME".map(bold).to_vec(),
        // The Circle Pad
        '\u{e077}' => vec![((4, 109), 0.873)],
        '\u{e079}' => vec![cross, arrow(1)],
        '\u{e07a}' => vec![cross, arrow(3)],
        '\u{e07b}' => vec![cross, arrow(0)],
        '\u{e07c}' => vec![cross, arrow(2)],
        '\u{e07d}' => vec![cross, arrow(1), arrow(3)],
        '\u{e07e}' => vec![cross, arrow(0), arrow(2)],
        _ => return None,
    })
}

/// A line of text for a page. It gets no wider than `most`.
fn write_text(page: &mut String, text: &str, (x, y): (f32, f32), (wide, high): (f32, f32), most: f32, colour: [u8; 3], bold: bool) {
    let all: Vec<(Glyph, f32)> = text.chars().filter_map(glyphs).flatten().map(|((font, b), w)| ((if bold && font == 1 { 2 } else { font }, b), w * if bold { 1.07 } else { 1.0 })).collect();
    let whole: f32 = all.iter().map(|g| g.1).sum::<f32>() * wide;
    let squeeze = if whole > most && whole > 0.0 { most / whole } else { 1.0 } * wide / high;
    let [r, g, b] = colour.map(|c| c as f32 / 255.0);
    let _ = write!(page, "BT {r:.3} {g:.3} {b:.3} rg {:.2} Tz 1 0 0 1 {x:.2} {y:.2} Tm", squeeze * 100.0);
    for run in all.chunk_by(|a, b| a.0.0 == b.0.0) {
        let _ = write!(page, " /F{} {high:.2} Tf <", run[0].0.0);
        run.iter().for_each(|g| { let _ = write!(page, "{:02x}", g.0.1); });
        page.push_str("> Tj");
    }
    page.push_str(" ET\n");
}

/// A PDF file's objects, which count from 1
#[derive(Default)]
struct Pdf(Vec<Vec<u8>>);

impl Pdf {
    fn add(&mut self, object: impl Into<Vec<u8>>) -> usize {
        self.0.push(object.into());
        self.0.len()
    }

    fn stream(&mut self, facts: &str, data: &[u8]) -> usize {
        let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        let _ = std::io::Write::write_all(&mut packed, data);
        let data = packed.finish().unwrap_or_default();
        let mut all = format!("<< {facts} /Filter /FlateDecode /Length {} >>\nstream\n", data.len()).into_bytes();
        all.extend(data);
        all.extend(b"\nendstream");
        self.add(all)
    }

    fn picture(&mut self, image: &Image) -> usize {
        let facts = format!("/Type /XObject /Subtype /Image /Width {} /Height {} /BitsPerComponent 8", image.wide, image.high);
        let mask = image.pixels.iter().any(|p| p[3] < 255).then(|| self.stream(&format!("{facts} /ColorSpace /DeviceGray"), &image.pixels.iter().map(|p| p[3]).collect::<Vec<u8>>()));
        let mask = mask.map_or(String::new(), |m| format!("/SMask {m} 0 R"));
        self.stream(&format!("{facts} /ColorSpace /DeviceRGB {mask}"), &image.pixels.iter().flat_map(|p| [p[0], p[1], p[2]]).collect::<Vec<u8>>())
    }

    fn finish(self, root: usize) -> Vec<u8> {
        let mut out = b"%PDF-1.5\n%\xe2\xe3\xcf\xd3\n".to_vec();
        let mut places = Vec::new();
        for (i, object) in self.0.iter().enumerate() {
            places.push(out.len());
            out.extend(format!("{} 0 obj\n", i + 1).bytes());
            out.extend(object);
            out.extend(b"\nendobj\n");
        }
        let start = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", places.len() + 1).bytes());
        places.iter().for_each(|p| out.extend(format!("{p:010} 00000 n \n").bytes()));
        out.extend(format!("trailer\n<< /Size {} /Root {root} 0 R >>\nstartxref\n{start}\n%%EOF\n", places.len() + 1).bytes());
        out
    }
}

/// Where a chapter's pages begin and end: between its lines, and with as much on each as fits
fn cut(items: &[Item], room: f32) -> Vec<(f32, f32)> {
    // What is behind text is cut with it.
    let is_behind = |i: &Item| i.high > 40.0 && items.iter().any(|t| matches!(t.what, What::Text(..)) && t.y > i.y - 4.0 && t.y < i.y + i.high - 8.0 && t.x >= i.x - 4.0 && t.x < i.x + i.wide - 30.0);
    let mut spans: Vec<(f32, f32)> = items.iter().filter(|i| !matches!(i.what, What::Box(..)) && !is_behind(i)).map(|i| (i.y, i.y + match &i.what {
        // A line's box reaches over the next one.
        What::Text(text, size, _) => size.1 * text.trim_end().lines().count().max(1) as f32,
        _ => i.high,
    })).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Together what is side by side
    let mut rows: Vec<(f32, f32)> = Vec::new();
    for s in spans {
        match rows.last_mut() {
            Some(r) if s.0 < r.1 - 3.0 => r.1 = r.1.max(s.1),
            _ => rows.push(s),
        }
    }
    let mut pages: Vec<(f32, f32)> = Vec::new();
    for r in rows {
        match pages.last_mut() {
            Some(p) if r.1 - p.0 <= room => p.1 = r.1,
            _ => pages.push(r),
        }
    }
    pages
}

pub fn to_pdf(manual: &[u8], language: &str) -> Result<Vec<u8>, String> {
    let bad = || t!("The file is damaged or incomplete.").to_string();
    let (pdf, known, strange) = safely(|| build(manual, language)).ok_or_else(bad)?;
    // Japanese and the like
    if strange * 10 > known { Err(t!("This manual has letters that cannot be shown.").into()) } else { Ok(pdf) }
}

/// With how many letters there are, and how many of them cannot be written
fn build(manual: &[u8], language: &str) -> Option<(Vec<u8>, usize, usize)> {
    let all = files(manual);
    let open = |name: &str| all.get(name).map(|a| files(&unpack(a))).unwrap_or_default();
    let mut titles: BTreeMap<String, String> = BTreeMap::new();
    for layout in open(&format!("{language}_index.arc")).values() {
        sections(layout, &mut |kind, s| if kind == b"txt1" {
            if let Some(n) = ascii(&s[0xC..0x1C]).strip_prefix("PageTitle_") {
                titles.insert(n.into(), text_of(s));
            }
        });
    }
    let mut pictures = open("Common_texture.arc");
    pictures.extend(open(&format!("{language}_texture.arc")));
    // There is one with small letters and one with large ones, which takes more pages.
    let (size, layouts) = ["small", "large"].into_iter().map(|s| (s, open(&format!("{language}_{s}.arc")))).find(|l| !l.1.is_empty())?;
    let mut chapters: BTreeMap<String, Vec<Item>> = BTreeMap::new();
    let mut grounds: BTreeMap<String, Vec<Item>> = BTreeMap::new();
    for (name, layout) in &layouts {
        // Page_003_small_0.bclyt; 'bg' is the background, and 'info' where links are.
        let Some((number, part)) = name.strip_prefix("Page_").and_then(|n| n.split_once(&format!("_{size}_"))) else { continue };
        if part.starts_with(|c: char| c.is_ascii_digit()) {
            items(layout, chapters.entry(number.into()).or_default());
        } else if part.starts_with("bg.") {
            items(layout, grounds.entry(number.into()).or_default());
        }
    }
    let letters = || chapters.values().flatten().filter_map(|i| if let What::Text(t, ..) = &i.what { Some(t.chars().filter(|c| !c.is_control())) } else { None }).flatten();
    let (known, strange) = (letters().count(), letters().filter(|c| glyphs(*c).is_none()).count());

    let mut pdf = Pdf::default();
    let (root, tree) = (pdf.add(""), pdf.add(""));
    let fonts: Vec<usize> = ["Helvetica /Encoding /WinAnsiEncoding", "Helvetica-Bold /Encoding /WinAnsiEncoding", "Symbol", "ZapfDingbats"].iter().map(|f| pdf.add(format!("<< /Type /Font /Subtype /Type1 /BaseFont /{f} >>"))).collect();
    let fonts: String = fonts.iter().enumerate().map(|(i, n)| format!("/F{} {n} 0 R ", i + 1)).collect();
    let mut drawn: HashMap<String, Option<usize>> = HashMap::new();
    let load = |name: &str| pictures.get(name).and_then(|d| safely(|| image(d)));
    let mut pages = Vec::new();
    for (number, items) in &chapters {
        let title = titles.get(number).map_or("", |t| t.trim());
        let head = 30.0;
        for (n, (from, to)) in cut(items, HIGH - head - MARGIN * 2.0).into_iter().enumerate() {
            let high = HIGH.max(to - from + head + MARGIN * 2.0);
            let (mut page, mut used) = (String::new(), String::new());
            let down = |y: f32| high - MARGIN - head - (y - from);
            let end = (to + 6.0).max(from + 6.0);
            // The background goes on to the page's end, and nothing else gets beyond its part of the chapter.
            let ground = grounds.get(number).map_or(&[][..], |g| g);
            for (all, top, low) in [(ground, high - MARGIN - head + 8.0, 0.0), (&items[..], down(from - 6.0), down(end))] {
                let (first, last) = (from - 8.0, from + (high - MARGIN - head - low));
                let _ = writeln!(page, "q 0 {low:.1} {WIDE} {:.1} re W n", top - low);
                let here: Vec<&Item> = all.iter().filter(|i| if matches!(i.what, What::Text(..)) {
                    i.y >= from - 0.5 && i.y < to
                } else if i.high <= 40.0 {
                    // Of these none is cut in two.
                    (from..to).contains(&(i.y + i.high / 2.0))
                } else { i.y < last && i.y + i.high > first }).collect();
                for i in &here {
                    let (key, make): (String, Box<dyn Fn() -> Option<Image>>) = match &i.what {
                        What::Text(text, size, colour) => {
                            // Up to what comes next in the same line
                            let next = here.iter().filter(|o| match &o.what {
                                What::Text(..) => true,
                                What::Picture(..) => o.high < size.1 * 1.6,
                                _ => false,
                            } && o.x > i.x + 1.0 && (o.y - i.y).abs() < size.1 / 2.0).map(|o| o.x).fold(f32::MAX, f32::min);
                            for (n, line) in text.trim_end().lines().enumerate() {
                                write_text(&mut page, line, (i.x, down(i.y + size.1 * (n as f32 + 0.8))), *size, next.min(i.x + i.wide).min(WIDE - 2.0) - i.x, *colour, false);
                            }
                            continue;
                        }
                        What::Box(fill, corners) if corners.is_empty() => {
                            if fill[3] > 127 {
                                let [r, g, b] = [0, 1, 2].map(|n| fill[n] as f32 / 255.0);
                                let _ = writeln!(page, "{r:.3} {g:.3} {b:.3} rg {:.2} {:.2} {:.2} {:.2} re f", i.x, down(i.y + i.high), i.wide, i.high);
                            }
                            continue;
                        }
                        What::Box(fill, corners) => (format!("{fill:?} {corners:?} {:.0} {:.0}", i.wide, i.high), Box::new(move || {
                            let all: Vec<(Image, Corner)> = corners.iter().map(|c| Some((load(&c.picture)?, c.clone()))).collect::<Option<_>>()?;
                            framed(i.wide.round() as usize, i.high.round() as usize, *fill, &all)
                        })),
                        What::Picture(name, tint) => (format!("{name} {tint:?}"), Box::new(move || Some(load(name)?.tinted(*tint)))),
                    };
                    let Some(id) = *drawn.entry(key).or_insert_with(|| make().map(|p| pdf.picture(&p))) else { continue };
                    if !used.contains(&format!("/P{id} ")) {
                        let _ = write!(used, "/P{id} {id} 0 R ");
                    }
                    let _ = writeln!(page, "q {:.2} 0 0 {:.2} {:.2} {:.2} cm /P{id} Do Q", i.wide, i.high, i.x, down(i.y + i.high));
                }
                page.push_str("Q\n");
            }
            write_text(&mut page, title, (MARGIN, high - MARGIN - 12.0), if n == 0 { (16.0, 16.0) } else { (9.0, 9.0) }, WIDE - MARGIN * 2.0, [60, 60, 60], n == 0);
            let _ = writeln!(page, "0.75 G 0.7 w {MARGIN} {:.1} m {:.1} {:.1} l S", high - MARGIN - 19.0, WIDE - MARGIN, high - MARGIN - 19.0);
            let text = pdf.stream("", page.as_bytes());
            pages.push(pdf.add(format!("<< /Type /Page /Parent {tree} 0 R /MediaBox [0 0 {WIDE} {high:.1}] /Contents {text} 0 R /Resources << /Font << {fonts}>> /XObject << {used}>> >> >>")));
        }
    }
    if pages.is_empty() {
        return None;
    }
    pdf.0[root - 1] = format!("<< /Type /Catalog /Pages {tree} 0 R >>").into();
    pdf.0[tree - 1] = format!("<< /Type /Pages /Count {} /Kids [{}] >>", pages.len(), pages.iter().map(|p| format!("{p} 0 R ")).collect::<String>()).into();
    Some((pdf.finish(root), known, strange))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn pane(kind: &[u8; 4], name: &str, place: [f32; 4], rest: &[u8]) -> Vec<u8> {
        let mut s = [&kind[..], &(0x4C + rest.len() as u32).to_le_bytes(), &[1, 0, 255, 0], name.as_bytes()].concat();
        s.resize(0x4C, 0);
        for (at, v) in [(0x24, place[0]), (0x28, place[1]), (0x44, place[2]), (0x48, place[3])] {
            s[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        s.extend(rest);
        s
    }

    fn text(name: &str, place: [f32; 4], text: &str) -> Vec<u8> {
        let mut rest = vec![0u8; 0x28];
        rest[0xC..0x10].copy_from_slice(&0x74u32.to_le_bytes());
        rest[0x18..0x1C].copy_from_slice(&12f32.to_le_bytes());
        rest[0x1C..0x20].copy_from_slice(&14f32.to_le_bytes());
        rest.extend(text.encode_utf16().chain([0, 0]).flat_map(u16::to_le_bytes));
        pane(b"txt1", name, place, &rest)
    }

    fn layout(parts: &[Vec<u8>]) -> Vec<u8> {
        [&b"CLYT\xff\xfe\x14\0"[..], &[0; 12], b"lyt1\x14\0\0\0", &[0; 12], &parts.concat()].concat()
    }

    fn archive(all: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let (mut names, mut data) = (vec![0u8; 2], Vec::new());
        let mut table = vec![];
        let long = all.iter().map(|f| f.0.len() * 2 + 2).sum::<usize>() + 2;
        let start = 28 + (all.len() + 1) * 12 + long;
        for (name, d) in all {
            table.extend([names.len() as u32, (start + data.len()) as u32, d.len() as u32]);
            names.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            data.extend(d);
        }
        let head = [0x001C_FEFF, 0x0100_0000, 0, 28, 0, start as u32, 0x0100_0000, 0, all.len() as u32 + 1];
        let numbers: Vec<u8> = head.iter().chain(&table).flat_map(|n| n.to_le_bytes()).collect();
        [b"darc", &numbers[..], &names, &data].concat()
    }

    /// Two chapters, one of which is long, and a picture
    pub fn manual() -> Vec<u8> {
        let lines: Vec<Vec<u8>> = (0..60).map(|i| text("TextBox", [8.0, -14.0 * i as f32, 300.0, 28.0], &format!("Line {i} é ❶ \u{e000}\n"))).collect();
        let mut long = vec![pane(b"pan1", "RootPane", [0.0; 4], &[]), b"pas1\x08\0\0\0".to_vec()];
        long.extend(lines);
        long.push(b"pae1\x08\0\0\0".to_vec());
        let names = [&b"txl1"[..], &24u32.to_le_bytes(), &1u32.to_le_bytes(), &4u32.to_le_bytes(), b"a.bclim\0"].concat();
        let mut material = [&b"mat1"[..], &72u32.to_le_bytes(), &1u32.to_le_bytes(), &16u32.to_le_bytes()].concat();
        material.resize(72, 0);
        material[16 + 0x30] = 1;
        let short = vec![names, material, pane(b"pic1", "Picture", [10.0, -20.0, 80.0, 80.0], &[&[255; 16][..], &[0; 0x24]].concat()), text("TextBox", [8.0, 0.0, 300.0, 28.0], "Short")];
        let mut picture: Vec<u8> = [0xF800u16; 64].iter().flat_map(|c| c.to_le_bytes()).collect();
        picture.extend([&b"CLIM\xff\xfe\x14\0"[..], &[0; 12], b"imag\x10\0\0\0", &[8, 0, 8, 0, 5, 0, 0, 0, 128, 0, 0, 0]].concat());
        archive(&[
            ("BcmaInfo.arc", archive(&[("BcmaInfo.bclyt", layout(&[text("EUR_en", [0.0; 4], "English"), text("EUR_ja", [0.0; 4], "日本語")]))])),
            ("Common_texture.arc", archive(&[("a.bclim", picture)])),
            ("EUR_en_index.arc", archive(&[("Index.bclyt", layout(&[text("PageTitle_000", [0.0; 4], "The Start")]))])),
            ("EUR_en_small.arc", archive(&[("Page_000_small_0.bclyt", layout(&long)), ("Page_001_small_0.bclyt", layout(&short))])),
            ("EUR_ja_index.arc", archive(&[])),
            ("EUR_ja_small.arc", archive(&[("Page_000_small_0.bclyt", layout(&[text("TextBox", [0.0, 0.0, 99.0, 9.0], "日本語")]))])),
        ])
    }

    #[test]
    fn becomes_a_pdf() {
        let manual = manual();
        assert_eq!(languages(&manual), [("EUR_en".to_string(), "English".to_string()), ("EUR_ja".into(), "日本語".into())]);
        let pdf = to_pdf(&manual, "EUR_en").unwrap();
        let pdf = hayro::hayro_syntax::Pdf::new(pdf).unwrap();
        // 60 lines of 14, and 26 fit on a page
        assert_eq!(pdf.pages().len(), 3 + 1);
        let page = hayro::render(&pdf.pages()[3], &hayro::RenderCache::new(), &Default::default(), &Default::default(), &Default::default());
        let (wide, at) = (page.width() as usize, |x: usize, y: usize| (y * page.width() as usize + x) * 4);
        assert_eq!((wide, &page.data_as_u8_slice()[at(50, 104)..][..4]), (320, &[255, 0, 0, 255][..]));
        assert!(to_pdf(&manual, "EUR_ja").is_err() && to_pdf(&manual, "EUR_fr").is_err() && to_pdf(&manual[..900], "EUR_en").is_err() && languages(b"darc").is_empty());
    }

    #[test]
    fn boxes() {
        let corner = |flips| Corner { picture: String::new(), repeats: (false, false), flips };
        let two = Image { wide: 2, high: 2, pixels: [1, 2, 3, 4].map(|n| [n; 4]).to_vec() };
        let rows = |i: Image| i.pixels.chunks(i.wide).map(|r| r.iter().map(|p| p[0]).collect::<Vec<u8>>()).collect::<Vec<_>>();
        let all = framed(5, 5, [9; 4], &[(two.clone(), corner((false, false)))]).unwrap();
        assert_eq!(rows(all), [[1, 2, 2, 2, 1], [3, 4, 4, 4, 3], [3, 4, 9, 4, 3], [3, 4, 4, 4, 3], [1, 2, 2, 2, 1]]);
        // Each of its own, as it is
        let four: Vec<(Image, Corner)> = (0..4).map(|_| (two.clone(), corner((false, false)))).collect();
        assert_eq!(rows(framed(4, 4, [9; 4], &four).unwrap()), [[1, 2, 1, 2], [3, 4, 3, 4], [1, 2, 1, 2], [3, 4, 3, 4]]);
        assert!(framed(0, 5, [9; 4], &four).is_none());
    }

    #[test]
    fn unpacks() {
        assert_eq!(unpack(&[0x10, 9, 0, 0, 0b0001_0000, b'a', b'b', b'c', 0x30, 2]), b"abcabcabc");
        assert_eq!(unpack(&[0x11, 9, 0, 0, 0b0001_0000, b'a', b'b', b'c', 0x50, 2]), b"abcabcabc");
        assert_eq!(unpack(b"darc"), b"darc");
    }

    #[test]
    fn paints() {
        // Differences, no flip, both halves with the first shade: red 16 and 17 of 31
        let block = 16u64 << 59 | 1 << 56 | 1 << 33;
        assert_eq!((etc1(block, 0, 0), etc1(block, 3, 0)), ([134, 2, 2, 255], [142, 2, 2, 255]));
    }
}
