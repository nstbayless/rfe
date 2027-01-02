//! `rfe <rom>`: finds out which system the game is for, and plays it.
#[macro_use]
mod text;
mod achievements;
#[cfg(target_os = "android")]
mod android;
mod audio;
mod bios;
mod camera;
mod content;
mod core;
mod artwork;
mod cheats;
mod cartridge;
mod catalog;
mod chart;
mod cores;
#[cfg(any(target_os = "android", test))]
mod coresig;
mod crash;
mod databases;
mod fetches;
mod detect;
mod disk;
mod dns;
mod dual;
mod discover;
#[cfg(feature = "fake-pads")]
mod fakepads;
mod game;
mod gamescope;
mod glyphs;
mod hacks;
mod booklet;
mod cover;
mod manuals;
mod home;
mod input;
mod inspect;
mod leaflet;
mod library;
mod listen;
mod lobby;
mod lockon;
mod look;
mod mappings;
mod masking;
mod menu;
mod multitap;
mod overrides;
mod netplay;
mod pacing;
mod packed;
mod partial;
mod patches;
mod plaza;
mod qt;
mod releases;
mod remote;
mod romanize;
mod scheme;
mod sdl;
mod saves;
mod secrets;
mod settings;
mod setup;
mod cable;
mod shader;
mod stage;
mod stream;
mod stress;
mod touchpad;
mod tree;
mod ui;
mod video;
mod updates;
mod unlock;
mod vfs;
mod warm;
mod webpad;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use ui::{Choice, Ui};

const USAGE: &str = mark!("usage: rfe [--qt | --big-picture] [ROM | URL]
       rfe --http-gamepad URL
       rfe --mappings
       rfe --scan
       rfe --update-databases
       rfe --version

Runs a game with a libretro core. The system is detected from the file. Missing cores can be
downloaded. ROM is a local file, URL an sftp://, ftp:// or ftps:// address.

  --qt                desktop window (default)
  --big-picture       fullscreen gamepad interface (default in Steam's Big Picture mode);
                      without a ROM, shows the library
  --http-gamepad URL  be a gamepad and screen of another rfe, which shows this URL
  --mappings          print all gamepad mappings in the format of mappings.json
  --scan              look through the games folders without opening a window
  --update-databases  download the latest game databases
  --version           print the version

Shortcuts: Ctrl+G gamepad setup, F11 fullscreen, Esc suspend menu (big picture). Holding
Select+Start for 5 seconds, the Guide button (outside of Steam), or R4 and L4 together also
opens the suspend menu (adjustable in the settings).

Files:
  $XDG_CONFIG_HOME/rfe           settings.json, layouts.json, mappings.json (custom mappings),
                                     cores, system (BIOS), saves, states, shaders (.glslp)
  $XDG_CACHE_HOME/rfe/remote     cache of remote games (4 GiB by default)
  $XDG_CACHE_HOME/rfe/databases  downloaded game databases
  $XDG_CACHE_HOME/rfe/crash.log  details of crashes
  $XDG_DATA_HOME/rfe/kept        remote games with \"Keep\" enabled
  $XDG_DATA_HOME/rfe/hacks       hacks by game: <ROM name without parentheses>/*.ips, ...

SFTP uses the ssh client and its configuration (~/.ssh). file:// treats a local folder as remote.

RFE_VERBOSE=1 prints the core's log and frame timing.");

#[derive(Debug, PartialEq)]
struct Args {
    /// None: whatever suits how this was started.
    big_picture: Option<bool>,
    rom: Option<PathBuf>,
    /// To be an HTTP gamepad: of this address, or "scan" for a QR code
    gamepad_of: Option<String>,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let mut parsed = Args { big_picture: None, rom: None, gamepad_of: None };
    let mut only_files = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") if !only_files => only_files = true,
            Some("--big-picture") if !only_files => parsed.big_picture = Some(true),
            Some("--qt") if !only_files => parsed.big_picture = Some(false),
            Some(qt::GAMEPAD_OF) if !only_files => {
                let of = args.next().ok_or_else(|| t!("{option} needs an address", option = qt::GAMEPAD_OF))?;
                parsed.gamepad_of = Some(of.to_string_lossy().into_owned());
            }
            Some(option) if !only_files && option.starts_with('-') => return Err(t!("unknown option {option}", option)),
            _ if parsed.rom.is_some() => return Err(t!("only one game can be specified").into()),
            _ => parsed.rom = Some(arg.into()),
        }
    }
    Ok(parsed)
}

#[cfg_attr(target_os = "android", allow(dead_code))]
fn main() -> ExitCode {
    start(std::env::args_os().collect())
}

/// `args` with the program's name first. On Android src/android.rs calls it.
fn start(args: Vec<OsString>) -> ExitCode {
    if let Some(code) = remote::answer_ssh() {
        return code;
    }
    if args.iter().skip(1).any(|a| a == "-h" || a == "--help") {
        println!("{}", text::of(USAGE));
        return ExitCode::SUCCESS;
    }
    if args.get(1).is_some_and(|a| a == "--version") {
        println!("rfe {}", releases::VERSION);
        return ExitCode::SUCCESS;
    }
    if args.get(1).is_some_and(|a| a == "--update-databases") {
        let result = cores::Dirs::from_env().and_then(|dirs| databases::update(&dirs, &mut |m| eprintln!("{m}")));
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rfe: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.get(1).is_some_and(|a| a == "--scan") {
        let result = cores::Dirs::from_env().map_err(|e| vec![e]).and_then(|dirs| library::scan(&dirs, &mut |m| eprintln!("{m}")));
        return match result {
            Ok(found) => {
                println!("{found}");
                ExitCode::SUCCESS
            }
            Err(problems) => {
                problems.iter().for_each(|p| eprintln!("rfe: {p}"));
                ExitCode::FAILURE
            }
        };
    }
    if args.get(1).is_some_and(|a| a == fetches::FETCH) {
        let mut rest = args.iter().skip(2).map(PathBuf::from);
        let (Some(file), Some(game)) = (rest.next(), rest.next()) else { return ExitCode::from(2) };
        return fetches::run(file, game);
    }
    if args.get(1).is_some_and(|a| a == core::OPTIONS_OF) {
        return core::print_options(args.get(2).map(|a| a.to_string_lossy().into_owned()).unwrap_or_default());
    }
    if args.get(1).is_some_and(|a| a == "--mappings") {
        return match cores::Dirs::from_env() {
            Ok(dirs) => {
                mappings::load(&dirs.mappings);
                mappings::set_confirm(settings::Settings::new(dirs.settings.clone()).confirm());
                println!("{}", mappings::everything());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("rfe: {e}");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(not(target_os = "android"))]
    let as_started = args.clone();
    let args = match parse(args.into_iter().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("rfe: {e}\n\n{}", text::of(USAGE));
            return ExitCode::from(2);
        }
    };
    #[cfg(not(target_os = "android"))]
    releases::apply(&as_started);
    let big_picture = args.big_picture.unwrap_or_else(|| ui::steam_big_picture(|name| std::env::var(name).ok()));
    cover::find_menu();
    library::begin();
    if let Some(of) = args.gamepad_of {
        return match be_gamepad(&of) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rfe: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let next = run(big_picture, args.rom);
    if cover::has_menu() {
        // Another game takes this one's place; all else is for the main screen, whose process waits.
        let words = match &next {
            Ok(Next::Play(..)) if cfg!(target_os = "android") => Some(serde_json::json!({ "home": "" })),
            Ok(Next::Play(..)) => None,
            Ok(Next::Home(problem)) => Some(serde_json::json!({ "home": problem })),
            Ok(Next::Leave) => Some(serde_json::json!({ "leave": true })),
            Err(e) => Some(serde_json::json!({ "home": e })),
        };
        if let Some(mut words) = words {
            words["used"] = qt::LAST_USED.lock().unwrap_or_else(|e| e.into_inner()).as_str().into();
            words["scanned"] = library::FINISHED.load(std::sync::atomic::Ordering::Relaxed).into();
            words["link"] = netplay::play::LEFT.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            words["scanning"] = library::is_unfinished().into();
            cover::part(&words);
            return ExitCode::SUCCESS;
        }
    }
    match next {
        Ok(Next::Leave) => ExitCode::SUCCESS,
        Ok(next) => {
            // Cores are not made to be started twice in one process, so each game gets a new one.
            #[cfg(not(target_os = "android"))]
            use std::os::unix::process::CommandExt;
            let e = command(big_picture, next).map(|mut command| {
                match big_picture.then(cover::leave).flatten() {
                    Some(cover) => command.env(cover::COVER, cover),
                    None => command.env_remove(cover::COVER),
                };
                cover::hand_on_menu();
                // Android has no exec for an app; there a game always goes back to the main screen (below).
                #[cfg(target_os = "android")]
                return std::io::Error::other(format!("{:?}", command.arg("cannot be started")));
                #[cfg(not(target_os = "android"))]
                command.exec()
            });
            eprintln!("rfe: cannot restart: {e:?}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("rfe: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A window that is only an HTTP gamepad of another rfe
fn be_gamepad(of: &str) -> Result<(), String> {
    let dirs = cores::Dirs::from_env()?;
    dirs.create().map_err(|e| t!("cannot create data folders: {e}", e))?;
    qt::Qt::new(&dirs, None, true)?.be_gamepad(&dirs, of);
    Ok(())
}

/// Another process of rfe, for what comes next
fn command(big_picture: bool, next: Next) -> std::io::Result<std::process::Command> {
    let mut command = std::process::Command::new(cores::program()?);
    #[cfg(not(target_os = "android"))]
    command.env(releases::STARTED, "1");
    command.env_remove(HOW).arg(if big_picture { "--big-picture" } else { "--qt" }).env_remove(FROM_HOME).env_remove(PROBLEM).env_remove(STATE);
    command.env(qt::PRIMARY, qt::LAST_USED.lock().unwrap_or_else(|e| e.into_inner()).as_str());
    for (name, set) in [(library::SCANNING, library::is_unfinished()), (library::SCANNED, library::FINISHED.load(std::sync::atomic::Ordering::Relaxed))] {
        if set {
            command.env(name, "1");
        } else {
            command.env_remove(name);
        }
    }
    match next {
        Next::Play(rom, from_home, how) => {
            if !how.is_empty() {
                command.env(HOW, how);
            }
            if let Some(state) = saves::LOAD.lock().unwrap_or_else(|e| e.into_inner()).take() {
                command.env(STATE, state);
            }
            if from_home {
                command.env(FROM_HOME, "1");
            }
            command.arg("--").arg(rom);
        }
        Next::Home(problem) => {
            command.env(PROBLEM, problem.replace('\0', ""));
            if std::env::var_os(FROM_HOME).is_some() {
                command.env(FROM_HOME, "1");
            }
        }
        Next::Leave => {}
    }
    Ok(command)
}

/// The main screen, and the games that are chosen there: each is a process of its own, as cores are not made to be
/// started twice in one. This one stays, so that it can keep what is to outlast a game, such as a connection.
fn at_home(mut big_picture: bool, dirs: &cores::Dirs) -> Result<Next, String> {
    let mut problem = std::env::var(PROBLEM).unwrap_or_default();
    let mut back = std::env::var_os(FROM_HOME).is_some();
    netplay::parcel::clean(dirs);
    let mut lobby: Option<netplay::lobby::Lobby> = None;
    let mut from_window = false;
    loop {
        // While a game runs nothing of it is left: that has the gamepads and the sound for itself.
        let mut qt = qt::Qt::new(dirs, None, big_picture)?;
        (qt.netplay, qt.from_window) = (lobby.take(), from_window);
        let chosen = if big_picture { qt.choose_at_home(dirs, &problem, back) } else { qt.choose_in_window(dirs, &problem) };
        let launch;
        (lobby, launch) = qt.take_netplay();
        if qt.wants_other_mode {
            big_picture = !big_picture;
            (from_window, back) = (big_picture, false);
            problem.clear();
            continue;
        }
        let Some(rom) = chosen else { return Ok(Next::Leave) };
        let name = rom.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let next = Next::Play(rom, true, std::mem::take(&mut qt.how));
        drop(qt);
        let start = |mut command: std::process::Command| {
            command.env_remove(netplay::play::START);
            launch.iter().for_each(|l| { command.env(netplay::play::START, &l.start); });
            cover::Guest::start(command, launch.as_ref().map(|l| l.files.clone()).unwrap_or_default())
        };
        let mut guest = match command(big_picture, next).and_then(start) {
            Ok(guest) => guest,
            Err(e) => {
                if let (Some(lobby), true) = (&mut lobby, launch.is_some()) {
                    lobby.back(Some(&serde_json::Value::Null));
                }
                (problem, back) = (t!("cannot start {game}: {e}", game = name, e), true);
                continue;
            }
        };
        let Ok(words) = qt::sit_out(&mut guest) else { return Ok(Next::Leave) };
        guest.is_over();
        if let (Some(lobby), true) = (&mut lobby, launch.is_some()) {
            lobby.back(words.as_ref().map(|w| &w["link"]));
        }
        problem = match &words {
            Some(words) if words["leave"] == true => return Ok(Next::Leave),
            Some(words) => words["home"].as_str().unwrap_or_default().to_string(),
            None => t!("{game} ended unexpectedly.", game = name),
        };
        if let Some(words) = words {
            if let Some(used) = words["used"].as_str().filter(|u| !u.is_empty()) {
                *qt::LAST_USED.lock().unwrap_or_else(|e| e.into_inner()) = used.to_string();
            }
            library::now(words["scanned"] == true, words["scanning"] == true);
        }
        back = true;
    }
}

/// Set for a game that was chosen on the main screen: it is where to go afterwards. And then for the main screen, which
/// begins on the page of that game.
const FROM_HOME: &str = "RFE_FROM_MAIN_SCREEN";
/// What the main screen should say first
const PROBLEM: &str = "RFE_PROBLEM";

/// How a game from a server is to be played: `AS_IS`, or `STREAM` and its system. Otherwise its newest version is
/// fetched first.
const HOW: &str = "RFE_HOW";
/// The save state to start with: a file in the folder of its core
const STATE: &str = "RFE_STATE";
pub const AS_IS: &str = "as is";
pub const STREAM: &str = "stream:";

/// What comes after this process's part
enum Next {
    Leave,
    /// Was it chosen on the main screen? And `HOW`
    Play(PathBuf, bool, String),
    /// The main screen, with what went wrong
    Home(String),
}

fn run(big_picture: bool, rom: Option<PathBuf>) -> Result<Next, String> {
    if let Err(e) = cores::take_over() {
        eprintln!("rfe: {e}");
    }
    let dirs = cores::Dirs::from_env()?;
    dirs.create().map_err(|e| t!("cannot create data folders: {e}", e))?;
    crash::watch(&dirs.cache);
    #[cfg(not(target_os = "android"))]
    releases::begin(&dirs);
    let from_home = std::env::var_os(FROM_HOME).is_some();
    let Some(rom) = rom else {
        return at_home(big_picture, &dirs);
    };
    library::go_on(&dirs);
    // One from a server is fetched first, which needs the window to show how far that is.
    let mut window = None;
    // The library knows its system. To find that out again, all of an archive would have to be unpacked.
    let is_archive = ["7z", "zip"].contains(&gamechecker::readers::ext_of(&rom.to_string_lossy()).as_str());
    let listed = if from_home && is_archive { library::entry_of(&dirs, &rom).map(|g| g.system) } else { None };
    let mut rom = rom;
    let how = std::env::var(HOW).unwrap_or_default();
    let locked_on = lockon::parts_of(&how);
    let mut streamed = how.strip_prefix(STREAM).filter(|_| remote::is_remote(&rom)).map(String::from);
    if remote::is_remote(&rom) {
        let mut qt = qt::Qt::new(&dirs, None, big_picture)?;
        let old = (how == AS_IS).then(|| warm::Warm::new(&dirs, 0).as_it_is(&rom)).flatten();
        let mut brought = match old {
            Some(old) => Ok(Some(old)),
            None => match &streamed {
                Some(system) => qt.stream(&dirs, &rom, system),
                None => qt.bring(&dirs, &rom),
            },
        };
        if let Some(system) = qt.how.strip_prefix(STREAM).map(String::from) {
            brought = qt.stream(&dirs, &rom, &system);
            streamed = Some(system);
        }
        rom = match brought {
            Ok(Some(copy)) => copy,
            Ok(None) if from_home && !qt.closing => return Ok(Next::Home(String::new())),
            Ok(None) => return Ok(Next::Leave),
            Err(e) => {
                eprintln!("rfe: {e}");
                return Ok(Next::Home(e));
            }
        };
        window = Some(qt);
    }
    // Two cartridges as one
    let mut copies = Vec::new();
    if let Some(parts) = &locked_on {
        let mut files = Vec::new();
        for part in parts {
            if !remote::is_remote(part) {
                files.push(part.clone());
                continue;
            }
            if window.is_none() {
                window = Some(qt::Qt::new(&dirs, None, big_picture)?);
            }
            let qt = window.as_mut().expect("made just now");
            match qt.bring(&dirs, part) {
                Ok(Some(copy)) => {
                    copies.push(copy.clone());
                    files.push(copy);
                }
                Ok(None) if from_home && !qt.closing => return Ok(Next::Home(String::new())),
                Ok(None) => return Ok(Next::Leave),
                Err(e) => {
                    eprintln!("rfe: {e}");
                    return Ok(Next::Home(e));
                }
            }
        }
        if let Err(e) = lockon::begin(&rom, &files) {
            eprintln!("rfe: {e}");
            return Ok(Next::Home(e));
        }
        streamed = Some(lockon::SYSTEM.into());
    }
    // Before the window, so that a mistake does not flash up a black screen.
    let agreed = netplay::play::Start::from_env()?;
    if let Some(fd) = agreed.as_ref().and_then(|s| s.memory) {
        lockon::begin_with(&rom, content::Memory::given(fd)?);
    }
    let known = streamed.or(agreed.as_ref().map(|s| s.system.clone()).filter(|s| !s.is_empty())).or(listed);
    let system = match known.map_or_else(|| detect::detect(&rom), |id| Ok(detect::named(&id))) {
        Ok(system) => system,
        Err(e) if big_picture && !from_home => return Err(e),
        Err(e) => {
            eprintln!("rfe: {e}");
            return Ok(Next::Home(e));
        }
    };
    let fetched = window.is_some();
    let mut qt = match window {
        Some(qt) => qt,
        None => qt::Qt::new(&dirs, Some(&rom), big_picture)?,
    };
    qt.plays(settings::game_key(&system.id, &rom));
    qt.from_home = from_home;
    let played = play(&mut qt, &dirs, &rom, &system);
    stream::close(&dirs, qt.cache_limit());
    if fetched {
        // The game may be more than the cache is to hold.
        let warm = warm::Warm::new(&dirs, qt.cache_limit());
        if locked_on.is_none() { warm.close(&rom) } else { copies.iter().for_each(|c| warm.close(c)) }
    }
    match played {
        Ok(None) if from_home && !qt.closing => Ok(Next::Home(String::new())),
        Err(e) if from_home && !qt.closing => Ok(Next::Home(e)),
        // The others are not to lose the connection: it goes back to the main screen first.
        Ok(Some(_)) if agreed.is_some() && from_home => Ok(Next::Home(String::new())),
        // Opened during a game: the way back stays the same.
        Ok(Some(next)) => {
            // The same one again
            let how = if locked_on.is_some() && next == rom { how } else { String::new() };
            Ok(Next::Play(next, from_home, how))
        }
        next => next.map(|_| Next::Leave),
    }
}

/// Returns the game to play next, if the user opened another.
fn play(ui: &mut dyn Ui, dirs: &cores::Dirs, rom: &Path, system: &detect::Detected) -> Result<Option<PathBuf>, String> {
    let known = cores::for_system(&system.id);
    if known.is_empty() {
        return Err(t!("no core available for {system}", system = system.name));
    }
    cores::can_start(&system.id, rom)?;
    let mut failed: Vec<&str> = Vec::new();
    let mut problem = String::new();
    let mut choose = false;
    // It only works with its own core.
    let mut state = std::env::var_os(STATE).map(PathBuf::from).filter(|s| s.is_file());
    let its_core = state.as_ref().and_then(|s| known.iter().find(|c| s.parent().is_some_and(|p| p.ends_with(c.id)) && dirs.core_path(c).exists()));
    let settings = settings::Settings::new(dirs.settings.clone());
    let key = settings::game_key(&system.id, rom);
    let file = lockon::called(rom).unwrap_or_else(|| rom.file_name().unwrap_or_default().to_string_lossy().into_owned());
    let title = format!("{file}\n{}", system.name);
    // In netplay everyone has the host's, and nothing is asked: the lobby saw to all that it needs.
    let agreed = netplay::play::Start::from_env()?.map(|s| s.core).filter(|c| !c.is_empty());
    if let Some(core) = agreed {
        let core = cores::by_id(&core).ok_or_else(|| t!("no core available for {system}", system = system.name))?;
        return match game::play(ui, core, rom, &system.id, dirs, None)? {
            game::Outcome::Open(path) => Ok(Some(path)),
            game::Outcome::Quit => Ok(None),
        };
    }
    'core: loop {
        let installed = cores::for_game(&settings, &system.id, &key, |c| !failed.contains(&c.id) && dirs.core_path(c).exists());
        let installed = its_core.filter(|_| state.is_some()).or(installed);
        let core = match installed.filter(|_| problem.is_empty() && !std::mem::take(&mut choose)) {
            Some(core) => core,
            None => {
                let question = ui::Question {
                    title: file.to_string(),
                    text: if problem.is_empty() { String::new() } else { t!("BIOS folder: {folder}. Alternatively, select another core:", folder = dirs.system.display()) },
                    problem: std::mem::take(&mut problem),
                    failed: failed.clone(),
                    system: system.id.clone(),
                    rom: rom.into(),
                };
                match ui.choose_core(dirs, question) {
                    Choice::Picked(core) => core,
                    Choice::Open(path) => return Ok(Some(path)),
                    Choice::Quit => return Ok(None),
                }
            }
        };
        match ui.bring_support(dirs, core) {
            Ok(true) => {}
            Ok(false) => return Ok(None),
            // Most games work without them.
            Err(e) => eprintln!("rfe: {e}"),
        }
        // One in the library is used by itself.
        let trouble = match ui.bring_bios(dirs, core, &system.id, rom) {
            Ok(()) => String::new(),
            Err(e) => {
                eprintln!("rfe: {e}");
                format!("{e}\n\n")
            }
        };
        loop {
            let missing = dirs.missing_bios(core, &system.id, rom);
            if missing.is_empty() {
                break;
            }
            let mut lines = vec![t!("Retry"), t!("Start anyway")];
            if known.len() > 1 {
                lines.push(t!("Change core"));
            }
            match ui.ask_for_bios(&title, &(trouble.clone() + &bios_request(core, &missing, dirs)), &lines, &|| dirs.missing_bios(core, &system.id, rom).is_empty()) {
                Choice::Picked(0) => {}
                Choice::Picked(1) => break,
                Choice::Picked(_) => {
                    choose = true;
                    continue 'core;
                }
                Choice::Open(path) => return Ok(Some(path)),
                Choice::Quit => return Ok(None),
            }
        }
        stream::settle(dirs, settings.cache_limits());
        match game::play(ui, core, rom, &system.id, dirs, state.take().filter(|_| its_core.is_some_and(|c| c.id == core.id))) {
            Ok(game::Outcome::Quit) => return Ok(None),
            Ok(game::Outcome::Open(path)) => return Ok(Some(path)),
            Err(e) => {
                eprintln!("{}: {e}", core.name);
                failed.push(core.id);
                // No other core can do more without the keys.
                if system.id == "3ds" && unlock::Unlocked::open(rom, || unlock::Keys::find(dirs)).is_err() {
                    failed.extend(known.iter().map(|c| c.id));
                }
                let said = core::state().messages.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join("\n");
                problem = format!("{e}\n{said}").trim().to_string();
            }
        }
    }
}

/// Also makes the folders it names.
fn bios_request(core: &cores::CoreInfo, missing: &[cores::Bios], dirs: &cores::Dirs) -> String {
    let mut text = t!("Missing BIOS file for {core}. Add it to:\n{folder}", core = core.name, folder = dirs.system.display());
    for files in missing {
        text += if files.len() > 1 { "\n\n" } else { "\n" };
        if files.len() > 1 {
            text += t!("One of:");
        }
        for (name, what) in *files {
            if let Some((folder, _)) = name.rsplit_once('/') {
                let _ = std::fs::create_dir_all(dirs.system.join(folder));
            }
            text += &if what.is_empty() { format!("\n{name}") } else { format!("\n{name} ({})", text::of(what)) };
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let parse = |args: &[&str]| parse(args.iter().map(OsString::from));
        let args = |big_picture, rom: Option<&str>| Ok(Args { big_picture, rom: rom.map(PathBuf::from), gamepad_of: None });
        assert_eq!(parse(&[]), args(None, None));
        assert_eq!(parse(&["a.nes"]), args(None, Some("a.nes")));
        assert_eq!(parse(&["--big-picture", "a.nes"]), args(Some(true), Some("a.nes")));
        assert_eq!(parse(&["a.nes", "--qt"]), args(Some(false), Some("a.nes")));
        assert_eq!(parse(&["--", "--qt"]), args(None, Some("--qt")));
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["a", "b"]).is_err());
    }
}
