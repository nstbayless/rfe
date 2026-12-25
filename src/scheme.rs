//! The main screen's background: pixels of two colours, more of the second one the lower they are. In general it is blue,
//! but series and licences have their own, chosen here or taken from their badges.
use image::RgbaImage;

/// Mostly at the top, and mostly at the bottom
pub type Scheme = [[f64; 3]; 2];

/// Blue to blue-grey
pub const BLUE: Scheme = [[22.0, 52.0, 140.0], [92.0, 108.0, 132.0]];

const MEGA_MAN: Scheme = [[0.0, 84.0, 214.0], [64.0, 206.0, 232.0]];

/// By the names that the hubs have, which are other ones in Asia for some
const OWN: &[(&str, Scheme)] = &[
    // Forest green, the Triforce's gold
    ("The Legend of Zelda", [[34.0, 139.0, 34.0], [214.0, 176.0, 38.0]]),
    ("Mario", [[204.0, 28.0, 32.0], [30.0, 66.0, 190.0]]),
    ("Luigi's Mansion", [[28.0, 140.0, 52.0], [34.0, 66.0, 186.0]]),
    // Paper white
    ("Paper Mario", [[204.0, 34.0, 36.0], [238.0, 233.0, 220.0]]),
    // Asphalt
    ("Mario Kart", [[36.0, 38.0, 42.0], [204.0, 30.0, 32.0]]),
    ("Mega Man", MEGA_MAN),
    ("Rockman", MEGA_MAN),
    ("Mega Man (Classic)", MEGA_MAN),
    // Pikachu and its cheeks
    ("Pokémon", [[247.0, 208.0, 48.0], [212.0, 62.0, 44.0]]),
    ("Final Fantasy", [[248.0, 238.0, 168.0], [150.0, 200.0, 240.0]]),
    // Its fur, and the beige of its face
    ("Sonic the Hedgehog", [[22.0, 84.0, 204.0], [234.0, 198.0, 150.0]]),
    ("Dragon Quest", [[200.0, 30.0, 36.0], [244.0, 204.0, 62.0]]),
    ("Kirby", [[250.0, 220.0, 92.0], [142.0, 206.0, 244.0]]),
    ("Street Fighter", [[244.0, 242.0, 236.0], [240.0, 130.0, 32.0]]),
];

/// Closer to `BLUE` in how saturated it is, and not too bright: much of what is above that goes.
pub fn settled(scheme: Scheme) -> Scheme {
    /// How much of the difference is left
    const LEFT: f64 = 0.5;
    const BRIGHT: f64 = 130.0;
    let range = |c: [f64; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
    [0, 1].map(|i| {
        let (colour, usual) = (scheme[i], range(BLUE[i]));
        let much = range(colour);
        let keep = if much > usual { (usual + (much - usual) * LEFT) / much } else { 1.0 };
        let grey = 0.299 * colour[0] + 0.587 * colour[1] + 0.114 * colour[2];
        let dim = if grey > BRIGHT { (BRIGHT + (grey - BRIGHT) * 0.65) / grey } else { 1.0 };
        colour.map(|c| (grey + (c - grey) * keep) * dim)
    })
}

pub fn own(series: &str) -> Option<Scheme> {
    // Zelda is meant to be that green, and that gold.
    OWN.iter().find(|s| s.0.eq_ignore_ascii_case(series)).map(|s| if s.0 == "The Legend of Zelda" { s.1 } else { settled(s.1) })
}

/// The two colours that a picture has the most of, bright ones before dull ones
pub fn of_picture(picture: &RgbaImage) -> Option<Scheme> {
    // Colours that are nearly the same: how much there is of them, and their sum
    let mut bins = vec![(0.0, [0.0; 3]); 512];
    for p in picture.pixels().filter(|p| p[3] > 127) {
        let c = [p[0], p[1], p[2]].map(|c| c as f64);
        let (most, least) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        let weight = 0.03 + 0.72 * (most - least) / 255.0 + 0.25 * most / 255.0;
        let bin = &mut bins[(p[0] >> 5) as usize * 64 + (p[1] >> 5) as usize * 8 + (p[2] >> 5) as usize];
        bin.0 += weight;
        (0..3).for_each(|i| bin.1[i] += c[i] * weight);
    }
    let bins: Vec<(f64, [f64; 3])> = bins.into_iter().filter(|b| b.0 > 0.0).map(|(w, sum)| (w, sum.map(|c| c / w))).collect();
    let total: f64 = bins.iter().map(|b| b.0).sum();
    let apart = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt();
    // The heaviest group of colours close to each other
    let heaviest = |bins: &[(f64, [f64; 3])]| {
        let group = |b: &(f64, [f64; 3])| {
            let near: Vec<_> = bins.iter().filter(|o| apart(&o.1, &b.1) < 60.0).collect();
            let weight: f64 = near.iter().map(|o| o.0).sum();
            (weight, [0, 1, 2].map(|i| near.iter().map(|o| o.0 * o.1[i]).sum::<f64>() / weight))
        };
        bins.iter().map(group).max_by(|a, b| a.0.total_cmp(&b.0))
    };
    let first = heaviest(&bins)?.1;
    let others: Vec<_> = bins.iter().copied().filter(|b| apart(&b.1, &first) > 100.0).collect();
    let second = heaviest(&others).filter(|s| s.0 > total * 0.05).map(|s| s.1);
    // Of a single colour, a darker one, or of a dark one a lighter
    let bright = first.iter().sum::<f64>() / 3.0;
    Some([first, second.unwrap_or(first.map(|c| if bright > 90.0 { c * 0.45 } else { c + (255.0 - c) * 0.4 }))])
}

/// How many pixels have the second colour, at the top and at the bottom
const SECOND: [f64; 2] = [0.1, 0.9];
/// How much chance there is in which colour a pixel has
const JITTER: f32 = 0.8;
const SETTLING: i32 = 16;
/// How much brightness and saturation vary to either side
const VARY: f64 = 0.04;
/// Which of the colours a pixel has (bit 8), how bright (4 bits) and how saturated (4 bits)
pub type Grain = u16;

fn random(seed: u32) -> impl FnMut() -> u32 {
    let mut random = seed.wrapping_mul(0x9e37_79b9) | 1;
    move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random
    }
}

/// The background's grain, for `paint`. It looks as large on every screen.
///
/// Which colour a pixel has is decided by error diffusion with much chance in it (Ulichney's perturbed
/// weights): that is blue noise, without clumps, and unlike a tiled pattern nothing in it repeats.
pub fn noise((width, height): (u32, u32)) -> Vec<Grain> {
    let (width, height) = (width as usize, height as usize);
    let scale = ((height as f64 / 1080.0).round() as usize).max(1);
    let (columns, rows) = (width.div_ceil(scale), height.div_ceil(scale));
    let mut random = random(2);
    // What is left over for this row and the next, with a pixel more on either side
    let (mut now, mut next) = (vec![0f32; columns + 2], vec![0f32; columns + 2]);
    let mut row = vec![0; columns];
    let mut all = Vec::with_capacity(width * height);
    // Those before the first are not seen: they only give it something left over.
    for y in -SETTLING..rows as i32 {
        let part = y.max(0) as f64 / rows.saturating_sub(1).max(1) as f64;
        let second = (SECOND[0] + (SECOND[1] - SECOND[0]) * part) as f32;
        let back = y & 1 != 0;
        for i in 0..columns {
            let x = if back { columns - i } else { i + 1 };
            let chance = random();
            let bits = |from: u32| (chance >> from & 255) as f32 / 255.0 - 0.5;
            let wanted = second + now[x];
            let is = wanted + bits(8) * JITTER > 0.5;
            row[x - 1] = (chance >> 24) as Grain | if is { 256 } else { 0 };
            let left = wanted - if is { 1.0 } else { 0.0 };
            // Floyd's and Steinberg's weights, of which a part goes from one to another
            let (a, b) = (bits(0) * 5.0 / 16.0, bits(16) / 16.0);
            let (ahead, behind) = if back { (x - 1, x + 1) } else { (x + 1, x - 1) };
            now[ahead] += left * (7.0 / 16.0 + a);
            next[x] += left * (5.0 / 16.0 - a);
            next[behind] += left * (3.0 / 16.0 + b);
            next[ahead] += left * (1.0 / 16.0 - b);
        }
        std::mem::swap(&mut now, &mut next);
        next.fill(0.0);
        if y >= 0 {
            for _ in 0..scale.min(height - y as usize * scale) {
                all.extend((0..width).map(|x| row[x / scale]));
            }
        }
    }
    all
}

/// Paints the pixels that `noise` is for.
pub fn paint(out: &mut [u8], noise: &[Grain], scheme: &Scheme) {
    // All there are
    let colours: [[u8; 4]; 512] = std::array::from_fn(|i| {
        let vary = |n: usize| 1.0 + ((n & 15) as f64 / 7.5 - 1.0) * VARY;
        let (colour, bright, saturated) = (scheme[i >> 8], vary(i >> 4), vary(i));
        let most = colour[0].max(colour[1]).max(colour[2]);
        let [r, g, b] = colour.map(|c| ((most - (most - c) * saturated) * bright).round().clamp(0.0, 255.0) as u8);
        [r, g, b, 255]
    });
    for (p, grain) in out.chunks_exact_mut(4).zip(noise) {
        p.copy_from_slice(&colours[(grain & 511) as usize]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturation() {
        assert_eq!(settled(BLUE), BLUE);
        let paper = [[204.0, 34.0, 36.0], [238.0, 233.0, 220.0]];
        let [red, white] = settled(paper);
        assert!(white[0] > 190.0 && white[0] < 205.0 && white[0] > white[2], "{white:?}");
        assert!(red[0] < 195.0 && red[1] > 40.0 && red[0] - red[1] > 118.0, "{red:?}");
    }

    #[test]
    fn gradient() {
        let size = (200, 100);
        let mut b = vec![0; 200 * 100 * 4];
        paint(&mut b, &noise(size), &BLUE);
        let mean = |b: &[u8], rows: std::ops::Range<usize>, c: usize| rows.clone().flat_map(|y| (0..200).map(move |x| (y * 200 + x) * 4 + c)).map(|i| b[i] as u32).sum::<u32>() / (200 * rows.len() as u32);
        assert!(mean(&b, 0..10, 2) > mean(&b, 0..10, 0) + 70, "blue at the top");
        assert!(mean(&b, 90..100, 2) < mean(&b, 90..100, 0) + 60, "greyer at the bottom");
        assert!((0..50).any(|x| b[x * 4] != b[x * 4 + 4]));
        // One colour stays that colour, but for the grain.
        paint(&mut b, &noise(size), &[[200.0, 100.0, 50.0]; 2]);
        assert!((195..206).contains(&mean(&b, 0..100, 0)) && (96..105).contains(&mean(&b, 0..100, 1)) && (46..55).contains(&mean(&b, 0..100, 2)));
    }

    #[test]
    fn no_clumps_and_no_pattern() {
        const SIZE: usize = 512;
        let all: Vec<bool> = noise((SIZE as u32, SIZE as u32)).iter().map(|g| g & 256 != 0).collect();
        let is = |x: usize, y: usize| all[y * SIZE + x];
        // At the top few are of the second colour, and hardly any two of them side by side.
        let of: Vec<_> = (1..60).flat_map(|y| (1..SIZE - 1).map(move |x| (x, y))).filter(|(x, y)| is(*x, *y)).collect();
        let near = of.iter().filter(|(x, y)| is(x + 1, *y) || is(*x, y + 1) || is(x - 1, *y) || is(*x, y - 1)).count();
        let part = of.len() as f64 / (59.0 * (SIZE - 2) as f64);
        assert!((0.13..0.16).contains(&part) && near * 10 < of.len(), "{part}: {near} of {}", of.len());
        // A row far away is no more like another than chance has it.
        for far in [64, 96, 128, 192, 256] {
            let (mut like, mut count) = (0.0, 0.0);
            for y in 200..300 {
                for x in 0..SIZE - far {
                    like += if is(x, y) == is(x + far, y) { 1.0 } else { -1.0 };
                    count += 1.0;
                }
            }
            assert!((like / count as f64).abs() < 0.03, "{far}: {}", like / count as f64);
        }
    }

    #[test]
    fn colours_of_a_badge() {
        // Mostly red on black, with some yellow
        let badge = RgbaImage::from_fn(96, 96, |x, y| image::Rgba(match (x, y) {
            (0..=50, _) => [210, 20, 20, 255],
            (51..=70, _) => [240, 220, 30, 255],
            _ => [0, 0, 0, 255],
        }));
        let [first, second] = of_picture(&badge).unwrap();
        assert!(first[0] > 200.0 && first[1] < 40.0 && second[0] > 230.0 && second[1] > 200.0, "{first:?} {second:?}");
        let plain = of_picture(&RgbaImage::from_pixel(9, 9, image::Rgba([200, 200, 200, 255]))).unwrap();
        assert!(plain[0][0] > 190.0 && plain[1][0] < 110.0);
        assert!(of_picture(&RgbaImage::new(9, 9)).is_none());
        assert!(own("mario kart").is_some() && own("Tetris").is_none());
    }
}
