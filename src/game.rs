//! Playing: loads a game into a core and runs it until the window is closed.
use crate::achievements::{Account, Lockstep, Overlay, Popup, Session, Speed};
use crate::audio::Audio;
use crate::overrides::{Overrides, SHOW_FPS};
use crate::content;
use crate::core::{state, Core};
use crate::cores::{write_atomic, CoreInfo, Dirs};
use crate::menu::Sounds;
use crate::netplay::consoles::{self, Consoles};
use crate::netplay::play::{self, Playing, Start, Tuning};
use crate::netplay::seats;
use crate::pacing::{CatchUp, Pacer};
use crate::saves;
use crate::secrets::Secrets;
use crate::settings::{game_key, Settings};
use crate::lobby::Plugged;
use crate::multitap;
use crate::setup::Setup;
use crate::stress::Stress;
use crate::ui::{After, Choice, Game, Ui};
use crate::video::Picture;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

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

    /// With the host's, in netplay
    fn replace(&mut self, core: &mut Core, saved: &[u8]) {
        let ram = core.save_ram();
        let n = saved.len().min(ram.len());
        ram[..n].copy_from_slice(&saved[..n]);
    }

    fn store(&mut self, core: &mut Core) {
        let ram = core.save_ram();
        if ram.is_empty() || ram == self.written {
            return;
        }
        // The stress test's have a folder of their own.
        let folder = self.path.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(|e| e.to_string());
        match folder.and_then(|()| write_atomic(&self.path, ram).map_err(|e| e.to_string())) {
            Ok(()) => self.written = ram.to_vec(),
            Err(e) => eprintln!("could not save to {}: {e}", self.path.display()),
        }
    }
}

/// If the last state was saved or loaded, or the game started or reset, longer ago, a state is only loaded if the user is sure.
const PROGRESS: Duration = Duration::from_secs(3 * 60);

/// The running game, for the pause menu
struct Running<'a> {
    core: &'a Core,
    info: &'a CoreInfo,
    system: &'a str,
    rom: &'a Path,
    dirs: &'a Dirs,
    /// The files of its states, without the number
    states: &'a Path,
    /// The slot of the save data
    slot: usize,
    achievements: &'a mut Option<Session>,
    /// Others play as well, and would not have the same state.
    netplay: bool,
    stress: Option<&'a mut Stress>,
    /// What is not as in the settings now, and not to be saved
    overrides: &'a mut Overrides,
    settings: &'a Settings,
    /// See `PROGRESS`.
    kept: &'a mut Instant,
}

/// Counts the frames that are shown.
#[derive(Default)]
struct Counter {
    since: Option<Instant>,
    frames: u32,
    text: Option<String>,
}

impl Counter {
    /// One more. Every second there is another number: "45.3/60". `target`: how many there should be
    fn frame(&mut self, now: Instant, target: f64) {
        let since = *self.since.get_or_insert(now);
        let passed = now.saturating_duration_since(since).as_secs_f64();
        if passed >= 1.0 {
            let target = format!("{target:.1}");
            self.text = Some(format!("{:.1}/{}", self.frames as f64 / passed, target.trim_end_matches(".0")));
            (self.since, self.frames) = (Some(now), 0);
        }
        self.frames += 1;
    }

    /// The time until the next frame does not count.
    fn pause(&mut self) {
        (self.since, self.frames) = (None, 0);
    }
}

/// Where the time goes in netplay and stress tests, for the log
#[derive(Default)]
struct Costs {
    since: Option<Instant>,
    /// Since when the others are waited for
    waits: Option<Instant>,
    waited: Duration,
    /// How long each frame took by itself, in ms
    frames: Vec<f64>,
    left_out: u32,
}

impl Costs {
    const EVERY: Duration = Duration::from_secs(10);

    fn waited(&mut self, now: Instant) {
        self.waits.get_or_insert(now);
    }

    /// One was run, and took from `begun` to `done`. Now and then: what there is to say
    fn frame(&mut self, begun: Instant, done: Instant, left_out: bool) -> Option<String> {
        let since = *self.since.get_or_insert(begun);
        self.waited += self.waits.take().map_or(Duration::ZERO, |w| begun - w);
        self.frames.push((done - begun).as_secs_f64() * 1000.0);
        self.left_out += left_out as u32;
        let passed = done - since;
        if passed < Costs::EVERY {
            return None;
        }
        let mut all = std::mem::take(self);
        all.frames.sort_by(f64::total_cmp);
        let at = |share: f64| all.frames[((all.frames.len() - 1) as f64 * share) as usize];
        Some(format!("{:.1} frames a second, half take under {:.1} ms, 95% under {:.1}, the longest {:.1}; {} pictures left out; waited {:.0} ms for the others",
            all.frames.len() as f64 / passed.as_secs_f64(), at(0.5), at(0.95), at(1.0), all.left_out, all.waited.as_secs_f64() * 1000.0))
    }
}

fn load_state(core: &Core, stress: Option<&mut Stress>, achievements: &mut Option<Session>, path: &Path) -> Result<(), String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Some(session) = achievements {
        session.may_load_state()?;
    }
    match stress {
        Some(stress) => stress.load_state(core, data)?,
        None => core.restore(&data)?,
    }
    if let Some(session) = achievements {
        session.set_progress(std::fs::read(saves::progress_of(path)).ok());
    }
    Ok(())
}

impl Game for Running<'_> {
    fn system(&self) -> &str {
        self.system
    }

    fn rom(&self) -> &Path {
        self.rom
    }

    fn dirs(&self) -> &Dirs {
        self.dirs
    }

    fn core(&self) -> &str {
        self.info.id
    }

    fn states(&self) -> Vec<Option<SystemTime>> {
        (0..saves::STATES).map(|slot| std::fs::metadata(saves::state(self.states, slot)).and_then(|m| m.modified()).ok()).collect()
    }

    fn save_state(&mut self, slot: usize, picture: Option<Vec<u8>>) -> Result<(), String> {
        let data = self.stress.as_ref().map_or_else(|| self.core.save_state(), |s| s.save_state(self.core))?;
        let progress = self.achievements.as_ref().map(Session::progress).unwrap_or_default();
        saves::store_state(&saves::state(self.states, slot), &data, &progress, self.slot, picture.as_deref())?;
        *self.kept = Instant::now();
        Ok(())
    }

    fn has_progress(&self) -> bool {
        !self.netplay && self.kept.elapsed() > PROGRESS
    }

    fn load_state(&mut self, slot: usize) -> Result<(), String> {
        if self.netplay {
            return Err(t!("Not available in netplay.").into());
        }
        load_state(self.core, self.stress.as_deref_mut(), self.achievements, &saves::state(self.states, slot))?;
        *self.kept = Instant::now();
        Ok(())
    }

    fn consoles(&self) -> Option<(usize, usize)> {
        self.stress.as_ref().map(|s| s.consoles())
    }

    fn turn_console(&mut self, up: bool) {
        self.stress.iter_mut().for_each(|s| s.turn(up));
    }

    fn shows_fps(&self) -> bool {
        self.overrides.setting(SHOW_FPS).map_or_else(|| self.settings.shows_fps(), |o| o.value)
    }

    fn show_fps(&mut self, on: bool) -> Result<(), String> {
        if self.overrides.change(SHOW_FPS, on) { Ok(()) } else { self.settings.set_shows_fps(on) }
    }

    fn overrides(&self) -> &Overrides {
        self.overrides
    }

    fn tuning(&self) -> Option<Tuning> {
        self.stress.as_ref().map(|s| s.tuning()).or_else(play::tuning)
    }

    fn tune(&mut self, rollback: u64, delay: Option<u64>) {
        match &mut self.stress {
            Some(stress) => stress.tune(rollback, delay.unwrap_or(0)),
            None => play::tune(rollback, delay),
        }
    }

    fn refresh_options(&mut self) {
        self.core.refresh_options();
    }

    fn achievements(&mut self) -> Option<&mut Session> {
        self.achievements.as_mut()
    }
}

/// Err if the game could not be started. `load`: the state to start with
pub fn play(ui: &mut dyn Ui, info: &CoreInfo, rom: &Path, system: &str, dirs: &Dirs, load: Option<PathBuf>) -> Result<Outcome, String> {
    crate::crash::running(&format!("{} | {system} | {}", info.id, rom.display()));
    let netplay = Start::from_env()?;
    // All have the host's options, and only the host keeps what the game saves.
    let mut own;
    let mut dirs = dirs;
    if let Some(folder) = netplay.as_ref().and_then(|n| n.saves.clone()) {
        own = dirs.clone();
        (own.saves, own.states) = (folder.join("saves"), folder.join("states"));
        for d in [&own.saves, &own.states] {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        dirs = &own;
    }
    // What it has of the host's: its BIOS files
    let mut with_bios;
    if let Some(folder) = netplay.as_ref().and_then(|n| n.bios.clone()) {
        with_bios = dirs.clone();
        with_bios.system = folder;
        dirs = &with_bios;
    }
    let mut options: std::collections::HashMap<_, _> = match &netplay {
        Some(n) => n.options.clone().into_iter().collect(),
        None => Settings { path: dirs.settings.clone(), game: Some(game_key(system, rom)) }.options(info.id),
    };
    if let Some(n) = &netplay {
        let mut s = state();
        s.username = n.players.iter().find(|p| p.id == n.me).and_then(|p| std::ffi::CString::new(p.name.as_str()).ok());
        s.rolls_back = n.rollback > 0 && !n.packets;
    }
    let test = Settings::new(dirs.settings.clone()).stress_test();
    let mut stress = if netplay.is_none() && test.on { Some(Stress::prepare(test, info, dirs)?) } else { None };
    let mut overrides = match (&netplay, &stress) {
        (Some(n), _) => n.overrides.clone(),
        (_, Some(s)) => s.overrides(info.id),
        _ => Overrides::default(),
    };
    options.extend(overrides.values());
    let each = netplay.as_ref().filter(|n| n.each).and_then(|n| n.folder.clone());
    crate::unlock::expect(system, rom);
    let mut core = match (&netplay, &each) {
        (Some(n), Some(folder)) => {
            crate::netplay::clock::begin(n.time);
            // What the core itself finds and writes. What the game saves is still kept where it always is.
            let bare = Dirs { saves: consoles::folder_of(folder, crate::core::CONSOLES)?, ..dirs.clone() };
            Core::open(&dirs.core_path(info), &bare, options.clone())?
        }
        _ => Core::open(&dirs.core_path(info), dirs, options.clone())?,
    };
    let hacks = match netplay.as_ref().and_then(|n| n.hacks.clone()) {
        Some(hosts) => hosts,
        None => crate::hacks::active(&Settings::new(dirs.settings.clone()), dirs, system, rom),
    };
    // Flycast reads archives too, but only those with arcade games.
    let whole = !hacks.is_empty() || system == "dreamcast";
    let name = crate::lockon::called(rom).unwrap_or_else(|| rom.file_name().unwrap_or_default().to_string_lossy().into_owned());
    let Some(mut content) = content::prepare(rom, &core, &dirs.cache, whole, &mut |part| !ui.unpacking(&name, part))? else { return Ok(Outcome::Quit) };
    let mut patched = None;
    if !hacks.is_empty() {
        if crate::stream::is_active() {
            return Err(t!("Games with hacks cannot be streamed.").into());
        }
        let made;
        (content, made) = crate::hacks::patch(content, system, rom, &hacks, &dirs.cache)?;
        patched = Some(made.result);
        if let Err(e) = saves::record(dirs, &game_key(system, rom), &made) {
            eprintln!("{e}");
        }
    }
    if system == "3ds" && !crate::stream::is_active() {
        crate::unlock::begin(dirs, info.id, &mut content)?;
    }
    // Achievements are of the game that is played.
    let played = if hacks.is_empty() && !content.is_memory() { rom.to_path_buf() } else { content.path.clone() };
    if crate::stream::is_active() {
        match crate::cores::streams(info.id) {
            None if crate::inspect::is_on_disc(system, rom) => return Err(t!("{core} does not support disc streaming.", core = info.name)),
            None => return Err(t!("{core} does not support cartridge streaming.", core = info.name)),
            Some(crate::cores::Streams::WithScheme) => content.path = format!("{}{}", crate::vfs::SCHEME, content.path.display()).into(),
            Some(crate::cores::Streams::Always) => {}
        }
    }
    let others = match (&netplay, &each) {
        (Some(n), Some(folder)) => Some(Consoles::open(&n.players, n.me, &consoles::With { core: &dirs.core_path(info), dirs, options: &options, game: &content.path, folder })?),
        _ => None,
    };
    if let Some(stress) = &mut stress {
        stress.open(&dirs.core_path(info), dirs, &options, &content.path)?;
    }
    let mut screen_open = false;
    let everyone = netplay.as_ref().map(|n| n.players.clone()).unwrap_or_default();
    let with = match (netplay, others) {
        (Some(start), others) => With::Others(start, others),
        _ => With::Nobody(stress),
    };
    let mut elsewhere = None;
    let mut result = play_loaded(ui, &mut core, info, &content.path, [rom, &played], system, dirs, &mut screen_open, (patched, load), with, &mut elsewhere, &mut overrides);
    if let (Some((settled, plugged)), Some(folder)) = (elsewhere, &each) {
        // Its console was opened as this device's own. Now it has to be the same one as at that player's device.
        if state().hw.is_some() { std::mem::forget(core) } else { drop(core) }
        let players: Vec<_> = settled.used.iter().filter_map(|id| everyone.iter().find(|p| p.id == *id)).cloned().collect();
        state().username = players.iter().find(|p| p.id == settled.console).and_then(|p| std::ffi::CString::new(p.name.as_str()).ok());
        // What that player saves is not for this device to keep.
        let mut theirs = dirs.clone();
        (theirs.saves, theirs.states) = (folder.join("saves"), folder.join("states"));
        for d in [&theirs.saves, &theirs.states] {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        // The library that was used once stays loaded, with what it remembers.
        let library = folder.join(format!("core-own{}", std::env::consts::DLL_SUFFIX));
        std::fs::copy(dirs.core_path(info), &library).map_err(|e| format!("{}: {e}", library.display()))?;
        let bare = Dirs { saves: consoles::folder_of(folder, crate::core::CONSOLES)?, ..dirs.clone() };
        core = Core::open(&library, &bare, options.clone())?;
        let others = Consoles::open(&players, settled.console, &consoles::With { core: &dirs.core_path(info), dirs, options: &options, game: &content.path, folder })?;
        result = play_loaded(ui, &mut core, info, &content.path, [rom, &played], system, &theirs, &mut screen_open, (patched, None), With::Settled(settled, plugged, others), &mut None, &mut overrides);
    }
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

/// Who else plays
enum With {
    Nobody(Option<Stress>),
    /// Who has which gamepads may not be known yet.
    Others(Start, Option<Consoles>),
    /// It is, and this device's players are at another player's console.
    Settled(seats::Settled, Plugged, Consoles),
}

/// What the core was told about multitaps, and what its options were before
#[derive(Default)]
struct Wiring {
    /// All of what was plugged in last
    last: Plugged,
    ports: Vec<usize>,
    before: Vec<(String, Option<String>)>,
}

impl Wiring {
    fn change(&mut self, core: &Core, new: &Plugged) {
        self.last = new.clone();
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

/// For a console in a thread of its own
pub fn wire(core: &Core, new: &Plugged) {
    thread_local!(static WIRING: std::cell::RefCell<Wiring> = std::cell::RefCell::default());
    WIRING.with_borrow_mut(|w| w.change(core, new));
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
    ui: &mut dyn Ui, core: &mut Core, info: &CoreInfo, content: &Path, [rom, played]: [&Path; 2], system: &str, dirs: &Dirs, screen_open: &mut bool,
    (patched, mut load): (Option<u32>, Option<PathBuf>), with: With, elsewhere: &mut Option<(seats::Settled, Plugged)>, overrides: &mut Overrides,
) -> Result<Outcome, String> {
    if crate::stream::is_active() {
        let name = rom.file_name().unwrap_or_default().to_string_lossy();
        let (loaded, go_on) = crate::stream::with_idle(|| ui.loading(&name), || core.load_game(content));
        if !go_on {
            return Ok(Outcome::Quit);
        }
        loaded?;
    } else {
        core.load_game(content)?;
    }
    let stem = rom.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let slot = saves::slot_to_play(dirs, system, rom, patched);
    let usual = saves::file(dirs, rom, patched, slot);
    let file = if let With::Nobody(Some(test)) = &with { test.save_file(core, &usual, 0) } else { usual.clone() };
    let mut save = SaveFile::load(core, file)?;
    let states = saves::states(dirs, rom, patched, info.id);
    let settings = Settings::new(dirs.settings.clone());
    let paddles = if system == "a2600" { paddles_of(core) } else { Vec::new() };
    let mut setup = {
        let listed = if matches!(system, "nes" | "megadrive" | "segacd" | "32x") { gamechecker::multitap::of_file(content) } else { None };
        let last = settings.multitap(system, &stem);
        let s = state();
        let taps = multitap::taps(info.id, system, &s.controllers, &s.option_list, listed);
        let tap = multitap::usual(&taps, listed, last.as_deref());
        Setup::new(system, &stem, &s.descriptors, &s.controllers).with_core(info.id).with_paddles(&paddles).with_taps(taps, tap, &s.controllers)
    };
    let mut wiring = Wiring::default();
    let is_guest = matches!(&with, With::Others(start, _) | With::Settled(seats::Settled { start, .. }, ..) if !start.is_host());
    let mut stress = None;
    let (mut netplay, left) = match with {
        With::Settled(mut settled, plugged, others) => {
            // Nobody was heard while the consoles were opened.
            settled.link.wait_for(Some(seats::PATIENCE));
            wiring.change(core, &plugged);
            if let Some(saved) = settled.each_saved.get(&settled.console) {
                save.replace(core, saved);
            }
            (Some(Playing::begin(settled, core, Some(others))?), None)
        }
        With::Others(start, others) if start.sets_up => {
            let (me, each) = (start.me, start.each);
            let saved = core.save_ram().to_vec();
            let (left, taking) = seats::during(start, saved, || set_up_pads(ui, core, &setup, &mut wiring, &settings))?;
            if left.is_some() {
                *play::LEFT.lock().unwrap_or_else(|e| e.into_inner()) = Some(taking.give_up());
                (None, left)
            } else {
                let settled = taking.done();
                if each && settled.console != me {
                    *elsewhere = Some((settled, std::mem::take(&mut wiring.last)));
                    return Ok(Outcome::Quit);
                }
                if let Some(saved) = &settled.saved {
                    save.replace(core, saved);
                }
                (Some(Playing::begin(settled, core, others)?), None)
            }
        }
        With::Others(start, _) => {
            let mut playing = Playing::new(start, core)?;
            let left = playing.during(core, None, || set_up_pads(ui, core, &setup, &mut wiring, &settings));
            (Some(playing), left)
        }
        With::Nobody(test) => {
            stress = test;
            stress.iter_mut().try_for_each(|s| s.begin(core, &usual))?;
            let left = set_up_pads(ui, core, &setup, &mut wiring, &settings);
            stress.iter_mut().try_for_each(|s| s.plug_in(&wiring.last))?;
            (None, left)
        }
    };
    if let Some(outcome) = left {
        netplay.iter_mut().for_each(|n| n.stop(core));
        return Ok(outcome);
    }
    setup.in_game = true;
    let (av, hw, rotation) = {
        let s = state();
        (s.av, s.hw, s.rotation)
    };
    let g = av.geometry;
    let aspect = if g.aspect_ratio > 0.0 { g.aspect_ratio } else { g.base_width.max(1) as f32 / g.base_height.max(1) as f32 };
    ui.open_screen(&format!("{} - {}", crate::lockon::called(rom).unwrap_or(stem), core.name), system, if rotation % 2 == 1 { 1.0 / aspect } else { aspect }, hw.as_ref())?;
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
    let verbose = std::env::var_os("RFE_VERBOSE").is_some();
    let mut report = (Instant::now(), 0);
    // Since the last report, in milliseconds: the longest a frame stayed, and how many were late.
    let (mut longest, mut late) = (0f64, 0);
    let mut samples = Vec::new();
    let (mut catch_up, mut costs) = (CatchUp::default(), Costs::default());
    let mut was_paused = false;
    let mut kept = Instant::now();
    let secrets = Secrets { path: dirs.secrets.clone() };
    let mut achievements: Option<Session> = None;
    let mut chime = None;
    let mut lost = false;
    let mut queued = Instant::now();
    // What there is to say without an account
    let mut notices: Option<Overlay> = None;
    let mut changes = None;
    let (mut shows_fps, mut counter) = (false, Counter::default());
    // How many frames netplay had run again until the last one
    let mut again = 0;
    let cheats = if crate::cheats::does_cheats(info.id) { crate::cheats::active(&settings, system, rom) } else { Vec::new() };
    let mut cheating = false;
    // It cannot be opened yet, in hardcore mode.
    let mut menu = None;

    let outcome = loop {
        let mut events = ui.poll();
        if std::mem::take(&mut lost) {
            events.menu.get_or_insert(crate::ui::Place::Main);
        }
        if changes.replace(crate::settings::changes()) != Some(crate::settings::changes()) {
            shows_fps = settings.shows_fps();
            audio.set_masks(settings.masks_popping());
            ui.screen().arrangement = settings.dual_screen(system);
            // Not in netplay: others press buttons as well, and a frame may be run more than once.
            let account = Account::load(&secrets).filter(|_| settings.achievements() && netplay.is_none() && stress.is_none());
            if achievements.as_ref().map(|a| &a.account) != account.as_ref() {
                achievements.take().into_iter().for_each(Session::finish);
                ui.screen().set_layers(Vec::new());
                achievements = Session::start(&settings, &secrets, core, system, played, dirs.cache.join("boxes"));
                if achievements.is_some() && chime.is_none() {
                    chime = Sounds::load(ui.sdl()).map_err(|e| eprintln!("{e}")).ok();
                }
            } else if let Some(session) = &mut achievements {
                session.follow(&settings);
            }
        }
        if let Some(session) = &mut achievements {
            events.reset |= session.wants_reset();
            menu = events.menu.take().or(menu);
            if menu.is_some() && session.can_pause() {
                events.menu = menu.take();
            }
            events.paused = events.paused && (was_paused || session.can_pause());
        }
        if events.quit {
            break Outcome::Quit;
        }
        if let Some(path) = events.open {
            break Outcome::Open(path);
        }
        if let Some(n) = &mut netplay {
            // The host's menu opens once the game is paused for everybody. For the others it goes on behind their menu.
            menu = events.menu.take().or(menu);
            if n.is_deserted() {
                menu = Some(crate::ui::Place::Alone);
            }
            n.pause(menu.is_some() || events.paused);
            events.paused = false;
            if menu.is_some() && (!n.may_pause() || n.is_paused() || n.is_stuck()) {
                events.menu = menu.take();
            }
            if std::mem::take(&mut events.reset) {
                n.reset();
            }
        }
        if let Some(place) = events.menu {
            save.store(core);
            stress.iter_mut().for_each(Stress::store);
            let mut game = Running { core, info, system, rom, dirs, states: &states, slot, achievements: &mut achievements, netplay: netplay.as_ref().is_some_and(|n| !n.is_alone()), stress: stress.as_mut(), overrides, settings: &settings, kept: &mut kept };
            let choice = match &mut netplay {
                Some(n) => {
                    let before = play::options();
                    let goes_on = !n.may_pause();
                    let mut ran = || {
                        std::mem::swap(&mut state().audio, &mut samples);
                        // It would wait for room, and nothing else is to wait here.
                        if audio.occupancy().is_none_or(|full| full < 75) {
                            audio.write(&samples);
                        }
                        samples.clear();
                    };
                    let choice = n.during(core, goes_on.then_some(&mut ran as &mut dyn FnMut()), || ui.pause(&mut game, place));
                    n.share_options(&before);
                    n.pause(false);
                    choice
                }
                None => {
                    let before = play::options();
                    let choice = ui.pause(&mut game, place);
                    stress.iter_mut().try_for_each(|s| s.share_options(&before))?;
                    choice
                }
            };
            match choice {
                Choice::Picked(After::Resume) => {}
                Choice::Picked(After::Reset) => match &mut netplay {
                    // For everybody, in the same step
                    Some(n) => n.reset(),
                    None => events.reset = true,
                },
                Choice::Picked(After::Gamepads) => events.gamepads = true,
                Choice::Open(path) => break Outcome::Open(path),
                Choice::Quit => break Outcome::Quit,
            }
            was_paused = true;
            events.input = Default::default();
        }
        if events.gamepads && netplay.is_none() {
            save.store(core);
            stress.iter_mut().for_each(Stress::store);
            ui.screen().enter_core()?;
            if let Some(outcome) = set_up_pads(ui, core, &setup, &mut wiring, &settings) {
                break outcome;
            }
            stress.iter_mut().try_for_each(|s| s.plug_in(&wiring.last))?;
            was_paused = true;
            continue;
        }
        if events.retime {
            pacer = None;
        }
        if events.paused {
            if !was_paused {
                save.store(core);
                stress.iter_mut().for_each(Stress::store);
                was_paused = true;
            }
            if let Some(session) = &mut achievements {
                session.go_on(false);
                let video = ui.screen();
                video.set_layers(session.layers(video.size(), video.beside()));
            }
            ui.show_paused()?;
            std::thread::sleep(std::time::Duration::from_millis(16));
            continue;
        }
        if std::mem::take(&mut was_paused) {
            // The pause was not part of the game's time, and may have drawn over its picture.
            state().frame.fresh = true;
            state().audio.clear();
            audio.resume();
            (pacer, frame_started, report) = (None, None, (Instant::now(), frames));
            counter.pause();
            catch_up.rest();
            costs = Costs::default();
        }
        let video = ui.screen();
        if events.reset {
            video.enter_core()?;
            match &mut stress {
                Some(stress) => stress.reset(core)?,
                None => core.reset(),
            }
            achievements.iter_mut().for_each(Session::was_reset);
            kept = Instant::now();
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
            // Every device has to do the same in netplay.
            unsafe { callback(previous.filter(|_| netplay.is_none() && stress.is_none()).map_or(reference, |p| (now - p).as_micros() as i64)) };
        }
        if let Some(callback) = buffer_status {
            let full = audio.occupancy();
            // RetroArch's low-water mark
            unsafe { callback(full.is_some(), full.unwrap_or(0), full.is_some_and(|f| f < 25)) };
        }

        video.enter_core()?;
        // Some cores have to have begun.
        if frames == 3 {
            if let Some(Err(e)) = load.take().map(|file| load_state(core, stress.as_mut(), &mut achievements, &file)) {
                eprintln!("{e}");
                match &mut achievements {
                    Some(session) => session.say(t!("Load State"), &e),
                    None => notices.get_or_insert_with(|| Overlay::new(dirs.cache.join("boxes"))).push(Popup { title: t!("Load State").into(), about: e, ..Default::default() }),
                }
            }
        }
        // Hardcore mode is without them.
        let allowed = !cheats.is_empty() && netplay.is_none() && !achievements.as_ref().is_some_and(Session::is_hardcore);
        if std::mem::replace(&mut cheating, allowed) != allowed {
            let codes: &[String] = if allowed { &cheats } else { &[] };
            core.set_cheats(codes);
            stress.iter_mut().try_for_each(|s| s.set_cheats(codes))?;
        }
        match &mut netplay {
            None => match &mut stress {
                None => core.run(),
                Some(stress) => {
                    let input = std::mem::take(&mut state().input);
                    stress.frame(core, input)?;
                    while let Some(news) = stress.news() {
                        let (title, about) = news.split_once('\n').unwrap_or((&news, ""));
                        notices.get_or_insert_with(|| Overlay::new(dirs.cache.join("boxes"))).push(Popup { title: title.into(), about: about.into(), ..Default::default() });
                    }
                }
            },
            Some(n) => {
                let input = std::mem::take(&mut state().input);
                let frame = n.frame(core, input)?;
                while let Some(news) = n.news() {
                    notices.get_or_insert_with(|| Overlay::new(dirs.cache.join("boxes"))).push(Popup { title: news, ..Default::default() });
                }
                if frame == play::Frame::Ahead {
                    // That is not to be caught up on.
                    frame_started = None;
                    catch_up.wait_longer(pacer.speed());
                    std::thread::sleep(pacer.skip());
                    continue;
                }
                if frame == play::Frame::Waiting {
                    // Little by little: it goes on as soon as it can.
                    frame_started = None;
                    costs.waited(now);
                    if !n.is_stuck() {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        continue;
                    }
                    // Then it is also said for whom.
                    let video = ui.screen();
                    video.set_layers(notices.as_mut().map(|o| o.layers(video.size(), video.beside())).unwrap_or_default());
                    ui.show_paused()?;
                    std::thread::sleep(std::time::Duration::from_millis(16));
                    continue;
                }
            }
        }
        if crate::stream::was_lost() {
            // Without the server it cannot go on. The menu lets the user wait, or leave.
            lost = true;
        }
        for (title, about) in std::mem::take(&mut events.news) {
            match &mut achievements {
                Some(session) => session.say(&title, &about),
                None => notices.get_or_insert_with(|| Overlay::new(dirs.cache.join("boxes"))).push(Popup { title, about, ..Default::default() }),
            }
        }
        if let Some(done) = crate::stream::news() {
            match &mut achievements {
                Some(session) => session.say(&done, t!("Download complete")),
                None => notices.get_or_insert_with(|| Overlay::new(dirs.cache.join("boxes"))).push(Popup { title: done, about: t!("Download complete").into(), ..Default::default() }),
            }
        }
        // Those that wait are downloaded while something else is played, but not at the cost of a game that is streamed.
        if queued.elapsed() > Duration::from_secs(2) {
            queued = Instant::now();
            if !crate::stream::is_active() {
                crate::fetches::go_on(dirs);
            }
        }
        counter.frame(Instant::now(), state().av.timing.fps);
        let lockstep = match (&stress, &netplay) {
            (Some(stress), _) => Some(stress.lockstep()),
            (_, Some(n)) => n.lockstep().map(|(delay, all)| {
                let before = std::mem::replace(&mut again, all.unwrap_or(0));
                (delay, all.map(|all| all.checked_sub(before).unwrap_or(all)))
            }),
            _ => None,
        };
        let lockstep = lockstep.map(|(delay, again)| Lockstep { delay, again });
        let fps = counter.text.clone().filter(|_| overrides.setting(SHOW_FPS).map_or(shows_fps, |o| o.value)).map(|text| Speed { text, lockstep });
        match &mut achievements {
            Some(session) => session.show_fps(fps),
            None if fps.is_some() => notices.get_or_insert_with(|| Overlay::new(dirs.cache.join("boxes"))).fps(fps),
            None => notices.iter_mut().for_each(|o| o.fps(None)),
        }
        if let Some(notices) = notices.as_mut().filter(|_| achievements.is_none()) {
            video.set_layers(notices.layers(video.size(), video.beside()));
        }
        if let Some(session) = &mut achievements {
            session.go_on(true);
            video.set_layers(session.layers(video.size(), video.beside()));
            if session.wants_chime() {
                chime.iter().for_each(Sounds::chime);
            }
        }

        // Some cores (Dolphin) deliver sound from a thread of theirs, also between their frames: nothing
        // that comes while the last is written may be lost.
        std::mem::swap(&mut state().audio, &mut samples);
        let waited = audio.write(&samples);
        samples.clear();
        let done = Instant::now();
        // Not in a stress test, which is to show how fast the device is.
        let leaves_out = match &netplay {
            Some(n) if n.is_paused() => {
                catch_up.rest();
                false
            }
            Some(n) => catch_up.leaves_out(done, pacer.speed(), n.may_catch_up()),
            None => false,
        };
        if netplay.is_some() || stress.is_some() {
            if let Some(costs) = costs.frame(now, done, leaves_out) {
                eprintln!("rfe: {}: {costs}", if stress.is_some() { "stress test" } else { "netplay" });
            }
        }
        {
            let mut s = state();
            if !leaves_out {
                let fresh = std::mem::take(&mut s.frame.fresh);
                video.show(&Picture::of(&s, &s.frame, fresh), false)?;
            }
            if s.shutdown {
                break Outcome::Quit;
            }
        }
        if !leaves_out && pacer.frame_done(waited) {
            video.set_swap_interval(0);
            audio.set_input_rate(pacer.input_rate());
            if verbose {
                eprintln!("vsync does not hold the game back; using a timer");
            }
        }

        frames += 1;
        if frames == 1 {
            crate::library::rest();
            // It works, then.
            // What the host uses is not what this user usually does.
            let _ = if is_guest { Ok(()) } else { settings.started_with(system, &game_key(system, rom), info.id) }.map_err(|e| eprintln!("{e}"));
        }
        if frames.is_multiple_of(600) {
            save.store(core); // in case of a crash later
            stress.iter_mut().for_each(Stress::store);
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
    netplay.iter_mut().for_each(|n| n.stop(core));
    save.store(core);
    stress.iter_mut().for_each(Stress::store);
    achievements.into_iter().for_each(Session::finish);
    if let Some(destroy) = hw.and_then(|h| h.context_destroy) {
        ui.screen().enter_core()?;
        unsafe { destroy() };
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting_frames() {
        let start = Instant::now();
        let mut counter = Counter::default();
        let mut run = |from: f64, fps: f64, target: f64| {
            (0..=(fps * 1.1) as u32).for_each(|n| counter.frame(start + Duration::from_secs_f64(from + n as f64 / fps), target));
            counter.pause();
            counter.text.clone().unwrap()
        };
        assert_eq!(run(0.0, 45.0, 60.0), "45.0/60");
        // After a pause of 100 seconds
        assert_eq!(run(100.0, 59.8, 59.83), "59.8/59.8");
        assert_eq!(run(200.0, 60.0, 59.97), "60.0/60");
    }
}
