//! The formats that romhacks come in, applied to a game in memory. None of them changes a file.
use crc32fast::hash as crc32;
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Ips,
    Ups,
    Bps,
    Ppf,
    Aps,
    Xdelta,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    /// It was made for something else than this.
    Mismatch,
    Broken(String),
}

type Done = Result<Vec<u8>, Failure>;

/// A game becomes at most this much larger, and four times as large: what a damaged patch asks for must not
/// fill the memory.
const MORE: usize = 64 << 20;

const NAMES: [(&str, Kind); 11] = [
    ("ips", Kind::Ips), ("ips32", Kind::Ips), ("ebp", Kind::Ips), ("ups", Kind::Ups), ("bps", Kind::Bps), ("ppf", Kind::Ppf), ("aps", Kind::Aps),
    ("xdelta", Kind::Xdelta), ("xdelta3", Kind::Xdelta), ("vcdiff", Kind::Xdelta), ("delta", Kind::Xdelta),
];

/// By the name of a file
pub fn kind(name: &str) -> Option<Kind> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    NAMES.iter().find(|n| n.0 == ext).map(|n| n.1)
}

/// By how it begins, which counts more than its name
fn kind_of(patch: &[u8]) -> Option<Kind> {
    [
        (&b"PATCH"[..], Kind::Ips), (b"IPS32", Kind::Ips), (b"UPS1", Kind::Ups), (b"BPS1", Kind::Bps), (b"PPF10", Kind::Ppf), (b"PPF20", Kind::Ppf), (b"PPF30", Kind::Ppf),
        (b"APS1", Kind::Aps), (b"\xd6\xc3\xc4", Kind::Xdelta),
    ].into_iter().find(|k| patch.starts_with(k.0)).map(|k| k.1)
}

fn broken() -> Failure {
    Failure::Broken(t!("damaged patch").into())
}

/// Reads a patch from its start to its end.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Failure> {
        if n > self.0.len() {
            return Err(broken());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    fn byte(&mut self) -> Result<u8, Failure> {
        Ok(self.take(1)?[0])
    }

    /// Of `n` bytes, the most significant first
    fn big(&mut self, n: usize) -> Result<usize, Failure> {
        Ok(self.take(n)?.iter().fold(0, |v, b| v << 8 | *b as usize))
    }

    fn little(&mut self, n: usize) -> Result<usize, Failure> {
        Ok(self.take(n)?.iter().rev().fold(0, |v, b| v << 8 | *b as usize))
    }

    /// As in UPS and BPS
    fn number(&mut self) -> Result<usize, Failure> {
        let (mut value, mut shift) = (0usize, 1usize);
        loop {
            let b = self.byte()? as usize;
            value = (b & 0x7f).checked_mul(shift).and_then(|v| value.checked_add(v)).ok_or_else(broken)?;
            if b & 0x80 != 0 {
                return Ok(value);
            }
            shift = shift.checked_mul(128).ok_or_else(broken)?;
            value = value.checked_add(shift).ok_or_else(broken)?;
        }
    }

    /// As in VCDIFF
    fn wide(&mut self) -> Result<usize, Failure> {
        let mut value = 0usize;
        loop {
            let b = self.byte()? as usize;
            value = value.checked_mul(128).ok_or_else(broken)? | (b & 0x7f);
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
    }
}

fn fits(size: usize, source: &[u8]) -> Result<usize, Failure> {
    if size > source.len() * 4 + MORE { Err(broken()) } else { Ok(size) }
}

/// Writes there, and makes it larger if need be.
fn put(out: &mut Vec<u8>, source: &[u8], at: usize, data: &[u8]) -> Result<(), Failure> {
    let end = fits(at.checked_add(data.len()).ok_or_else(broken)?, source)?;
    if end > out.len() {
        out.resize(end, 0);
    }
    out[at..end].copy_from_slice(data);
    Ok(())
}

/// `lenient`: also if the source is not quite what it was made for, as with other patches applied before it.
pub fn apply(source: &[u8], patch: &[u8], lenient: bool) -> Done {
    match kind_of(patch) {
        Some(Kind::Ips) => ips(source, patch),
        Some(Kind::Ups) => ups(source, patch, lenient),
        Some(Kind::Bps) => bps(source, patch, lenient),
        Some(Kind::Ppf) => ppf(source, patch, lenient),
        Some(Kind::Aps) if patch.starts_with(b"APS10") => aps_n64(source, patch),
        Some(Kind::Aps) => aps_gba(source, patch, lenient),
        Some(Kind::Xdelta) => xdelta(source, patch, lenient),
        None => Err(Failure::Broken(t!("unknown patch format").into())),
    }
}

fn ips(source: &[u8], patch: &[u8]) -> Done {
    let (wide, end) = if patch.starts_with(b"IPS32") { (4, &b"EEOF"[..]) } else { (3, &b"EOF"[..]) };
    let mut r = Reader(&patch[5..]);
    let mut out = source.to_vec();
    loop {
        if let Some(rest) = r.0.strip_prefix(end) {
            // That may also be where a change goes. After the end there is nothing, the new size, or what EBP adds.
            if rest.is_empty() || rest.starts_with(b"{") {
                return Ok(out);
            }
            if rest.len() == wide {
                out.truncate(Reader(rest).big(wide)?);
                return Ok(out);
            }
        }
        let (at, size) = (r.big(wide)?, r.big(2)?);
        if size > 0 {
            put(&mut out, source, at, r.take(size)?)?;
        } else {
            let (count, value) = (r.big(2)?, r.byte()?);
            put(&mut out, source, at, &vec![value; count])?;
        }
    }
}

/// The three checksums at the end of UPS and BPS: source, target, patch. And what is before them
fn checksums(patch: &[u8]) -> Result<([u32; 3], &[u8]), Failure> {
    let at = patch.len().checked_sub(12).filter(|at| *at >= 4).ok_or_else(broken)?;
    let mut r = Reader(&patch[at..]);
    let sums = [r.little(4)? as u32, r.little(4)? as u32, r.little(4)? as u32];
    if crc32(&patch[..patch.len() - 4]) != sums[2] {
        return Err(broken());
    }
    Ok((sums, &patch[4..at]))
}

/// The CRC32 of the ROM that a BPS patch was made for. `end`: at least its last 12 bytes
pub fn wanted(end: &[u8]) -> Option<u32> {
    let at = end.len().checked_sub(12)?;
    Some(u32::from_le_bytes(end[at..at + 4].try_into().ok()?))
}

/// A ROM's CRC32, and those of its other forms (see `other_forms`)
#[derive(Clone, Debug, PartialEq)]
pub struct Sums {
    pub own: u32,
    others: Vec<u32>,
}

impl Sums {
    pub fn of(system: &str, rom: &[u8]) -> Sums {
        Sums { own: crc32(rom), others: other_forms(system).iter().filter_map(|f| f(rom)).map(|r| crc32(&r)).collect() }
    }

    /// Can a patch for this one be applied?
    pub fn fits(&self, wanted: u32) -> bool {
        self.own == wanted || self.is_converted(wanted)
    }

    /// With or without a copier's header, or with its bytes in another order
    pub fn is_converted(&self, wanted: u32) -> bool {
        self.own != wanted && self.others.contains(&wanted)
    }
}

fn ups(source: &[u8], patch: &[u8], lenient: bool) -> Done {
    let (sums, body) = checksums(patch)?;
    let mut r = Reader(body);
    let (from, to) = (r.number()?, fits(r.number()?, source)?);
    if !lenient && (source.len() != from || crc32(source) != sums[0]) {
        return Err(Failure::Mismatch);
    }
    let mut out = source.to_vec();
    out.resize(to, 0);
    let mut at = 0usize;
    while !r.0.is_empty() {
        at = at.checked_add(r.number()?).ok_or_else(broken)?;
        loop {
            let b = r.byte()?;
            if let Some(o) = out.get_mut(at) {
                *o ^= b;
            }
            at += 1;
            if b == 0 {
                break;
            }
        }
    }
    if !lenient && crc32(&out) != sums[1] { Err(broken()) } else { Ok(out) }
}

fn bps(source: &[u8], patch: &[u8], lenient: bool) -> Done {
    let (sums, body) = checksums(patch)?;
    let mut r = Reader(body);
    let (from, to, about) = (r.number()?, fits(r.number()?, source)?, r.number()?);
    r.take(about)?;
    if !lenient && (source.len() != from || crc32(source) != sums[0]) {
        return Err(Failure::Mismatch);
    }
    let old = |at: usize| source.get(at).copied().unwrap_or(0);
    let mut out: Vec<u8> = Vec::with_capacity(to);
    let (mut there, mut here) = (0isize, 0isize);
    while !r.0.is_empty() {
        let n = r.number()?;
        let (what, count) = (n & 3, (n >> 2) + 1);
        if count > to - out.len() {
            return Err(broken());
        }
        let mut jump = |from: &mut isize| -> Result<(), Failure> {
            let n = r.number()?;
            let by = (n >> 1) as isize;
            *from = from.checked_add(if n & 1 == 1 { -by } else { by }).filter(|f| *f >= 0).ok_or_else(broken)?;
            Ok(())
        };
        match what {
            0 => (0..count).for_each(|_| out.push(old(out.len()))),
            1 => out.extend_from_slice(r.take(count)?),
            2 => {
                jump(&mut there)?;
                (0..count).for_each(|i| out.push(old(there as usize + i)));
                there += count as isize;
            }
            _ => {
                jump(&mut here)?;
                for _ in 0..count {
                    // It may read what it has just written.
                    let b = *out.get(here as usize).ok_or_else(broken)?;
                    out.push(b);
                    here += 1;
                }
            }
        }
    }
    if out.len() != to || !lenient && crc32(&out) != sums[1] { Err(broken()) } else { Ok(out) }
}

fn ppf(source: &[u8], patch: &[u8], lenient: bool) -> Done {
    let version = patch[3] - b'0';
    let mut r = Reader(patch);
    r.take(56)?;
    // What a part of the disc has to be
    let (check, undo, wide) = match version {
        1 => (None, false, 4),
        2 => {
            r.take(4)?;
            (Some((0x9320, r.take(1024)?)), false, 4)
        }
        _ => {
            let (image, checks, undo) = (r.byte()?, r.byte()?, r.byte()?);
            r.take(1)?;
            (if checks == 1 { Some((if image == 1 { 0x80a0 } else { 0x9320 }, r.take(1024)?)) } else { None }, undo == 1, 8)
        }
    };
    if !lenient && check.is_some_and(|(at, block)| source.get(at..at + 1024) != Some(block)) {
        return Err(Failure::Mismatch);
    }
    let mut out = source.to_vec();
    while !r.0.is_empty() && !r.0.starts_with(b"@BEGIN_FILE_ID.DIZ") {
        let (at, size) = (r.little(wide)?, r.byte()? as usize);
        put(&mut out, source, at, r.take(size)?)?;
        if undo {
            r.take(size)?;
        }
    }
    Ok(out)
}

fn aps_n64(source: &[u8], patch: &[u8]) -> Done {
    let mut r = Reader(&patch[5..]);
    let kind = r.byte()?;
    r.take(51)?;
    if kind == 1 {
        r.take(17)?;
    }
    let size = fits(r.little(4)?, source)?;
    let mut out = source.to_vec();
    out.resize(size, 0);
    while !r.0.is_empty() {
        let (at, count) = (r.little(4)?, r.byte()? as usize);
        if count > 0 {
            put(&mut out, source, at, r.take(count)?)?;
        } else {
            let (value, count) = (r.byte()?, r.byte()? as usize);
            put(&mut out, source, at, &vec![value; count])?;
        }
    }
    Ok(out)
}

/// CRC-16/CCITT-FALSE
fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xffff, |crc, b| (0..8).fold(crc ^ (*b as u16) << 8, |c, _| if c & 0x8000 != 0 { c << 1 ^ 0x1021 } else { c << 1 }))
}

fn aps_gba(source: &[u8], patch: &[u8], lenient: bool) -> Done {
    const BLOCK: usize = 0x10000;
    let mut r = Reader(&patch[4..]);
    let (from, to) = (r.little(4)?, fits(r.little(4)?, source)?);
    if !lenient && source.len() != from {
        return Err(Failure::Mismatch);
    }
    let mut out = source.to_vec();
    out.resize(to.max(from).next_multiple_of(BLOCK), 0);
    while !r.0.is_empty() {
        let (at, before) = (r.little(4)?, r.little(2)? as u16);
        r.take(2)?;
        let changes = r.take(BLOCK)?;
        let block = at.checked_add(BLOCK).and_then(|end| out.get_mut(at..end)).ok_or_else(broken)?;
        // What is only filled up at the end does not count everywhere.
        if !lenient && at + BLOCK <= from && crc16(block) != before {
            return Err(Failure::Mismatch);
        }
        block.iter_mut().zip(changes).for_each(|(o, c)| *o ^= c);
    }
    out.truncate(to);
    Ok(out)
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Nothing,
    Add,
    Run,
    /// With the way its address is given
    Copy(usize),
}

/// The instructions that a byte stands for, with their sizes (0: it follows), as in RFC 3284
fn codes() -> Vec<[(Op, usize); 2]> {
    let none = (Op::Nothing, 0);
    let mut all = vec![[(Op::Run, 0), none]];
    all.extend((0..=17).map(|n| [(Op::Add, n), none]));
    for mode in 0..9 {
        all.push([(Op::Copy(mode), 0), none]);
        all.extend((4..=18).map(|n| [(Op::Copy(mode), n), none]));
    }
    for mode in 0..9 {
        for add in 1..=4 {
            all.extend((4..=if mode < 6 { 6 } else { 4 }).map(|n| [(Op::Add, add), (Op::Copy(mode), n)]));
        }
    }
    all.extend((0..9).map(|mode| [(Op::Copy(mode), 4), (Op::Add, 1)]));
    all
}

/// One of the three parts that a window's sections may be packed as. It goes on from window to window.
fn unpack(stream: &mut Option<liblzma::stream::Stream>, section: &[u8], source: &[u8]) -> Done {
    use liblzma::stream::{Action, Stream};
    let mut r = Reader(section);
    let size = fits(r.wide()?, source)?;
    if stream.is_none() {
        *stream = Some(Stream::new_stream_decoder(1 << 30, 0).map_err(|_| broken())?);
    }
    let stream = stream.as_mut().ok_or_else(broken)?;
    let mut out = Vec::new();
    out.try_reserve_exact(size).map_err(|_| broken())?;
    while out.len() < size {
        let before = (stream.total_in(), out.len());
        stream.process_vec(r.0, &mut out, Action::Run).map_err(|_| broken())?;
        r.take((stream.total_in() - before.0) as usize)?;
        if stream.total_in() == before.0 && out.len() == before.1 {
            return Err(broken());
        }
    }
    Ok(out)
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for part in data.chunks(5552) {
        for v in part {
            a += *v as u32;
            b += a;
        }
        (a, b) = (a % 65521, b % 65521);
    }
    b << 16 | a
}

fn xdelta(source: &[u8], patch: &[u8], lenient: bool) -> Done {
    let unsupported = || Failure::Broken(t!("unsupported xdelta compression").into());
    let mut r = Reader(&patch[3..]);
    if r.byte()? != 0 {
        return Err(unsupported());
    }
    let has = r.byte()?;
    // 2: LZMA
    if has & 1 != 0 && r.byte()? != 2 || has & 2 != 0 {
        return Err(unsupported());
    }
    if has & 4 != 0 {
        let n = r.wide()?;
        r.take(n)?;
    }
    let codes = codes();
    let mut packed = [None, None, None];
    let mut out: Vec<u8> = Vec::new();
    while !r.0.is_empty() {
        let window = r.byte()?;
        let (count, from) = if window & 3 != 0 { (r.wide()?, r.wide()?) } else { (0, 0) };
        let end = from.checked_add(count).ok_or_else(broken)?;
        let length = r.wide()?;
        let mut w = Reader(r.take(length)?);
        let size = w.wide()?;
        fits(out.len().checked_add(size).ok_or_else(broken)?, source)?;
        let which = w.byte()?;
        let sizes = [w.wide()?, w.wide()?, w.wide()?];
        let sum = if window & 4 != 0 { Some(w.big(4)? as u32) } else { None };
        let mut parts = Vec::new();
        for (i, n) in sizes.into_iter().enumerate() {
            let part = w.take(n)?;
            parts.push(if which & 1 << i != 0 { unpack(&mut packed[i], part, source)? } else { part.to_vec() });
        }
        let (mut data, mut steps, mut places) = (Reader(&parts[0]), Reader(&parts[1]), Reader(&parts[2]));
        let start = out.len();
        let there = if window & 1 != 0 { source.len() } else { start };
        if end > there && window & 3 != 0 {
            if !lenient {
                return Err(Failure::Mismatch);
            }
            if window & 1 == 0 {
                return Err(broken());
            }
        }
        let (mut near, mut next, mut same) = ([0usize; 4], 0, vec![0usize; 3 * 256]);
        while !steps.0.is_empty() {
            for (op, n) in codes[steps.byte()? as usize] {
                if op == Op::Nothing {
                    continue;
                }
                let n = if n == 0 { steps.wide()? } else { n };
                if n > size - (out.len() - start) {
                    return Err(broken());
                }
                match op {
                    Op::Add => out.extend_from_slice(data.take(n)?),
                    Op::Run => {
                        let b = data.byte()?;
                        out.resize(out.len() + n, b);
                    }
                    Op::Copy(mode) => {
                        let here = count + (out.len() - start);
                        let at = match mode {
                            0 => places.wide()?,
                            1 => here.checked_sub(places.wide()?).ok_or_else(broken)?,
                            2..=5 => near[mode - 2].checked_add(places.wide()?).ok_or_else(broken)?,
                            _ => same[(mode - 6) * 256 + places.byte()? as usize],
                        };
                        if at >= here {
                            return Err(broken());
                        }
                        near[next] = at;
                        next = (next + 1) % 4;
                        same[at % (3 * 256)] = at;
                        for i in at..at + n {
                            let b = if i >= count {
                                out[start + i - count]
                            } else if window & 1 != 0 {
                                source.get(from + i).copied().unwrap_or(0)
                            } else {
                                out[from + i]
                            };
                            out.push(b);
                        }
                    }
                    Op::Nothing => {}
                }
            }
        }
        if out.len() - start != size {
            return Err(broken());
        }
        // There is no other sign that the source is another one.
        if !lenient && sum.is_some_and(|s| s != adler32(&out[start..])) {
            return Err(Failure::Mismatch);
        }
    }
    Ok(out)
}

/// The same game, as other dumps have it: without the 512 bytes that copiers put before SNES games, or with them,
/// or with an N64 game's bytes in the usual order
fn other_forms(system: &str) -> &'static [fn(&[u8]) -> Option<Vec<u8>>] {
    match system {
        "snes" => &[|r| (r.len() % 1024 == 512).then(|| r[512..].to_vec()), |r| (r.len() % 1024 == 0).then(|| [&[0; 512], r].concat())],
        "n64" => &[|r| {
            let turn: usize = match r.first()? {
                0x37 => 2,
                0x40 => 4,
                _ => return None,
            };
            let mut all = r.to_vec();
            all.chunks_exact_mut(turn).for_each(<[u8]>::reverse);
            Some(all)
        }],
        _ => &[],
    }
}

/// One after another. The error says which one it was.
pub fn apply_all(system: &str, rom: &[u8], patches: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    // Without the others: what each of them was made for
    let mut plain = Cow::from(rom);
    let mut now = Cow::from(rom);
    for (i, (name, patch)) in patches.iter().enumerate() {
        let mut result = apply(&now, patch, false);
        if result == Err(Failure::Mismatch) && i > 0 && apply(&plain, patch, false).is_ok() {
            result = apply(&now, patch, true);
        }
        if result == Err(Failure::Mismatch) {
            for form in other_forms(system) {
                let Some(other) = form(if i == 0 { &now } else { &plain }) else { continue };
                let Ok(done) = apply(&other, patch, false) else { continue };
                result = if i == 0 { Ok(done) } else { form(&now).ok_or(Failure::Mismatch).and_then(|n| apply(&n, patch, true)) };
                plain = other.into();
                break;
            }
        }
        now = Cow::from(result.map_err(|e| match e {
            Failure::Mismatch => t!("{name}: made for another version of this game", name),
            Failure::Broken(why) => t!("{name}: {why}", name, why),
        })?);
    }
    Ok(now.into_owned())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// As UPS and BPS write it
    fn number(mut n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                out.push(b | 0x80);
                return out;
            }
            out.push(b);
            n -= 1;
        }
    }

    fn sealed(mut patch: Vec<u8>, from: &[u8], to: &[u8]) -> Vec<u8> {
        patch.extend(crc32(from).to_le_bytes());
        patch.extend(crc32(to).to_le_bytes());
        patch.extend(crc32(&patch).to_le_bytes());
        patch
    }

    /// A BPS that has all of what is new in it
    pub fn whole_bps(from: &[u8], to: &[u8]) -> Vec<u8> {
        let patch = [b"BPS1".to_vec(), number(from.len()), number(to.len()), number(0), number((to.len() - 1) << 2 | 1), to.to_vec()].concat();
        sealed(patch, from, to)
    }

    fn game(size: usize) -> Vec<u8> {
        let mut seed = 7u32;
        (0..size).map(|_| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 24) as u8 }).collect()
    }

    #[test]
    fn small_formats() {
        let from: Vec<u8> = (0..32).collect();
        let ips = b"PATCH\0\0\x02\0\x02xy\0\0\x1e\0\0\0\x04zEOF";
        let mut to = from.clone();
        to.resize(34, 0);
        to[2..4].copy_from_slice(b"xy");
        to[30..34].copy_from_slice(b"zzzz");
        assert_eq!(apply(&from, ips, false), Ok(to.clone()));
        assert_eq!(apply(&from, &[&ips[..], b"\0\0\x10"].concat(), false), Ok(to[..16].to_vec()));
        assert_eq!(apply(&from, &[&ips[..], b"{\"title\": 1}"].concat(), false), Ok(to.clone()));
        assert!(matches!(apply(&from, &ips[..14], false), Err(Failure::Broken(_))));
        assert_eq!(apply(&from, b"IPS32\0\0\0\x02\0\x01!EEOF", false).unwrap()[..4], *b"\0\x01!\x03");

        // Skip 2, change two bytes; then skip 4 on from the zero
        let mut to = from.clone();
        (to[2], to[3], to[9]) = (0xaa, 0xbb, 0xcc);
        let body = [b"UPS1".to_vec(), number(32), number(32), number(2), vec![2 ^ 0xaa, 3 ^ 0xbb, 0], number(4), vec![9 ^ 0xcc, 0]].concat();
        let patch = sealed(body, &from, &to);
        assert_eq!(apply(&from, &patch, false), Ok(to.clone()));
        assert_eq!(apply(&to, &patch, false), Err(Failure::Mismatch));

        // Same 4, new 2, copy 4 from 16 on, and what was just written twice over
        let to: Vec<u8> = [&from[..4], b"hi", &from[16..20], b"hihihi"].concat();
        let body = [b"BPS1".to_vec(), number(32), number(16), number(1), b"m".to_vec(), number(3 << 2), number(1 << 2 | 1), b"hi".to_vec(), number(3 << 2 | 2), number(16 << 1),
            number(1 << 2 | 3), number(4 << 1), number(3 << 2 | 3), number(4 << 1)].concat();
        assert_eq!(apply(&from, &sealed(body, &from, &to), false), Ok(to));
        let mut bad = whole_bps(&from, b"new");
        bad[12] ^= 1;
        assert!(matches!(apply(&from, &bad, false), Err(Failure::Broken(_))));

        let text = [b'-'; 50];
        let ppf = [&b"PPF30\x02"[..], &text, &[0, 0, 1, 0], &5u64.to_le_bytes(), &[2], b"ab", b"\x05\x06", b"@BEGIN_FILE_ID.DIZ hello"].concat();
        let done = apply(&from, &ppf, false).unwrap();
        assert_eq!((done.len(), &done[4..8]), (32, &b"\x04ab\x07"[..]));
        let ppf = [&b"PPF20\x01"[..], &text, &32u32.to_le_bytes(), &[1; 1024], &5u32.to_le_bytes(), &[1], b"a"].concat();
        assert_eq!(apply(&from, &ppf, false), Err(Failure::Mismatch));

        let aps = [&b"APS10\0\0"[..], &text, &40u32.to_le_bytes(), &1u32.to_le_bytes(), &[2], b"ab", &36u32.to_le_bytes(), &[0, b'z', 4]].concat();
        let done = apply(&from, &aps, false).unwrap();
        assert_eq!((done.len(), &done[..4], &done[36..]), (40, &b"\0ab\x03"[..], &b"zzzz"[..]));
        assert_eq!(crc16(b"123456789"), 0x29b1);
        let from = game(0x10000);
        let mut changes = vec![0; 0x10000];
        changes[9] = 0xff;
        let aps = [&b"APS1"[..], &0x10000u32.to_le_bytes(), &0x10000u32.to_le_bytes(), &0u32.to_le_bytes(), &crc16(&from).to_le_bytes(), &[0, 0], &changes].concat();
        assert_eq!(apply(&from, &aps, false).unwrap()[9], !from[9]);
        assert_eq!(apply(&game(0x10000).iter().map(|b| b ^ 1).collect::<Vec<_>>(), &aps, false), Err(Failure::Mismatch));
    }

    /// Whatever it is, it must neither crash nor take forever.
    #[test]
    fn damaged() {
        let from = game(3000);
        let to: Vec<u8> = from.iter().rev().copied().collect();
        let starts: [&[u8]; 8] = [b"PATCH", b"IPS32", b"UPS1", b"BPS1", b"PPF30", b"APS10", b"APS1", b"\xd6\xc3\xc4\0\0"];
        for (i, start) in starts.iter().enumerate() {
            for n in 0..40 {
                let noise = &game(3000 + n)[i * 7 + n..][..n * 3];
                let patch = [start, noise].concat();
                let _ = apply(&from, &patch, false);
                // With checksums that are right
                let _ = apply(&from, &sealed(patch, &from, &to), true);
            }
        }
    }

    #[test]
    fn vcdiff() {
        assert_eq!(codes().len(), 256);
        assert_eq!(adler32(b"Wikipedia"), 0x11e60398);
        if std::process::Command::new("xdelta3").arg("-V").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rfe-xdelta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Several windows (of 8 MiB): something moved, something new, and runs
        let from = game(9 << 20);
        let mut to = [&from[5000..4 << 20], &b"new words ".repeat(5000), &vec![7; 90000], &from[..6 << 20]].concat();
        to[2 << 20] ^= 1;
        std::fs::write(dir.join("from"), &from).unwrap();
        std::fs::write(dir.join("to"), &to).unwrap();
        for how in [&["-S", "none"][..], &["-S", "lzma"], &["-9"], &["-n"]] {
            let ran = std::process::Command::new("xdelta3").current_dir(&dir).args(["-e", "-f"]).args(how).args(["-s", "from", "to", "patch"]).status().unwrap();
            assert!(ran.success());
            let patch = std::fs::read(dir.join("patch")).unwrap();
            assert!(apply(&from, &patch, false) == Ok(to.clone()), "{how:?}");
            if how != ["-n"] {
                let mut other = from.clone();
                other[1 << 20] ^= 1;
                assert_eq!(apply(&other, &patch, false).err(), Some(Failure::Mismatch), "{how:?}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn several() {
        let rom = game(2048);
        let mut first = rom.clone();
        first[100] = !first[100];
        let named = |n: &str, p: Vec<u8>| (n.to_string(), p);
        let one = named("one", b"PATCH\0\0\x05\0\x01!EOF".to_vec());
        // Both of them count, though the second was made for the game without the first.
        let mut to = rom.clone();
        to[2000] = !to[2000];
        let same = [b"BPS1".to_vec(), number(2048), number(2048), number(0), number(1999 << 2), number(1), vec![to[2000]], number(46 << 2)].concat();
        let two = named("two", sealed(same, &rom, &to));
        let done = apply_all("nes", &rom, &[one.clone(), two.clone()]).unwrap();
        assert!(done[5] == b'!' && done[2000] == to[2000]);
        assert!(apply_all("nes", &first, &[two.clone()]).unwrap_err().starts_with("two: "));
        // SNES games with and without a copier's header
        let headed = [&[0; 512], &rom[..]].concat();
        assert_eq!(apply_all("snes", &headed, &[two.clone()]), Ok(to.clone()));
        assert_eq!(apply_all("snes", &rom, &[named("three", whole_bps(&headed, b"new"))]), Ok(b"new".to_vec()));
        assert!(apply_all("nes", &headed, &[two.clone()]).is_err());
        let wanted = wanted(&two.1).unwrap();
        let fits = |system: &str, rom: &[u8]| (Sums::of(system, rom).fits(wanted), Sums::of(system, rom).is_converted(wanted));
        assert_eq!([fits("snes", &rom), fits("snes", &headed), fits("nes", &headed), fits("nes", &first)], [(true, false), (true, true), (false, false), (false, false)]);
        assert!(super::wanted(b"BPS1").is_none());
    }
}
