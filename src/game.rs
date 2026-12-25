//! Playing: loads a game into a core and runs it until the window is closed.
use crate::audio::Audio;
use crate::content;
use crate::core::{state, Core};
use crate::cores::{write_atomic, CoreInfo, Dirs};
use crate::pacing::Pacer;
use crate::settings::{game_key, Settings};
use crate::lobby::Plugged;
use crate::multitap;
use crate::setup::Setup;
use crate::ui::{After, Choice, Game, Ui};
use crate::video::Picture;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

pub enum Outcome {
    Quit,
    /// The user wants to play this instead.
    Open(PathBuf),
}

/// The game's battery-backed memory on disk.
struct SaveFile {
    path: PathBuf,
    written: Vec<u8>,
}

impl SaveFile {
    fn load(core: &mut Core, path: PathBuf) -> Result<SaveFile, String> {
        let ram = core.save_ram();
        match std::fs::read(&path) {
            Ok(saved) => {
                let n = saved.len().min(ram.len());
                ram[..n].copy_from_slice(&saved[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            // Going on would replace it with an empty one.
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        Ok(SaveFile { path, written: ram.to_vec() })
    }

    fn store(&mut self, core: &mut Core) {
        let ram = core.save_ram();
        if ram.is_empty() || ram == self.written {
            return;
        }
        match write_atomic(&self.path, ram) {
            Ok(()) => self.written = ram.to_vec(),
            Err(e) => eprintln!("could not save to {}: {e}", self.path.display()),
        }
    }
}

/// How many states of a game can be kept
const SLOTS: usize = 5;

/// The running game, for the pause menu
struct Running<'a> {
    core: &'a Core,
    info: &'a CoreInfo,
    system: &'a str,
    /// The files of its states, without the number
    states: PathBuf,
}

impl Running<'_> {
    fn slot(&self, slot: usize) -> PathBuf {
        let mut path = self.states.clone().into_os_string();
        path.push(format!(".state{}", slot + 1));
        path.into()
    }
}

impl Game for Running<'_> {
    fn system(&self) -> &str {
        self.system
    }

    fn core(&self) -> &str {
        self.info.id
    }

    fn states(&self) -> Vec<Option<SystemTime>> {
        (0..SLOTS).map(|slot| std::fs::metadata(self.slot(slot)).and_then(|m| m.modified()).ok()).collect()
    }

    fn save_state(&mut self, slot: usize) -> Result<(), String> {
        let (path, data) = (self.slot(slot), self.core.save_state()?);
        path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| write_atomic(&path, &data)).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn load_state(&mut self, slot: usize) -> Result<(), String> {
        let path = self.slot(slot);
        self.core.restore(&std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?)
    }

    fn refresh_options(&mut self) {
        self.core.refresh_options();
    }
}

/// Err if the game could not be started.
pub fn play(ui: &mut dyn Ui, info: &CoreInfo, rom: &Path, system: &str, dirs: &Dirs) -> Result<Outcome, String> {
    let mut core = Core::open(&dirs.core_path(info), dirs, Settings { path: dirs.settings.clone(), game: Some(game_key(system, rom)) }.options(info.id))?;
    let content = content::prepare(rom, &core, &dirs.cache)?;
    let mut screen_open = false;
    let result = play_loaded(ui, &mut core, info, &content.path, rom, system, dirs, &mut screen_open);
    // The game goes before its files do, and while its OpenGL context still exists.
    if screen_open {
        let _ = ui.screen().enter_core();
    }
    if !screen_open && result.is_ok() && state().hw.is_some() {
        // Left before it began. Cores that draw with OpenGL do not expect to end without ever
        // having had it (Mupen64Plus crashes), and this process is about to go anyway.
        std::mem::forget(core);
        return result;
    }
    drop(core);
    state().hw_target = None;
    if screen_open {
        ui.close_screen();
    }
    result
}

/// What the core was told about multitaps, and what its options were before
#[derive(Default)]
struct Wiring {
    ports: Vec<usize>,
    before: Vec<(String, Option<String>)>,
}

impl Wiring {
    fn change(&mut self, core: &Core, new: &Plugged) {
        {
            let mut s = state();
            // Not kept as settings: they are for these players only.
            for (key, value) in self.before.drain(..) {
                s.choose_option(&key, value.as_deref());
            }
            for (key, value) in &new.options {
                self.before.push((key.clone(), s.chosen_option(key)));
                s.choose_option(key, Some(value));
            }
        }
        // As they are when nobody has said anything
        for port in std::mem::take(&mut self.ports).into_iter().filter(|p| !new.devices.iter().any(|d| d.0 == *p)) {
            core.connect(port, 1);
        }
        for (port, device) in &new.devices {
            core.connect(*port, *device);
            self.ports.push(*port);
        }
    }
}

/// Stella knows which games are played with paddles, but does not say so. If plugging them in changes
/// nothing, they were there already.
fn paddles_of(core: &Core) -> Vec<bool> {
    let controllers = state().controllers.clone();
    let Ok(start) = core.save_state() else { return Vec::new() };
    let found = controllers.iter().take(2).enumerate().map(|(port, types)| {
        let Some(paddles) = types.iter().find(|t| t.1 == "Paddles") else { return false };
        core.connect(port, 1);
        let before = core.save_state();
        core.connect(port, paddles.0);
        let same = before.is_ok() && before == core.save_state();
        core.connect(port, 1);
        same
    }).collect();
    if let Err(e) = core.restore(&start) {
        eprintln!("{e}");
    }
    found
}

/// Lets the players take their gamepads. Some: they want something else instead.
fn set_up_pads(ui: &mut dyn Ui, core: &Core, setup: &Setup, wiring: &mut Wiring, settings: &Settings) -> Option<Outcome> {
    match ui.set_up_pads(setup) {
        Choice::Picked(new) => {
            wiring.change(core, &new);
            if let Some(tap) = new.tap.filter(|_| setup.taps.len() > 1) {
                if let Err(e) = settings.set_multitap(&setup.system, &setup.title, tap) {
                    eprintln!("could not keep the multitap: {e}");
                }
            }
            None
        }
        Choice::Open(path) => Some(Outcome::Open(path)),
        Choice::Quit => Some(Outcome::Quit),
    }
}

#[allow(clippy::too_many_arguments)]
fn play_loaded(
    ui: &mut dyn Ui, core: &mut Core, info: &CoreInfo, content: &Path, rom: &Path, system: &str, dirs: &Dirs, screen_open: &mut bool,
) -> Result<Outcome, String> {
    core.load_game(content)?;
    let stem = rom.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut save = SaveFile::load(core, dirs.saves.join(format!("{stem}.srm")))?;
    let settings = Settings::new(dirs.settings.clone());
    let paddles = if system == "a2600" { paddles_of(core) } else { Vec::new() };
    let mut setup = {
        let listed = if matches!(system, "nes" | "megadrive" | "segacd" | "32x") { gamechecker::multitap::of_file(content) } else { None };
        let last = settings.multitap(system, &stem);
        let s = state();
        let taps = multitap::taps(info.id, system, &s.controllers, &s.option_list, listed);
        let tap = multitap::usual(&taps, listed, last.as_deref());
        Setup::new(system, &stem, &s.descriptors, &s.controllers).with_paddles(&paddles).with_taps(taps, tap, &s.controllers)
    };
    let mut wiring = Wiring::default();
    if let Some(outcome) = set_up_pads(ui, core, &setup, &mut wiring, &settings) {
        return Ok(outcome);
    }
    setup.in_game = true;
    let (av, hw, rotation) = {
        let s = state();
        (s.av, s.hw, s.rotation)
    };
    let g = av.geometry;
    let aspect = if g.aspect_ratio > 0.0 { g.aspect_ratio } else { g.base_width.max(1) as f32 / g.base_height.max(1) as f32 };
    ui.open_screen(&format!("{stem} - {}", core.name), system, if rotation % 2 == 1 { 1.0 / aspect } else { aspect }, hw.as_ref())?;
    *screen_open = true;
    if let Some(hw) = &hw {
        let screen = ui.screen();
        state().gl_functions = Some(screen.proc_address());
        let target = screen.create_hw_target(hw, g.max_width, g.max_height)?;
        state().hw_target = Some(target);
        if let Some(reset) = hw.context_reset {
            unsafe { reset() };
        }
    }

    let mut audio = Audio::open(ui.sdl());
    let mut pacer = None;
    let mut frame_started: Option<Instant> = None;
    let mut frames = 0u64;
    let verbose = std::env::var_os("ZANZODO_VERBOSE").is_some();
    let mut report = (Instant::now(), 0);
    // Since the last report, in milliseconds: the longest a frame stayed, and how many were late.
    let (mut longest, mut late) = (0f64, 0);
    let mut was_paused = false;

    let outcome = loop {
        let mut events = ui.poll();
        if events.quit {
            break Outcome::Quit;
        }
        if let Some(path) = events.open {
            break Outcome::Open(path);
        }
        if let Some(place) = events.menu {
            save.store(core);
            let mut game = Running { core, info, system, states: dirs.states.join(info.id).join(&stem) };
            match ui.pause(&mut game, place) {
                Choice::Picked(After::Resume) => {}
                Choice::Picked(After::Reset) => events.reset = true,
                Choice::Picked(After::Gamepads) => events.gamepads = true,
                Choice::Open(path) => break Outcome::Open(path),
                Choice::Quit => break Outcome::Quit,
            }
            was_paused = true;
            events.input = Default::default();
        }
        if events.gamepads {
            save.store(core);
            ui.screen().enter_core()?;
            if let Some(outcome) = set_up_pads(ui, core, &setup, &mut wiring, &settings) {
                break outcome;
            }
            was_paused = true;
            continue;
        }
        if events.retime {
            pacer = None;
        }
        if events.paused {
            if !was_paused {
                save.store(core);
                was_paused = true;
            }
            ui.show_paused()?;
            std::thread::sleep(std::time::Duration::from_millis(16));
            continue;
        }
        if std::mem::take(&mut was_paused) {
            // The pause was not part of the game's time, and may have drawn over its picture.
            state().frame.fresh = true;
            (pacer, frame_started, report) = (None, None, (Instant::now(), frames));
        }
        let video = ui.screen();
        if events.reset {
            video.enter_core()?;
            core.reset();
        }

        // Rates: at the start, and when the display or the core's timing changes.
        let latency = {
            let mut s = state();
            if std::mem::take(&mut s.timing_changed) {
                pacer = None;
            }
            s.min_latency_ms
        };
        audio.set_latency(latency);
        let pacer = pacer.get_or_insert_with(|| {
            let hz = video.display_hz();
            let timing = {
                let mut s = state();
                s.display_hz = if hz > 0.0 { hz } else { 60.0 };
                s.av.timing
            };
            let p = Pacer::new(hz, timing.fps, timing.sample_rate);
            video.set_swap_interval(p.swap_interval());
            audio.set_input_rate(p.input_rate());
            if verbose {
                eprintln!("{:.3} fps, {:.0} Hz sound, display {hz:.3} Hz: swap interval {}", timing.fps, timing.sample_rate, p.swap_interval());
            }
            p
        });

        let (frame_time, buffer_status) = {
            let mut s = state();
            s.input = events.input;
            s.audio.clear();
            (s.frame_time, s.buffer_status)
        };
        let now = Instant::now();
        let previous = frame_started.replace(now);
        if let Some(p) = previous {
            let ms = (now - p).as_secs_f64() * 1000.0;
            longest = longest.max(ms);
            late += (ms > 1500.0 / state().av.timing.fps) as u32;
        }
        if let Some((callback, reference)) = frame_time.and_then(|f| Some((f.callback?, f.reference))) {
            unsafe { callback(previous.map_or(reference, |p| (now - p).as_micros() as i64)) };
        }
        if let Some(callback) = buffer_status {
            let full = audio.occupancy();
            // RetroArch's low-water mark
            unsafe { callback(full.is_some(), full.unwrap_or(0), full.is_some_and(|f| f < 25)) };
        }

        video.enter_core()?;
        core.run();

        let samples = std::mem::take(&mut state().audio);
        let waited = audio.write(&samples);
        {
            let mut s = state();
            s.audio = samples; // keeps its allocation
            let fresh = std::mem::take(&mut s.frame.fresh);
            video.show(&Picture::of(&s, &s.frame, fresh), false)?;
            if s.shutdown {
                break Outcome::Quit;
            }
        }
        if pacer.frame_done(waited) {
            video.set_swap_interval(0);
            audio.set_input_rate(pacer.input_rate());
            if verbose {
                eprintln!("vsync does not hold the game back; using a timer");
            }
        }

        frames += 1;
        if frames == 1 {
            // It works, then.
            let _ = settings.started_with(system, &game_key(system, rom), info.id).map_err(|e| eprintln!("{e}"));
        }
        if frames.is_multiple_of(600) {
            save.store(core); // in case of a crash later
        }
        if verbose && frames - report.1 == 300 {
            eprintln!(
                "{:.3} fps, longest frame {longest:.1} ms, {late} of 300 late, sound buffer {}% full",
                300.0 / report.0.elapsed().as_secs_f64(), audio.occupancy().unwrap_or(0),
            );
            (longest, late) = (0.0, 0);
            report = (Instant::now(), frames);
        }
    };
    save.store(core);
    if let Some(destroy) = hw.and_then(|h| h.context_destroy) {
        ui.screen().enter_core()?;
        unsafe { destroy() };
    }
    Ok(outcome)
}
