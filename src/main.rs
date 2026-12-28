//! `rfe <rom>`: finds out which system the game is for, and plays it.
#[macro_use]
mod text;
mod achievements;
#[cfg(target_os = "android")]
mod android;
mod audio;
mod bios;
mod content;
mod core;
mod artwork;
mod cheats;
mod cores;
#[cfg(any(target_os = "android", test))]
mod coresig;
mod crash;
mod databases;
mod fetches;
mod detect;
mod disk;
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
mod library;
mod listen;
mod lobby;
mod look;
mod mappings;
mod menu;
mod multitap;
mod pacing;
mod partial;
mod patches;
mod plaza;
mod qt;
mod remote;
mod scheme;
mod sdl;
mod saves;
mod secrets;
mod settings;
mod setup;
mod shader;
mod stage;
mod stream;
mod tree;
mod ui;
mod video;
mod updates;
mod vfs;
mod warm;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use ui::{Choice, Ui};

const USAGE: &str = mark!("usage: rfe [--qt | --big-picture] [ROM | URL]
       rfe --mappings
       rfe --update-databases

Runs a game with a libretro core. The system is detected from the file. Missing cores can be
downloaded. ROM is a local file, URL an sftp://, ftp:// or ftps:// address.

  --qt                desktop window (default)
  --big-picture       fullscreen gamepad interface (default in Steam's Big Picture mode);
                      without a ROM, shows the library
  --mappings          print all gamepad mappings in the format of mappings.json
  --update-databases  download the latest game databases

Shortcuts: Ctrl+G gamepad setup, F11 fullscreen, Esc pause menu (big picture). Holding
Select+Start for 5 seconds, or the Guide button (outside of Steam), also opens the pause menu
(adjustable in the settings).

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
}

fn parse(args: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let mut parsed = Args { big_picture: None, rom: None };
    let mut only_files = false;
    for arg in args {
        match arg.to_str() {
            Some("--") if !only_files => only_files = true,
            Some("--big-picture") if !only_files => parsed.big_picture = Some(true),
            Some("--qt") if !only_files => parsed.big_picture = Some(false),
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
                println!("{}", mappings::everything());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("rfe: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let args = match parse(args.into_iter().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("rfe: {e}\n\n{}", text::of(USAGE));
            return ExitCode::from(2);
        }
    };
    let big_picture = args.big_picture.unwrap_or_else(|| ui::steam_big_picture(|name| std::env::var(name).ok()));
    match run(big_picture, args.rom) {
        Ok(Next::Leave) => ExitCode::SUCCESS,
        Ok(next) => {
            // Cores are not made to be started twice in one process, so each game gets a new one.
            let mut env: Vec<(&str, Option<String>)> = vec![(HOW, None), (FROM_HOME, None), (PROBLEM, None), (STATE, None)];
            env.push((qt::PRIMARY, Some(qt::LAST_USED.lock().unwrap_or_else(|e| e.into_inner()).clone())));
            env.push((library::SCANNING, library::is_unfinished().then(|| "1".into())));
            if library::FINISHED.load(std::sync::atomic::Ordering::Relaxed) {
                env.push((library::SCANNED, Some("1".into())));
            }
            let mut arguments: Vec<OsString> = vec![if big_picture { "--big-picture" } else { "--qt" }.into()];
            match next {
                Next::Play(rom, from_home, how) => {
                    if !how.is_empty() {
                        env.push((HOW, Some(how)));
                    }
                    if let Some(state) = saves::LOAD.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        env.push((STATE, Some(state.to_string_lossy().into_owned())));
                    }
                    if from_home {
                        env.push((FROM_HOME, Some("1".into())));
                    }
                    arguments.extend(["--".into(), rom.into_os_string()]);
                }
                Next::Home(problem) => {
                    env.push((PROBLEM, Some(problem.replace('\0', ""))));
                    if std::env::var_os(FROM_HOME).is_some() {
                        env.push((FROM_HOME, Some("1".into())));
                    }
                }
                Next::Leave => {}
            }
            // Android's activities take turns themselves; there is no display to keep a window on.
            env.push((cover::COVER, (big_picture && !cfg!(target_os = "android")).then(cover::leave).flatten()));
            let e = restart(arguments, &env);
            eprintln!("rfe: cannot restart: {e:?}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("rfe: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Starts rfe again with these arguments, and the variables of `env` set (Some) or removed (None).
/// Only returns on failure.
#[cfg(not(target_os = "android"))]
fn restart(arguments: Vec<OsString>, env: &[(&str, Option<String>)]) -> Result<std::convert::Infallible, std::io::Error> {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new(std::env::current_exe()?);
    for (name, value) in env {
        match value {
            Some(value) => drop(command.env(name, value)),
            None => drop(command.env_remove(name)),
        }
    }
    Err(command.args(arguments).exec())
}

/// Android has no exec for an app: a new activity, in another process, takes over (src/android.rs).
#[cfg(target_os = "android")]
fn restart(arguments: Vec<OsString>, env: &[(&str, Option<String>)]) -> Result<std::convert::Infallible, String> {
    android::restart(arguments, env)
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
    let from_home = std::env::var_os(FROM_HOME).is_some();
    let Some(rom) = rom else {
        let mut qt = qt::Qt::new(&dirs, None, big_picture)?;
        let problem = std::env::var(PROBLEM).unwrap_or_default();
        let chosen = if big_picture { qt.choose_at_home(&dirs, &problem, from_home) } else { qt.choose_in_window(&dirs, &problem) };
        return Ok(chosen.map_or(Next::Leave, |rom| Next::Play(rom, true, qt.how)));
    };
    library::go_on(&dirs);
    // One from a server is fetched first, which needs the window to show how far that is.
    let mut window = None;
    let mut rom = rom;
    let how = std::env::var(HOW).unwrap_or_default();
    let mut streamed = how.strip_prefix(STREAM).filter(|_| remote::is_remote(&rom)).map(String::from);
    if remote::is_remote(&rom) {
        let mut qt = qt::Qt::new(&dirs, None, big_picture)?;
        let old = (how == AS_IS).then(|| warm::Warm::new(&dirs, 0).as_it_is(&rom)).flatten();
        let mut brought = match old {
            Some(old) => Ok(Some(old)),
            None if streamed.is_some() => qt.stream(&dirs, &rom),
            None => qt.bring(&dirs, &rom),
        };
        if let Some(system) = qt.how.strip_prefix(STREAM) {
            streamed = Some(system.into());
            brought = qt.stream(&dirs, &rom);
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
    // Before the window, so that a mistake does not flash up a black screen.
    let system = match streamed.map_or_else(|| detect::detect(&rom), |id| Ok(detect::named(&id))) {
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
        warm::Warm::new(&dirs, qt.cache_limit()).close(&rom);
    }
    match played {
        Ok(None) if from_home && !qt.closing => Ok(Next::Home(String::new())),
        Err(e) if from_home && !qt.closing => Ok(Next::Home(e)),
        // Opened during a game: the way back stays the same.
        Ok(Some(rom)) => Ok(Next::Play(rom, from_home, String::new())),
        next => next.map(|_| Next::Leave),
    }
}

/// Returns the game to play next, if the user opened another.
fn play(ui: &mut dyn Ui, dirs: &cores::Dirs, rom: &Path, system: &detect::Detected) -> Result<Option<PathBuf>, String> {
    let known = cores::for_system(&system.id);
    if known.is_empty() {
        return Err(t!("no core available for {system}", system = system.name));
    }
    let mut failed: Vec<&str> = Vec::new();
    let mut problem = String::new();
    let mut choose = false;
    // It only works with its own core.
    let mut state = std::env::var_os(STATE).map(PathBuf::from).filter(|s| s.is_file());
    let its_core = state.as_ref().and_then(|s| known.iter().find(|c| s.parent().is_some_and(|p| p.ends_with(c.id)) && dirs.core_path(c).exists()));
    let settings = settings::Settings::new(dirs.settings.clone());
    let key = settings::game_key(&system.id, rom);
    let file = rom.file_name().unwrap_or_default().to_string_lossy();
    let title = format!("{file}\n{}", system.name);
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
                    // Those that failed stay, at the end: the cause may be mended by now.
                    cores: known.iter().filter(|c| !failed.contains(&c.id)).chain(known.iter().filter(|c| failed.contains(&c.id))).collect(),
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
        let args = |big_picture, rom: Option<&str>| Ok(Args { big_picture, rom: rom.map(PathBuf::from) });
        assert_eq!(parse(&[]), args(None, None));
        assert_eq!(parse(&["a.nes"]), args(None, Some("a.nes")));
        assert_eq!(parse(&["--big-picture", "a.nes"]), args(Some(true), Some("a.nes")));
        assert_eq!(parse(&["a.nes", "--qt"]), args(Some(false), Some("a.nes")));
        assert_eq!(parse(&["--", "--qt"]), args(None, Some("--qt")));
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["a", "b"]).is_err());
    }
}
