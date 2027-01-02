//! "Header..." and "Inspect Contents...": what is in a game, in either window
use super::*;
use super::dns_pages::How;
use crate::cores::Progress;
use crate::home::Line;
use crate::inspect::{hex_lines, text, wrapped, From, Inspector, Stream, ROW};
use crate::library::Entry;
use crate::listen::{self, Next, Player};
use crate::remote::Address;
use crate::warm::Warm;
use gamechecker::contents::{Item as File, Kind, Part, SYSTEM_AREA};
use std::sync::{atomic::Ordering::Relaxed, Arc};

/// Bytes on a page of the hex view, and lines on one of the text view
const PAGE: u64 = 128 * ROW as u64;
const LINES: usize = 128;
/// Characters in a line of text
const WIDTH: usize = 80;
/// No more of a text is read.
const TEXT: u64 = 2 << 20;
/// How far left and right go in a sound, in seconds
const JUMP: f64 = 10.0;

fn size(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        0..1024 => tn!("{n} byte", "{n} bytes", bytes),
        1024..1_048_576 => t!("{size} KiB", size = format!("{:.1}", b / 1024.0)),
        1_048_576..1_073_741_824 => t!("{size} MiB", size = format!("{:.1}", b / 1_048_576.0)),
        _ => t!("{size} GiB", size = format!("{:.2}", b / 1_073_741_824.0)),
    }
}

fn time(seconds: f64) -> String {
    format!("{}:{:02}", seconds as u64 / 60, seconds as u64 % 60)
}

fn line(name: impl Into<String>, value: impl Into<String>) -> Line {
    Line { name: name.into(), value: value.into(), ..Default::default() }
}

fn describe(part: &Part) -> String {
    match part.kind {
        Kind::Audio => t!("Audio, {time}", time = time(part.size as f64 / 176400.0)),
        Kind::Data => [part.mode.as_str(), part.files, &size(part.size)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", "),
    }
}

impl Qt {
    /// The result of something that is mostly quick: only what takes longer shows that it does. None: the
    /// user did not want to wait.
    fn quickly<T: Send + 'static>(&mut self, progress: Option<Arc<Progress>>, job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let progress = progress.unwrap_or_default();
        progress.done.store(0, Relaxed);
        progress.total.store(0, Relaxed);
        let thread = std::thread::spawn(job);
        let started = Instant::now();
        while !thread.is_finished() && started.elapsed() < Duration::from_millis(250) {
            std::thread::sleep(Duration::from_millis(2));
        }
        if thread.is_finished() {
            return thread.join().ok();
        }
        self.wait(t!("Reading..."), &progress, move || thread.join().ok()).flatten()
    }

    fn inspector(&mut self, dirs: &Dirs, game: &Entry) -> Result<Option<Inspector>, String> {
        let warm = Warm::new(dirs, 0);
        let from = match Address::of(&game.path) {
            Some(address) => match warm.places(&game.path).find(|p| warm.is_here(&game.path) && p.is_file()) {
                Some(copy) => From::Here(copy),
                None => match self.connect(&address)? {
                    Some(server) => From::There(server, address),
                    None => return Ok(None),
                },
            },
            None if game.locked_on.is_some() => From::Here(crate::lockon::find(&game.path).ok_or(t!("The game is not downloaded."))?.path.clone()),
            None => From::Here(game.path.clone()),
        };
        let (dirs, system) = (dirs.clone(), game.system.clone());
        self.quickly(None, move || Inspector::open(&dirs, &system, from)).transpose()
    }

    pub(super) fn show_header(&mut self, dirs: &Dirs, game: &Entry) -> Result<(), String> {
        let Some(inspector) = self.inspector(dirs, game)? else { return Ok(()) };
        let Some(fields) = self.quickly(inspector.progress(), move || inspector.ask(|g| g.header())) else { return Ok(()) };
        let lines: Vec<Line> = fields?.into_iter().map(|f| line(crate::text::of(f.name), f.value)).collect();
        if lines.is_empty() {
            return Err(t!("No header found.").into());
        }
        let title = format!("{}\n{}", self.title_of(game), t!("Header"));
        let mut at = 0;
        self.reading = true;
        while let Some((n, _)) = self.pick_at(&title, "", "", &lines, at, false) {
            at = n;
        }
        self.reading = false;
        Ok(())
    }

    pub(super) fn show_contents(&mut self, dirs: &Dirs, game: &Entry) -> Result<(), String> {
        let title = self.title_of(game);
        let Some(inspector) = self.inspector(dirs, game)? else { return Ok(()) };
        let i = inspector.clone();
        let Some(names) = self.quickly(inspector.progress(), move || i.ask(|g| g.discs.iter().map(|d| d.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect::<Vec<_>>())) else { return Ok(()) };
        let names = names?;
        if names.len() == 1 {
            return self.show_disc(&inspector, &title, 0);
        }
        let lines: Vec<Line> = names.iter().map(|n| line(n, "")).collect();
        let (mut at, mut problem) = (0, String::new());
        while let Some((n, _)) = self.pick_at(&format!("{title}\n{}", t!("Discs")), "", &problem, &lines, at, false) {
            at = n;
            problem = self.show_disc(&inspector, &title, n).err().unwrap_or_default();
        }
        Ok(())
    }

    fn show_disc(&mut self, inspector: &Inspector, title: &str, disc: usize) -> Result<(), String> {
        let i = inspector.clone();
        let Some(parts) = self.quickly(inspector.progress(), move || i.ask(move |g| g.contents(disc).map(|c| c.parts().to_vec()))) else { return Ok(()) };
        let parts = parts?.ok_or(t!("Unsupported disc image."))?;
        if parts.len() == 1 && parts[0].kind == Kind::Data {
            return self.show_part(inspector, title, disc, 0, &parts[0]);
        }
        let name = |n: usize| t!("Track {n}", n = n + 1);
        let lines: Vec<Line> = parts.iter().enumerate().map(|(n, p)| line(name(n), describe(p))).collect();
        let (mut at, mut problem) = (0, String::new());
        while let Some((n, _)) = self.pick_at(&format!("{title}\n{}", t!("Tracks")), "", &problem, &lines, at, false) {
            at = n;
            let shown = format!("{title}\n{}", name(n));
            problem = match parts[n].kind {
                Kind::Audio => self.listen(&shown, listen::Format::Cd, Stream::new(inspector, disc, n, None, parts[n].size)),
                Kind::Data => self.show_part(inspector, title, disc, n, &parts[n]),
            }.err().unwrap_or_default();
            if self.closing {
                break;
            }
        }
        Ok(())
    }

    /// The files of a track, below what is before them
    fn show_part(&mut self, inspector: &Inspector, title: &str, disc: usize, part: usize, what: &Part) -> Result<(), String> {
        // The folders that were gone into, with where the hand was
        let mut folders: Vec<(File, usize)> = Vec::new();
        let (mut at, mut problem) = (0, String::new());
        let (mut shown, mut files): (Option<usize>, Vec<File>) = (None, Vec::new());
        loop {
            if shown != Some(folders.len()) {
                let (i, folder) = (inspector.clone(), folders.last().map(|f| f.0.clone()));
                let Some(list) = self.quickly(inspector.progress(), move || i.ask(move |g| g.contents(disc).map_or(Vec::new(), |c| c.list(part, folder.as_ref())))) else { return Ok(()) };
                (files, shown) = (list?, Some(folders.len()));
            }
            let first = if !folders.is_empty() {
                0
            } else if what.files == "ISO 9660" {
                3
            } else {
                1
            };
            let mut lines = Vec::new();
            if first == 3 {
                lines.extend([line(t!("System Area"), size(SYSTEM_AREA)), line(t!("Volume Descriptor"), "")]);
            }
            if first > 0 {
                lines.push(line(t!("All Sectors"), size(what.size)));
            }
            lines.extend(files.iter().map(|f| line(&if f.folder { format!("{}/", f.name) } else { f.name.clone() }, if f.folder { String::new() } else { size(f.size) })));
            if lines.is_empty() {
                problem = t!("Empty folder").into();
            }
            let path = folders.iter().map(|f| f.0.name.as_str()).collect::<Vec<_>>().join("/");
            let place = if path.is_empty() { describe(what) } else { format!("/{path}") };
            // What is no file is apart from them.
            self.apart = if files.is_empty() { 0 } else { first };
            let picked = self.pick_at(&format!("{title}\n{place}"), "", &std::mem::take(&mut problem), &lines, at, false);
            self.apart = 0;
            let Some((n, _)) = picked else {
                match folders.pop().filter(|_| !self.closing) {
                    Some((_, before)) => at = before,
                    None => return Ok(()),
                }
                continue;
            };
            at = n;
            let result = if n >= first {
                let Some(file) = files.get(n - first).cloned() else { continue };
                if file.folder {
                    // A broken disc may lead round in circles.
                    if folders.len() < 64 {
                        folders.push((file, n));
                        at = 0;
                    }
                    continue;
                }
                let (name, size) = (format!("{title}\n{}", file.name), file.size);
                let format = listen::format(&file.name);
                let stream = Stream::new(inspector, disc, part, Some(file), size);
                match format {
                    Some(format) => self.listen(&name, format, stream),
                    None => self.view(&name, stream),
                }
            } else if first == 3 && n == 1 {
                self.show_volume(inspector, title, disc, part)
            } else {
                let whole = if first == 3 && n == 0 { SYSTEM_AREA.min(what.size) } else { what.size };
                self.view_hex(&format!("{title}\n{}", lines[n].name), &Stream::new(inspector, disc, part, None, whole))
            };
            problem = result.err().unwrap_or_default();
            if self.closing {
                return Ok(());
            }
        }
    }

    fn show_volume(&mut self, inspector: &Inspector, title: &str, disc: usize, part: usize) -> Result<(), String> {
        let i = inspector.clone();
        let read = move |g: &mut crate::inspect::Game| g.contents(disc).and_then(|c| c.disc()).and_then(|d| d.tracks.get(part)).map_or(Vec::new(), gamechecker::inspect::volume);
        let Some(fields) = self.quickly(inspector.progress(), move || i.ask(read)) else { return Ok(()) };
        let lines: Vec<Line> = fields?.into_iter().map(|f| line(crate::text::of(f.name), f.value)).collect();
        self.reading = true;
        while self.pick_at(&format!("{title}\n{}", t!("Volume Descriptor")), "", "", &lines, 0, false).is_some() {}
        self.reading = false;
        Ok(())
    }

    /// As text if it is some, else as bytes
    fn view(&mut self, title: &str, stream: Stream) -> Result<(), String> {
        let stream = Arc::new(stream);
        let s = stream.clone();
        let Some(read) = self.quickly(stream.inspector.progress(), move || {
            // A part of it tells what it is.
            let start = s.read_at(0, 4096)?;
            if text(&start).is_none() {
                return Ok(None);
            }
            s.read_at(0, TEXT as usize).map(|b| text(&b))
        }) else { return Ok(()) };
        let Some(text) = Result::<_, String>::transpose(read).transpose()? else { return self.view_hex(title, &stream) };
        let lines = wrapped(&text, WIDTH);
        let pages = lines.len().div_ceil(LINES).max(1);
        self.leaf(title, pages, |_, page| Ok(lines.iter().skip(page * LINES).take(LINES).cloned().collect()))
    }

    fn view_hex(&mut self, title: &str, stream: &Stream) -> Result<(), String> {
        let shared = Arc::new(Stream::new(&stream.inspector, stream.disc, stream.part, stream.file.clone(), stream.size));
        self.leaf(title, stream.size.div_ceil(PAGE).max(1) as usize, |qt, page| {
            let s = shared.clone();
            let from = page as u64 * PAGE;
            qt.quickly(shared.inspector.progress(), move || s.read_at(from, PAGE as usize)).unwrap_or(Ok(Vec::new())).map(|b| hex_lines(from, &b))
        })
    }

    /// Pages of lines, turned with left and right
    fn leaf(&mut self, title: &str, pages: usize, mut lines_of: impl FnMut(&mut Qt, usize) -> Result<Vec<String>, String>) -> Result<(), String> {
        let (mut page, mut at) = (0, 0);
        loop {
            let mut lines: Vec<Line> = lines_of(self, page)?.into_iter().map(|l| line(l, "")).collect();
            if self.closing {
                return Ok(());
            }
            if lines.is_empty() {
                lines.push(line(t!("No data"), ""));
            }
            (self.mono, self.reading) = (true, true);
            let place = if pages > 1 { format!("{title} ({} / {pages})", page + 1) } else { title.into() };
            let picked = self.pick_at(&place, "", "", &lines, at, pages > 1);
            (self.mono, self.reading) = (false, false);
            match picked {
                None => return Ok(()),
                Some((_, How::Turned(on))) => {
                    page = if on { (page + 1).min(pages - 1) } else { page.saturating_sub(1) };
                    at = 0;
                }
                Some((n, _)) => at = n,
            }
        }
    }

    fn listen(&mut self, title: &str, format: listen::Format, stream: Stream) -> Result<(), String> {
        let Some(player) = self.quickly(stream.inspector.progress(), move || Player::open(format, stream)) else { return Ok(()) };
        let mut player = player?;
        let mut audio = crate::audio::Audio::open(&self.sdl);
        // Drawing the page may take longer than what is enough for a game.
        audio.set_latency(500);
        audio.set_input_rate(player.rate);
        let (mut playing, mut shown): (bool, Option<(bool, u64)>) = (true, None);
        // The desktop window shows it already.
        let mut there = false;
        // Since when the server is waited for, and whether that is shown
        let mut waits: Option<(Instant, bool)> = None;
        let name = title.rsplit_once('\n').map_or(title, |t| t.1);
        let fetching = t!("Downloading {name}", name);
        loop {
            if waits.is_none_or(|w| !w.1) && shown != Some((playing, player.at() as u64)) {
                shown = Some((playing, player.at() as u64));
                let at = time(player.at());
                let place = player.length.map_or(at.clone(), |l| format!("{at} / {}", time(l)));
                let name = if playing { t!("Pause") } else { t!("Play") };
                if let Some(menu) = &mut self.menu {
                    let level = player.length.map(|l| (player.at() / l.max(0.01) * 100.0) as u32);
                    let (title, subtitle) = title.split_once('\n').unwrap_or((title, ""));
                    menu.show(&Page { title, subtitle, items: vec![Item { name, value: place, level, ..Default::default() }], turns: true, ..Default::default() });
                } else {
                    let text = format!("{name}: {place}");
                    if !there {
                        let note = t!("Left/right: skip {n} seconds", n = JUMP as u32);
                        self.show(title, &note, "", vec![Item { name: &text, ..Default::default() }], Some(t!("Play/Pause")));
                        unsafe { rfq_turns(true) };
                        there = true;
                    }
                    unsafe { rfq_rename(c(&text).as_ptr()) };
                }
            }
            if self.poll().quit {
                return Ok(());
            }
            match self.answer() {
                Some(Answer::Back) => return Ok(()),
                Some(Answer::Line(_)) if waits.is_none_or(|w| !w.1) => {
                    playing = !playing;
                    if !playing {
                        // On from what was heard last
                        let left = audio.clear();
                        player.jump(player.at() - left);
                    }
                }
                Some(Answer::Turn(_, on)) => {
                    let left = audio.clear();
                    player.jump(player.at() - left + if on { JUMP } else { -JUMP });
                }
                _ => {}
            }
            if !playing {
                std::thread::sleep(Duration::from_millis(8));
                continue;
            }
            match player.next()? {
                // In parts, for the buttons to be looked at often enough
                Next::Samples(samples) => {
                    if waits.take().is_some_and(|w| w.1) {
                        (shown, there) = (None, false);
                    }
                    samples.chunks(2048).for_each(|s| {
                        audio.write(s);
                    });
                }
                Next::Wait => {
                    let wait = waits.get_or_insert((Instant::now(), false));
                    if wait.0.elapsed() > Duration::from_millis(600) {
                        let first = !std::mem::replace(&mut wait.1, true);
                        match &mut self.menu {
                            Some(menu) if first => menu.show(&Page { title: &fetching, progress: Some(player.filled()), ..Default::default() }),
                            Some(menu) => menu.progress(&fetching, player.filled()),
                            None => unsafe { rfq_progress(c(&fetching).as_ptr(), player.filled() / 100.0) },
                        }
                    }
                    std::thread::sleep(Duration::from_millis(3));
                }
                Next::End => {
                    playing = false;
                    player.jump(0.0);
                }
            }
        }
    }
}
