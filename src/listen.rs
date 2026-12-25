//! Plays the sound that is on discs: that of CDs, common files, and two simple formats of consoles.
use crate::inspect::Stream;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{mpsc, Arc};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    /// As on a CD: 44100 Hz, 16 bit, stereo
    Cd,
    /// Whatever symphonia finds it to be
    File,
    Vag,
    Adx,
}

/// By the name of a file
pub fn format(name: &str) -> Option<Format> {
    Some(match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "wav" | "aif" | "aiff" | "aifc" | "ogg" | "flac" | "mp3" => Format::File,
        "vag" => Format::Vag,
        "adx" => Format::Adx,
        _ => return None,
    })
}

/// Samples are for two channels.
trait Decoder {
    fn rate(&self) -> f64;
    /// In seconds
    fn length(&self) -> Option<f64>;
    /// None: the end
    fn next(&mut self) -> Result<Option<Vec<i16>>, String>;
    fn seek(&mut self, to: f64) -> Result<(), String>;
}

struct Cd {
    stream: Stream,
    /// Whether its bytes are the other way round than the disc's description says. None: not known yet
    swapped: Option<bool>,
}

/// Some images were made with swapped bytes, which their cue sheet does not tell. Sound is smooth, and noise
/// the wrong way round. None: not clear, as when it is quiet
fn swapped(samples: &[i16]) -> Option<bool> {
    let rough = |of: fn(i16) -> i16| {
        let left: Vec<f64> = samples.iter().step_by(2).map(|s| of(*s) as f64).collect();
        let power: f64 = left.iter().map(|v| v * v).sum();
        (left.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f64>() / power.max(1.0), power / left.len().max(1) as f64)
    };
    let (here, there) = (rough(|s| s), rough(i16::swap_bytes));
    // Of both, as the quietest sound is loud when swapped
    let clear = here.1.min(there.1) > 1000.0 && here.0.max(there.0) > 1.0 && here.0.min(there.0) < here.0.max(there.0) / 3.0;
    clear.then_some(there.0 < here.0)
}

impl Decoder for Cd {
    fn rate(&self) -> f64 {
        44100.0
    }

    fn length(&self) -> Option<f64> {
        Some(self.stream.size as f64 / 176400.0)
    }

    fn next(&mut self) -> Result<Option<Vec<i16>>, String> {
        let mut part = Vec::new();
        (&mut self.stream).take(2352).read_to_end(&mut part).map_err(|e| e.to_string())?;
        let mut samples: Vec<i16> = part.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        self.swapped = self.swapped.or_else(|| swapped(&samples));
        if self.swapped == Some(true) {
            samples.iter_mut().for_each(|s| *s = s.swap_bytes());
        }
        Ok((part.len() >= 4).then_some(samples))
    }

    fn seek(&mut self, to: f64) -> Result<(), String> {
        self.stream.seek(SeekFrom::Start((to * 75.0) as u64 * 2352)).map(drop).map_err(|e| e.to_string())
    }
}

struct File {
    file: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    track: u32,
    rate: u32,
    length: Option<f64>,
}

impl File {
    fn open(stream: Stream) -> Result<File, String> {
        use symphonia::core::{formats::{probe::Hint, TrackType}, io::MediaSourceStream};
        let mut hint = Hint::new();
        if let Some((_, e)) = stream.file.as_ref().and_then(|f| f.name.rsplit_once('.')) {
            hint.with_extension(&e.to_ascii_lowercase());
        }
        let source = MediaSourceStream::new(Box::new(stream), Default::default());
        let file = symphonia::default::get_probe().probe(&hint, source, Default::default(), Default::default()).map_err(|e| e.to_string())?;
        let track = file.default_track(TrackType::Audio).ok_or(t!("Unsupported audio format"))?;
        let what = track.codec_params.as_ref().and_then(|p| p.audio()).cloned().ok_or(t!("Unsupported audio format"))?;
        let rate = what.sample_rate.filter(|r| *r > 0).ok_or(t!("Unsupported audio format"))?;
        let (id, length) = (track.id, track.num_frames.map(|n| n as f64 / rate as f64));
        let decoder = symphonia::default::get_codecs().make_audio_decoder(&what, &Default::default()).map_err(|e| e.to_string())?;
        Ok(File { file, decoder, track: id, rate, length })
    }
}

/// The first two channels of these, or the only one twice
fn stereo(samples: &[i16], channels: usize) -> Vec<i16> {
    samples.chunks_exact(channels.max(1)).flat_map(|s| [s[0], s[1.min(s.len() - 1)]]).collect()
}

impl Decoder for File {
    fn rate(&self) -> f64 {
        self.rate as f64
    }

    fn length(&self) -> Option<f64> {
        self.length
    }

    fn next(&mut self) -> Result<Option<Vec<i16>>, String> {
        use symphonia::core::errors::Error;
        loop {
            let packet = match self.file.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(None),
                Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            if packet.track_id != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(sound) => {
                    let (channels, mut samples) = (sound.spec().channels().count(), Vec::<i16>::new());
                    sound.copy_to_vec_interleaved(&mut samples);
                    return Ok(Some(stereo(&samples, channels)));
                }
                // One bad packet is left out.
                Err(Error::DecodeError(_)) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    fn seek(&mut self, to: f64) -> Result<(), String> {
        use symphonia::core::{formats::{SeekMode, SeekTo}, units::Time};
        let time = Time::try_from_secs_f64(to).unwrap_or_default();
        self.file.seek(SeekMode::Coarse, SeekTo::Time { time, track_id: Some(self.track) }).map_err(|e| e.to_string())?;
        self.decoder.reset();
        Ok(())
    }
}

fn clamp(v: f64) -> i16 {
    v.round().clamp(-32768.0, 32767.0) as i16
}

/// What is common to both: blocks that depend on the two samples before them
struct Blocks {
    stream: Stream,
    start: u64,
    rate: u32,
    channels: usize,
    /// Of one channel
    block: usize,
    samples: usize,
    /// How many of a channel there are
    all: u64,
    done: u64,
    before: Vec<(f64, f64)>,
    decode: fn(&Blocks, &[u8], &mut (f64, f64)) -> Option<Vec<i16>>,
    /// ADX: what it is predicted with
    weights: (f64, f64),
}

/// 16 bytes for 28 samples, as the PlayStation's sound chip takes them
fn vag_block(_: &Blocks, b: &[u8], before: &mut (f64, f64)) -> Option<Vec<i16>> {
    const WEIGHTS: [(f64, f64); 5] = [(0.0, 0.0), (60.0, 0.0), (115.0, -52.0), (98.0, -55.0), (122.0, -60.0)];
    if b[1] == 7 {
        return None;
    }
    let (shift, w) = ((b[0] & 15).min(12), WEIGHTS[(b[0] >> 4).min(4) as usize]);
    Some(b[2..16].iter().flat_map(|c| [c & 15, c >> 4]).map(|n| {
        let v = ((((n as i16) << 12) >> shift) as f64 + (before.0 * w.0 + before.1 * w.1) / 64.0).clamp(-32768.0, 32767.0);
        *before = (v, before.0);
        clamp(v)
    }).collect())
}

fn adx_block(all: &Blocks, b: &[u8], before: &mut (f64, f64)) -> Option<Vec<i16>> {
    let scale = u16::from_be_bytes([b[0], b[1]]);
    if scale & 0x8000 != 0 {
        return None;
    }
    let (scale, w) = (scale as f64 + 1.0, all.weights);
    Some(b[2..].iter().flat_map(|c| [c >> 4, c & 15]).map(|n| {
        let v = (((n << 4) as i8 >> 4) as f64 * scale + before.0 * w.0 + before.1 * w.1).clamp(-32768.0, 32767.0);
        *before = (v, before.0);
        clamp(v)
    }).collect())
}

impl Blocks {
    fn open(format: Format, stream: Stream) -> Result<Blocks, String> {
        let head = stream.read_at(0, 48)?;
        let be = |at: usize| u32::from_be_bytes(head[at..at + 4].try_into().unwrap());
        let unknown = || t!("Unsupported audio format").to_string();
        if head.len() < 48 {
            return Err(unknown());
        }
        let size = stream.size;
        let made = if format == Format::Vag {
            if !head.starts_with(b"VAGp") {
                return Err(unknown());
            }
            let long = (be(12) as u64).min(size - 48);
            Blocks { stream, start: 48, rate: be(16), channels: 1, block: 16, samples: 28, all: long / 16 * 28, done: 0, before: vec![Default::default()], decode: vag_block, weights: (0.0, 0.0) }
        } else {
            // Encrypted ones say so with the last byte.
            if head[..2] != [0x80, 0] || head[4] != 3 || head[5] < 3 || head[6] != 4 || head[7] == 0 || head[19] != 0 {
                return Err(unknown());
            }
            let rate = be(8);
            let (a, b) = (2f64.sqrt() - (std::f64::consts::TAU * u16::from_be_bytes([head[16], head[17]]) as f64 / rate.max(1) as f64).cos(), 2f64.sqrt() - 1.0);
            let c = (a - ((a + b) * (a - b)).max(0.0).sqrt()) / b;
            let (channels, block) = (head[7] as usize, head[5] as usize);
            Blocks { stream, start: u16::from_be_bytes([head[2], head[3]]) as u64 + 4, rate, channels, block, samples: (block - 2) * 2, all: be(12) as u64, done: 0, before: vec![Default::default(); channels], decode: adx_block, weights: (c * 2.0, -c * c) }
        };
        if !(1000..=192_000).contains(&made.rate) { Err(unknown()) } else { Ok(made) }
    }
}

impl Decoder for Blocks {
    fn rate(&self) -> f64 {
        self.rate as f64
    }

    fn length(&self) -> Option<f64> {
        Some(self.all as f64 / self.rate as f64)
    }

    fn next(&mut self) -> Result<Option<Vec<i16>>, String> {
        let mut out = Vec::new();
        // Some at once, as they are short
        for _ in 0..16 {
            if self.done >= self.all {
                break;
            }
            let long = self.block * self.channels;
            let at = self.start + self.done / self.samples as u64 * long as u64;
            let mut data = vec![0; long];
            if self.stream.seek(SeekFrom::Start(at)).and_then(|_| self.stream.read_exact(&mut data)).is_err() {
                self.done = self.all;
                break;
            }
            let mut parts = Vec::new();
            for (c, b) in data.chunks_exact(self.block).enumerate() {
                let mut before = self.before[c];
                parts.extend((self.decode)(self, b, &mut before));
                self.before[c] = before;
            }
            if parts.len() < self.channels {
                self.done = self.all;
                break;
            }
            self.done += self.samples as u64;
            let second = parts.get(1).unwrap_or(&parts[0]);
            out.extend(parts[0].iter().zip(second).flat_map(|(l, r)| [*l, *r]));
        }
        Ok((!out.is_empty()).then_some(out))
    }

    fn seek(&mut self, to: f64) -> Result<(), String> {
        self.done = (to * self.rate as f64) as u64 / self.samples as u64 * self.samples as u64;
        self.before.fill(Default::default());
        Ok(())
    }
}

/// What the player gets from the thread that decodes
struct Part {
    samples: Vec<i16>,
    /// Which jump it is from
    jump: u32,
}

/// So many parts are decoded ahead, about ten seconds: a server may take a while. And so many have to be
/// there before it starts, as it would stutter otherwise.
const BUFFER: usize = 750;
const START: usize = 75;

#[derive(Default)]
struct Buffer {
    /// Decoded, but not played yet
    parts: AtomicUsize,
    /// There will not be more.
    over: AtomicBool,
}

pub struct Player {
    pub rate: f64,
    pub length: Option<f64>,
    parts: mpsc::Receiver<Result<Part, String>>,
    there: Arc<Buffer>,
    /// It ran dry, and goes on when there is enough again.
    waiting: bool,
    /// The number of the last jump, and where it went to, in milliseconds
    target: Arc<AtomicU64>,
    jumps: u32,
    /// In frames
    at: f64,
}

pub enum Next {
    Samples(Vec<i16>),
    /// They are not here yet.
    Wait,
    End,
}

impl Player {
    /// Takes as long as reading the start of the file does.
    pub fn open(format: Format, stream: Stream) -> Result<Player, String> {
        let (ready, opened) = mpsc::channel();
        let (send, parts) = mpsc::sync_channel(BUFFER);
        let there = Arc::new(Buffer::default());
        let filled = there.clone();
        let target = Arc::new(AtomicU64::new(0));
        let wanted = target.clone();
        std::thread::spawn(move || {
            let decoder: Result<Box<dyn Decoder>, String> = match format {
                Format::Cd => Ok(Box::new(Cd { stream, swapped: None })),
                Format::File => File::open(stream).map(|d| Box::new(d) as _),
                Format::Vag | Format::Adx => Blocks::open(format, stream).map(|d| Box::new(d) as _),
            };
            let mut decoder = match decoder {
                Ok(d) => d,
                Err(e) => return drop(ready.send(Err(e))),
            };
            let _ = ready.send(Ok((decoder.rate(), decoder.length())));
            let mut jump = 0;
            loop {
                let now = wanted.load(Relaxed);
                if (now >> 32) as u32 != jump {
                    jump = (now >> 32) as u32;
                    if let Err(e) = decoder.seek((now & 0xFFFF_FFFF) as f64 / 1000.0) {
                        let _ = send.send(Err(e));
                        return;
                    }
                }
                let part = match decoder.next() {
                    Ok(Some(samples)) => Ok(Part { samples, jump }),
                    // The end is told with an empty one. After it there may still be a jump back.
                    Ok(None) => Ok(Part { samples: Vec::new(), jump }),
                    Err(e) => Err(e),
                };
                let (over, failed) = (part.as_ref().is_ok_and(|p| p.samples.is_empty()), part.is_err());
                filled.over.store(over || failed, Relaxed);
                filled.parts.fetch_add(1, Relaxed);
                if send.send(part).is_err() || failed {
                    return;
                }
                while over && (wanted.load(Relaxed) >> 32) as u32 == jump {
                    if Arc::strong_count(&wanted) == 1 {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        });
        let (rate, length) = opened.recv().map_err(|e| e.to_string())??;
        Ok(Player { rate, length, parts, there, waiting: true, target, jumps: 0, at: 0.0 })
    }

    /// While `next` says to wait: how much of what it takes to go on is there, in percent
    pub fn filled(&self) -> f64 {
        (self.there.parts.load(Relaxed) * 100 / START).min(100) as f64
    }

    /// In seconds
    pub fn at(&self) -> f64 {
        self.at / self.rate
    }

    pub fn jump(&mut self, to: f64) {
        let to = to.clamp(0.0, self.length.map_or(4e6, |l| (l - 0.5).max(0.0)));
        self.jumps += 1;
        self.waiting = true;
        self.at = to * self.rate;
        self.target.store((self.jumps as u64) << 32 | (to * 1000.0) as u64, Relaxed);
    }

    pub fn next(&mut self) -> Result<Next, String> {
        loop {
            // Those from before a jump do not count.
            let next = if self.waiting && self.there.parts.load(Relaxed) < START && !self.there.over.load(Relaxed) { Err(mpsc::TryRecvError::Empty) } else { self.parts.try_recv() };
            if next.is_ok() {
                self.there.parts.fetch_sub(1, Relaxed);
            }
            match next {
                Ok(Ok(part)) if part.jump != self.jumps => {}
                Ok(Ok(part)) if part.samples.is_empty() => return Ok(Next::End),
                Ok(Ok(part)) => {
                    self.waiting = false;
                    self.at += part.samples.len() as f64 / 2.0;
                    return Ok(Next::Samples(part.samples));
                }
                Ok(Err(e)) => return Err(e),
                Err(mpsc::TryRecvError::Empty) => {
                    self.waiting = true;
                    return Ok(Next::Wait);
                }
                Err(mpsc::TryRecvError::Disconnected) => return Ok(Next::End),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspect::{From, Inspector};

    /// A disc of one track, which holds only this
    fn stream(name: &str, bytes: &[u8]) -> (std::path::PathBuf, Stream) {
        let (root, dirs) = crate::warm::tests::dirs(name);
        std::fs::create_dir_all(&root).unwrap();
        let mut disc = bytes.to_vec();
        disc.resize(disc.len().max(32 * 2048).next_multiple_of(2048), 0);
        std::fs::write(root.join("a.iso"), disc).unwrap();
        let i = Inspector::open(&dirs, "psx", From::Here(root.join("a.iso"))).unwrap();
        (root, Stream::new(&i, 0, 0, None, bytes.len() as u64))
    }

    fn all(p: &mut Player) -> Vec<i16> {
        let mut out = Vec::new();
        loop {
            match p.next().unwrap() {
                Next::Samples(s) => out.extend(s),
                Next::Wait => std::thread::sleep(std::time::Duration::from_millis(1)),
                Next::End => return out,
            }
        }
    }

    #[test]
    fn swapped_cds() {
        let samples: Vec<i16> = (0..44100i32).flat_map(|i| {
            // Silent at first
            let v = if i < 5000 { 0.0 } else { (i as f64 * 0.06).sin() * 9000.0 + (i as f64 * 0.31).sin() * 2000.0 };
            [v as i16, (v / 2.0) as i16]
        }).collect();
        for (name, bytes) in [("listen-le", i16::to_le_bytes as fn(i16) -> [u8; 2]), ("listen-be", i16::to_be_bytes)] {
            let (root, s) = stream(name, &samples.iter().flat_map(|s| bytes(*s)).collect::<Vec<_>>());
            assert!(all(&mut Player::open(Format::Cd, s).unwrap()) == samples, "{name}");
            std::fs::remove_dir_all(root).unwrap();
        }
        // Noise says nothing.
        let mut seed = 1u32;
        let noise: Vec<i16> = (0..1176).map(|_| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 16) as i16 }).collect();
        assert!(swapped(&noise).is_none() && swapped(&[0; 1176]).is_none());
    }

    #[test]
    fn cds_and_files() {
        let samples: Vec<i16> = (0..44100i32).flat_map(|i| [(i % 5000) as i16, -((i % 3000) as i16)]).collect();
        let raw: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let (root, s) = stream("listen-cd", &raw);
        let mut p = Player::open(Format::Cd, s).unwrap();
        assert!(p.length == Some(1.0) && all(&mut p) == samples && p.at() == 1.0);
        // Back, after the end
        p.jump(0.4);
        assert!(all(&mut p) == samples[30 * 588 * 2..]);
        std::fs::remove_dir_all(root).unwrap();

        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav[4..8].copy_from_slice(&(36 + 20000u32).to_le_bytes());
        wav.extend([22050u32.to_le_bytes(), 44100u32.to_le_bytes()].concat());
        wav.extend(b"\x02\0\x10\0data\x20\x4E\0\0");
        wav.extend((0..10000i16).flat_map(i16::to_le_bytes));
        let (root, s) = stream("listen-wav", &wav);
        let mut p = Player::open(Format::File, s).unwrap();
        assert_eq!((p.rate, p.length.map(|l| (l * 22050.0).round())), (22050.0, Some(10000.0)));
        let got = all(&mut p);
        assert_eq!((got.len(), &got[..6]), (20000, &[0, 0, 1, 1, 2, 2][..]));
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(["A.WAV", "b.vag", "c.ADX", "d.txt", "e"].map(format), [Some(Format::File), Some(Format::Vag), Some(Format::Adx), None, None]);
    }

    #[test]
    fn blocks() {
        let mut vag = vec![0u8; 48];
        vag[..4].copy_from_slice(b"VAGp");
        vag[12..16].copy_from_slice(&48u32.to_be_bytes());
        vag[16..20].copy_from_slice(&22050u32.to_be_bytes());
        // 1 << 12 >> 4 = 256 for each, then half of what was before it (its own way of 60/64), then the end
        vag.extend([&[0x04, 0][..], &[0x11; 14]].concat());
        vag.extend([&[0x14, 0][..], &[0; 14]].concat());
        vag.extend([&[0, 7][..], &[0; 14]].concat());
        let (root, s) = stream("listen-vag", &vag);
        let got = all(&mut Player::open(Format::Vag, s).unwrap());
        assert_eq!((got.len(), got[0], got[55], got[56], got[58]), (2 * 56, 256, 256, 240, 225));
        std::fs::remove_dir_all(root).unwrap();

        let mut adx = vec![0u8; 48];
        adx[..8].copy_from_slice(&[0x80, 0, 0, 44, 3, 18, 4, 2]);
        adx[8..12].copy_from_slice(&44100u32.to_be_bytes());
        adx[12..16].copy_from_slice(&32u32.to_be_bytes());
        // Without a cut-off there is no prediction to speak of at first: 1 * (99 + 1), -1 * (9 + 1)
        adx[16..18].copy_from_slice(&500u16.to_be_bytes());
        adx.extend([&[0, 99, 0x10][..], &[0; 15]].concat());
        adx.extend([&[0, 9, 0xF0][..], &[0; 15]].concat());
        let (root, s) = stream("listen-adx", &adx);
        let got = all(&mut Player::open(Format::Adx, s).unwrap());
        assert_eq!((got.len(), got[0], got[1]), (64, 100, -10));
        assert!(got[2] > 150 && got[2] < 200, "{}", got[2]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
