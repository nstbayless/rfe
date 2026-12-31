//! How messages look. All numbers are little-endian:
//! magic (2), over UDP a checksum of what follows (4), epoch (4), step (6), number of parts (1), and the parts: kind (1),
//! length (2), data. Step 0 is for what belongs to no step.
//! The parts of a step begin with the client that they are from, as the host passes on those of several at once.
//! Whatever comes in may be damaged or hostile: `None` or `Err`, never a panic.
use crate::core::Point;

/// What a message goes through
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medium {
    Tcp,
    /// Its messages have to fit into a datagram each. The key is part of the checksum, so that others' do not count.
    Udp { key: u64 },
    Usb,
}

impl Medium {
    fn magic(self) -> u16 {
        match self {
            Medium::Tcp => 0xCE28,
            Medium::Udp { .. } => 0xCE29,
            Medium::Usb => 0xCE2B,
        }
    }
}

/// So much fits into one datagram everywhere, also through Tailscale (1280 with the headers).
pub const DATAGRAM: usize = 1200;
/// Steps are numbered with 6 bytes.
pub const LAST_STEP: u64 = (1 << 48) - 1;

/// Kinds of parts. Below 0x40: only in step 0
pub const ACK: u8 = 0x02;
/// From a core to the same core elsewhere (libretro's packet interface)
pub const PACKET: u8 = 0x10;
/// What each client sends for each step, if only to say that there is nothing: `Event`s
pub const EVENTS: u8 = 0x7E;
/// The gamepads in slots 0 to 31
pub const SLOTS: std::ops::RangeInclusive<u8> = 0x80..=0x9F;
/// Those from 32 on: a set of 64 bits, and then what is in each of them
pub const MORE_SLOTS: u8 = 0xA0;
pub const SLOT_COUNT: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub kind: u8,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub epoch: u32,
    pub step: u64,
    pub parts: Vec<Part>,
}

impl Message {
    /// None: there is too much in it.
    pub fn encode(&self, medium: Medium) -> Option<Vec<u8>> {
        let mut body = Vec::new();
        body.extend(self.epoch.to_le_bytes());
        body.extend(&self.step.to_le_bytes()[..6]);
        body.push(u8::try_from(self.parts.len()).ok()?);
        for p in &self.parts {
            body.push(p.kind);
            body.extend(u16::try_from(p.data.len()).ok()?.to_le_bytes());
            body.extend(&p.data);
        }
        let mut out = medium.magic().to_le_bytes().to_vec();
        if let Medium::Udp { key } = medium {
            out.extend(checksum(key, &body).to_le_bytes());
        }
        out.extend(body);
        (self.step <= LAST_STEP).then_some(out)
    }

    /// The first message in `data` and its length. Ok(None): the rest of it has not come yet. Err: that is none.
    pub fn decode(data: &[u8], medium: Medium) -> Result<Option<(Message, usize)>, ()> {
        let mut r = Reader(data);
        let Some(magic) = r.u16() else { return Ok(None) };
        if magic != medium.magic() {
            return Err(());
        }
        if let Medium::Udp { key } = medium {
            let sum = r.u32().ok_or(())?;
            // One datagram, one message
            if checksum(key, r.0) != sum {
                return Err(());
            }
        }
        let found = (|| {
            let (epoch, step, count) = (r.u32()?, r.u48()?, r.u8()?);
            let mut parts = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let (kind, length) = (r.u8()?, r.u16()?);
                parts.push(Part { kind, data: r.take(length as usize)?.to_vec() });
            }
            Some(Message { epoch, step, parts })
        })();
        match found {
            Some(m) if m.parts.iter().any(|p| (p.kind < 0x40) != (m.step == 0)) => Err(()),
            Some(m) => Ok(Some((m, data.len() - r.0.len()))),
            None if matches!(medium, Medium::Udp { .. }) => Err(()),
            None => Ok(None),
        }
    }
}

fn checksum(key: u64, body: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(&key.to_le_bytes());
    h.update(body);
    h.finalize()
}

/// Takes numbers from the front.
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(taken)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn i16(&mut self) -> Option<i16> {
        self.u16().map(|n| n as i16)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }

    pub fn u48(&mut self) -> Option<u64> {
        let b = self.take(6)?;
        Some(b.iter().rev().fold(0, |n, b| n << 8 | *b as u64))
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
}

/// What one player does in one slot during one step
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pad {
    /// As in `core::Input`
    pub buttons: u16,
    pub sticks: [i16; 4],
    pub triggers: [i16; 2],
    pub point: Point,
}

const BUTTONS: u8 = 1;
const STICKS: u8 = 2;
/// Something points at the picture ...
const AT: u8 = 4;
/// ... or was moved, or clicked. With a byte for the two buttons
const MOVED: u8 = 8;
const TRIGGERS: u8 = 16;

impl Pad {
    /// Which of these there are, and then only those
    pub fn write(&self, out: &mut Vec<u8>) {
        let p = &self.point;
        let clicks = p.left as u8 | (p.right as u8) << 1;
        let has = [(BUTTONS, self.buttons != 0), (STICKS, self.sticks != [0; 4]), (AT, p.at.is_some()), (MOVED, clicks != 0 || p.moved != (0, 0)), (TRIGGERS, self.triggers != [0; 2])];
        let has = has.iter().filter(|h| h.1).fold(0, |all, h| all | h.0);
        out.push(has);
        let mut numbers = Vec::new();
        if has & BUTTONS != 0 {
            numbers.push(self.buttons as i16);
        }
        if has & STICKS != 0 {
            numbers.extend(self.sticks);
        }
        if has & TRIGGERS != 0 {
            numbers.extend(self.triggers);
        }
        numbers.extend(p.at.into_iter().flat_map(|(x, y)| [x, y]));
        if has & MOVED != 0 {
            numbers.extend([p.moved.0, p.moved.1]);
        }
        out.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
        if has & MOVED != 0 {
            out.push(clicks);
        }
    }

    pub fn read(r: &mut Reader) -> Option<Pad> {
        let mut pad = Pad::default();
        let has = r.u8()?;
        if has & BUTTONS != 0 {
            pad.buttons = r.u16()?;
        }
        if has & STICKS != 0 {
            pad.sticks = [r.i16()?, r.i16()?, r.i16()?, r.i16()?];
        }
        if has & TRIGGERS != 0 {
            pad.triggers = [r.i16()?, r.i16()?];
        }
        if has & AT != 0 {
            pad.point.at = Some((r.i16()?, r.i16()?));
        }
        if has & MOVED != 0 {
            pad.point.moved = (r.i16()?, r.i16()?);
            let clicks = r.u8()?;
            (pad.point.left, pad.point.right) = (clicks & 1 != 0, clicks & 2 != 0);
        }
        (has < 32).then_some(pad)
    }

    /// Both in one, of the same player: `later` came after this. Nothing that was pressed is lost, however short, and a mouse
    /// goes as far as it did in both.
    pub fn then(mut self, later: &Pad) -> Pad {
        let (a, b) = (self.point, later.point);
        self.point = Point::default();
        let point = Point {
            at: b.at.or(a.at), moved: (a.moved.0.saturating_add(b.moved.0), a.moved.1.saturating_add(b.moved.1)),
            left: a.left || b.left, right: a.right || b.right,
        };
        Pad { point, ..self.with(later) }
    }

    /// Once more: what is held still is, but a mouse does not go on.
    pub fn again(mut self) -> Pad {
        self.point.moved = (0, 0);
        self
    }

    /// Several players may share a slot: every button that one of them holds, each stick and trigger as whoever moves it the
    /// furthest does, and one pointer. The result does not depend on anything but the order, which is that of the clients' numbers.
    pub fn with(mut self, other: &Pad) -> Pad {
        self.buttons |= other.buttons;
        self.triggers = [0, 1].map(|t| self.triggers[t].max(other.triggers[t]));
        for stick in [0, 2] {
            let far = |s: &[i16; 4]| (s[stick] as i64).pow(2) + (s[stick + 1] as i64).pow(2);
            if far(&other.sticks) > far(&self.sticks) {
                self.sticks[stick..stick + 2].copy_from_slice(&other.sticks[stick..stick + 2]);
            }
        }
        if self.point == Point::default() {
            self.point = other.point;
        }
        self
    }
}

/// What is not a gamepad, but has to happen in the same step everywhere
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// These slots are the client's from now on, and no others.
    Claim(u64),
    Pause(bool),
    /// What the machine was after this step
    Hash(u64, u64),
    Reset,
    /// A core option and its new value
    Option(String, String),
    /// Other values for rollback and delay, after this step. Only the host says that.
    Tune(u64, u64),
    /// The client is not there any more. Only the host says that, for them.
    Leave,
}

const HASH: u8 = 0x41;
const PAUSE: u8 = 0x42;
const RESET: u8 = 0x43;
const OPTION: u8 = 0x44;
const LEAVE: u8 = 0x45;
const CLAIM: u8 = 0x48;
const TUNE: u8 = 0x49;

/// What a client has for a step
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Turn {
    pub events: Vec<Event>,
    /// By slots, in their order
    pub pads: Vec<(u8, Pad)>,
}

impl Turn {
    pub fn parts(&self, from: u8) -> Vec<Part> {
        let mut data = vec![from];
        for e in &self.events {
            let (kind, body) = match e {
                Event::Claim(slots) => (CLAIM, slots.to_le_bytes().to_vec()),
                Event::Pause(on) => (PAUSE, vec![*on as u8]),
                Event::Hash(step, hash) => (HASH, [step.to_le_bytes(), hash.to_le_bytes()].concat()),
                Event::Reset => (RESET, Vec::new()),
                Event::Tune(rollback, delay) => (TUNE, vec![*rollback as u8, *delay as u8]),
                Event::Option(key, value) => (OPTION, format!("{key}\0{value}").into_bytes()),
                Event::Leave => (LEAVE, Vec::new()),
            };
            data.push(kind);
            data.extend((body.len() as u16).to_le_bytes());
            data.extend(body);
        }
        let mut parts = vec![Part { kind: EVENTS, data }];
        for (slot, pad) in self.pads.iter().filter(|p| p.0 < 32) {
            let mut data = vec![from];
            pad.write(&mut data);
            parts.push(Part { kind: SLOTS.start() + slot, data });
        }
        let more: Vec<&(u8, Pad)> = self.pads.iter().filter(|p| p.0 >= 32).collect();
        if !more.is_empty() {
            let mut data = vec![from];
            data.extend(more.iter().fold(0u64, |all, p| all | 1 << p.0).to_le_bytes());
            more.iter().for_each(|p| p.1.write(&mut data));
            parts.push(Part { kind: MORE_SLOTS, data });
        }
        parts
    }

    /// The turns in a message, by client. None: something is wrong with them. Unknown events are left out: they are a
    /// newer version's.
    pub fn read(parts: &[Part]) -> Option<Vec<(u8, Turn)>> {
        let mut all: Vec<(u8, Turn)> = Vec::new();
        for part in parts {
            let mut r = Reader(&part.data);
            let from = r.u8()?;
            if part.kind == EVENTS {
                if all.iter().any(|t| t.0 == from) {
                    return None;
                }
                let mut turn = Turn::default();
                while !r.0.is_empty() {
                    let (kind, length) = (r.u8()?, r.u16()?);
                    let mut r = Reader(r.take(length as usize)?);
                    turn.events.push(match kind {
                        CLAIM => Event::Claim(r.u64()?),
                        PAUSE => Event::Pause(r.u8()? != 0),
                        HASH => Event::Hash(r.u64()?, r.u64()?),
                        RESET => Event::Reset,
                        TUNE => Event::Tune(r.u8()? as u64, r.u8()? as u64),
                        OPTION => {
                            let (key, value) = std::str::from_utf8(r.0).ok()?.split_once('\0')?;
                            Event::Option(key.into(), value.into())
                        }
                        LEAVE => Event::Leave,
                        _ => continue,
                    });
                }
                all.push((from, turn));
                continue;
            }
            // They follow the events of the same client.
            let pads = &mut all.iter_mut().find(|t| t.0 == from)?.1.pads;
            if SLOTS.contains(&part.kind) {
                pads.push((part.kind - SLOTS.start(), Pad::read(&mut r)?));
            } else if part.kind == MORE_SLOTS {
                let slots = r.u64()?;
                for slot in (32..64).filter(|s| slots >> s & 1 != 0) {
                    pads.push((slot, Pad::read(&mut r)?));
                }
            } else {
                continue;
            }
            if !r.0.is_empty() || pads.windows(2).any(|w| w[0].0 >= w[1].0) {
                return None;
            }
        }
        Some(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn() -> Turn {
        let point = Point { at: Some((-5, 300)), moved: (0, -1), left: true, right: false };
        Turn {
            events: vec![Event::Claim(1 | 1 << 40), Event::Pause(true), Event::Hash(60, u64::MAX), Event::Reset, Event::Option("a".into(), "b\u{e9}".into()), Event::Tune(30, 2), Event::Leave],
            pads: vec![(0, Pad { buttons: 0x8001, sticks: [1, -2, 3, i16::MIN], triggers: [0, 700], point }), (31, Pad::default()), (40, Pad { buttons: 2, ..Pad::default() })],
        }
    }

    #[test]
    fn there_and_back() {
        let m = Message { epoch: 7, step: LAST_STEP, parts: [turn().parts(3), Turn::default().parts(4)].concat() };
        for medium in [Medium::Tcp, Medium::Udp { key: 9 }, Medium::Usb] {
            let data = m.encode(medium).unwrap();
            assert_eq!(Message::decode(&data, medium), Ok(Some((m.clone(), data.len()))));
        }
        assert_eq!(Turn::read(&m.parts), Some(vec![(3, turn()), (4, Turn::default())]));
        assert_eq!(Message { step: LAST_STEP + 1, ..m }.encode(Medium::Tcp), None);
        // The bytes themselves, which other versions rely on
        let m = Message { epoch: 1, step: 2, parts: Turn { pads: vec![(1, Pad { buttons: 0x102, ..Pad::default() })], ..Turn::default() }.parts(5) };
        assert_eq!(m.encode(Medium::Tcp).unwrap(), [0x28, 0xCE, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 2, 0x7E, 1, 0, 5, 0x81, 4, 0, 5, 1, 2, 1]);
    }

    #[test]
    fn streams_come_in_pieces() {
        let m = Message { epoch: 0, step: 1, parts: turn().parts(0) };
        let data = [m.encode(Medium::Tcp).unwrap(), m.encode(Medium::Tcp).unwrap()].concat();
        let one = data.len() / 2;
        for n in 0..one {
            assert_eq!(Message::decode(&data[..n], Medium::Tcp), Ok(None), "{n}");
        }
        assert_eq!(Message::decode(&data[..one + 3], Medium::Tcp).unwrap().unwrap().1, one);
    }

    #[test]
    fn nonsense_is_refused() {
        let udp = Medium::Udp { key: 1 };
        let m = Message { epoch: 0, step: 1, parts: turn().parts(0) };
        let data = m.encode(udp).unwrap();
        assert_eq!(Message::decode(&data, Medium::Udp { key: 2 }), Err(()));
        assert_eq!(Message::decode(&data, Medium::Tcp), Err(()));
        for at in 0..data.len() {
            let mut bad = data.clone();
            bad[at] ^= 0x10;
            assert_eq!(Message::decode(&bad, udp), Err(()), "{at}");
            assert_eq!(Message::decode(&data[..at], udp).unwrap_or(None), None);
        }
        // What belongs to a step only goes with one, and the other way round.
        let part = |kind| Part { kind, data: vec![0] };
        for (step, kind) in [(0, EVENTS), (1, ACK)] {
            let data = Message { epoch: 0, step, parts: vec![part(kind)] }.encode(Medium::Tcp).unwrap();
            assert_eq!(Message::decode(&data, Medium::Tcp), Err(()));
        }
        // A pad without the client's events, twice the same slot, and too short or changed everywhere
        assert_eq!(Turn::read(&[part(0x80)]), None);
        let parts = turn().parts(0);
        assert_eq!(Turn::read(&[&parts[..2], &parts[1..2]].concat()), None);
        for (i, p) in parts.iter().enumerate() {
            for at in 0..p.data.len() {
                for change in 1..=255u8 {
                    let mut bad = parts.clone();
                    bad[i].data[at] ^= change;
                    Turn::read(&bad);
                }
                let mut bad = parts.clone();
                bad[i].data.truncate(at);
                Turn::read(&bad);
            }
        }
    }

    #[test]
    fn shared_slots() {
        let a = Pad { buttons: 1, sticks: [10, 0, 0, 0], triggers: [5, 6], ..Pad::default() };
        let point = Point { at: Some((1, 1)), ..Point::default() };
        let b = Pad { buttons: 4, sticks: [-7, -8, 0, i16::MIN], triggers: [9, 0], point };
        assert_eq!(a.with(&b), Pad { buttons: 5, sticks: [-7, -8, 0, i16::MIN], triggers: [9, 6], point });
        assert_eq!(b.with(&Pad { point: Point { at: Some((2, 2)), ..Point::default() }, ..a }).point, point);
    }
}
