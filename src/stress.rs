//! The stress test: what netplay would cost this device, without anybody else. Several consoles at once (one of them has the
//! gamepads, the picture and the sound), each frame done as if all input came late, and input held back.
use crate::core::{state, state_of, Core, Frame, Geometry, Input};
use crate::cores::{CoreInfo, Dirs};
use crate::lobby::Plugged;
use crate::netplay::consoles::{Consoles, With};
use crate::netplay::play::{self, Player};
use crate::netplay::{clock, rules};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};

pub use crate::netplay::consoles::MOST as MOST_CONSOLES;
/// Frames of rollback, and of delay
pub const MOST_FRAMES: u64 = 32;
/// What each console is told that its user is called
const NAMES: [&str; MOST_CONSOLES] = ["rfeOne", "rfeTwo", "rfeThree", "rfeFour"];

/// As it is in the settings
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Test {
    pub on: bool,
    pub consoles: u64,
    pub rollback: u64,
    pub delay: u64,
}

/// What is shown of a console
struct Picture {
    frame: Frame,
    geometry: Geometry,
    rotation: u32,
}

/// One that is under way
pub struct Stress {
    test: Test,
    settles: bool,
    connects: bool,
    /// Besides the one that is always there
    others: Option<Consoles>,
    folder: PathBuf,
    /// Which console has the gamepads, the picture and the sound
    shown: usize,
    /// It was another one until now.
    switched: bool,
    /// Of the first console, while another one is shown in its place
    own: Option<Picture>,
    back: Back,
    held: VecDeque<Input>,
    news: VecDeque<String>,
}

/// The states to go back to
#[derive(Default)]
struct Back {
    /// From before each frame, beginning with the first one whose input is not known yet
    states: VecDeque<Vec<u8>>,
}

impl Back {
    /// One frame more. The input counts for the frame `rollback` frames ago: that is done again, and all since. As in
    /// netplay, what is not known yet is taken to be the same.
    fn step<M>(&mut self, machine: &mut M, rollback: u64, settles: bool, save: impl Fn(&mut M) -> Result<Vec<u8>, String>, load: impl Fn(&mut M, &[u8]) -> Result<(), String>, run: impl Fn(&mut M, bool)) -> Result<(), String> {
        let again = self.states.len();
        if let Some(first) = self.states.front() {
            load(machine, first)?;
        }
        self.states.clear();
        for n in 0..=again {
            let state = save(machine)?;
            if settles {
                load(machine, &state)?;
            }
            self.states.push_back(state);
            run(machine, n == again);
        }
        while self.states.len() as u64 > rollback {
            self.states.pop_front();
        }
        Ok(())
    }
}

impl Stress {
    /// For before the core is opened: what netplay tells it as well. `options`: the user's
    pub fn prepare(test: Test, info: &CoreInfo, dirs: &Dirs, options: &mut HashMap<String, String>) -> Result<Stress, String> {
        let can = rules::abilities(info.id);
        let mut test = test;
        let mut news = VecDeque::new();
        // Netplay does not go back further with it either: the game would break.
        if can.most_rollback < crate::netplay::session::MOST_ROLLBACK && test.rollback > can.most_rollback {
            test.rollback = can.most_rollback;
            news.push_back(if can.most_rollback == 0 { t!("{core} does not support rollback.", core = info.name) } else { t!("{core}: at most {n} frames of rollback", core = info.name, n = can.most_rollback) });
        }
        let several = test.consoles > 1;
        if several && crate::stream::is_active() {
            return Err(t!("Streamed games can only run on one console. Change this in the stress test's settings.").into());
        }
        let connects = several && can.each.is_some();
        // Among them is that the console takes the name.
        options.extend(can.options);
        if connects {
            options.extend(can.each.unwrap_or_default());
            clock::begin(clock::now());
        }
        {
            let mut s = state();
            (s.rolls_back, s.only_software) = (test.rollback > 0, several);
            s.username = std::ffi::CString::new(NAMES[0]).ok();
        }
        let folder = dirs.cache.join("stress-test");
        let _ = std::fs::remove_dir_all(&folder);
        news.push_front(format!("{}\n{}", t!("Stress test"), test.about()));
        Ok(Stress { test, settles: can.settles, connects, others: None, folder, shown: 0, switched: false, own: None, back: Back::default(), held: VecDeque::new(), news })
    }

    /// Opens the other consoles, once the first one is there.
    pub fn open(&mut self, core: &Path, dirs: &Dirs, options: &HashMap<String, String>, game: &Path) -> Result<(), String> {
        if self.test.consoles < 2 {
            return Ok(());
        }
        std::fs::create_dir_all(&self.folder).map_err(|e| format!("{}: {e}", self.folder.display()))?;
        let players: Vec<Player> = (0..self.test.consoles as u8).map(|id| Player { id, name: NAMES[id as usize].into(), colour: [0; 3], slots: 1 << id }).collect();
        self.others = Some(Consoles::open(&players, 0, &With { core, dirs, options, game, folder: &self.folder })?);
        Ok(())
    }

    /// The game is loaded: the others begin with what the first one has saved.
    pub fn begin(&mut self, core: &mut Core) -> Result<(), String> {
        let saved = core.save_ram().to_vec();
        let Some(others) = &self.others else { return Ok(()) };
        if self.connects && core.has_packets() {
            return others.connect(core, &(1..self.test.consoles as u8).map(|id| (id, saved.clone())).collect::<BTreeMap<_, _>>());
        }
        others.others(move |core| {
            let ram = core.save_ram();
            let n = saved.len().min(ram.len());
            ram[..n].copy_from_slice(&saved[..n]);
        })
    }

    pub fn plug_in(&mut self, plugged: &Plugged) -> Result<(), String> {
        let plugged = plugged.clone();
        self.forget();
        self.others(move |core| crate::game::wire(core, &plugged))
    }

    fn others(&self, what: impl Fn(&mut Core) + Clone + Send + 'static) -> Result<(), String> {
        self.others.as_ref().map_or(Ok(()), |o| o.others(what))
    }

    /// Something has changed that the states from before know nothing of.
    fn forget(&mut self) {
        self.back = Back::default();
    }

    /// One frame of each console
    pub fn frame(&mut self, core: &Core, input: Input) -> Result<(), String> {
        self.held.push_back(input);
        let input = if self.held.len() as u64 > self.test.delay { self.held.pop_front() } else { None }.unwrap_or_default();
        // It goes on with its own picture.
        if let Some(own) = self.own.take() {
            let mut s = state();
            (s.frame, s.av.geometry, s.rotation) = (own.frame, own.geometry, own.rotation);
        }
        let (shown, others) = (self.shown, self.others.as_ref());
        let run = |_: &mut (), seen: bool| match others {
            Some(others) => others.run_one(core, shown, &input, seen),
            None => {
                (state().input, state().unseen) = (input.clone(), !seen);
                core.run();
                state().unseen = false;
            }
        };
        if self.test.rollback == 0 {
            run(&mut (), true);
        } else {
            let save = |_: &mut ()| others.map_or_else(|| core.save_state(), |o| o.save(core));
            let load = |_: &mut (), state: &[u8]| others.map_or_else(|| core.restore(state), |o| o.load(core, state));
            self.back.step(&mut (), self.test.rollback, self.settles, save, load, run)?;
        }
        self.show();
        Ok(())
    }

    /// Puts the picture and the sound of the console that is shown where the first one's are.
    fn show(&mut self) {
        let switched = std::mem::take(&mut self.switched);
        let mut s = state();
        if let Some(others) = self.others.as_ref().filter(|_| self.shown > 0) {
            let mut other = state_of(others.place(self.shown));
            if self.own.is_none() {
                self.own = Some(Picture { frame: std::mem::take(&mut s.frame), geometry: s.av.geometry, rotation: s.rotation });
            }
            let fresh = std::mem::take(&mut other.frame.fresh);
            s.frame.rgba.clone_from(&other.frame.rgba);
            (s.frame.width, s.frame.height, s.frame.hw, s.frame.fresh) = (other.frame.width, other.frame.height, false, fresh);
            (s.av.geometry, s.rotation) = (other.av.geometry, other.rotation);
            s.audio = std::mem::take(&mut other.audio);
        }
        s.frame.fresh |= switched;
    }

    /// Which console is shown, and how many there are
    pub fn consoles(&self) -> (usize, usize) {
        (self.shown, self.test.consoles as usize)
    }

    pub fn turn(&mut self, up: bool) {
        let (shown, count) = self.consoles();
        if count < 2 {
            return;
        }
        self.shown = (shown + if up { 1 } else { count - 1 }) % count;
        self.switched = true;
        if let Some(own) = self.own.take() {
            let mut s = state();
            (s.frame, s.av.geometry, s.rotation) = (own.frame, own.geometry, own.rotation);
        }
        // What was pressed was for the one before.
        self.held.iter_mut().for_each(|h| *h = Input::default());
        self.show();
    }

    /// Does this with the console that is shown.
    fn at_shown<T: Send + 'static>(&self, core: &Core, what: impl FnOnce(&Core) -> T + Send + 'static) -> Result<T, String> {
        match &self.others {
            Some(others) if self.shown > 0 => others.ask(self.shown, move |core| what(core)),
            _ => Ok(what(core)),
        }
    }

    pub fn save_state(&self, core: &Core) -> Result<Vec<u8>, String> {
        self.at_shown(core, Core::save_state)?
    }

    pub fn load_state(&mut self, core: &Core, state: Vec<u8>) -> Result<(), String> {
        self.forget();
        self.at_shown(core, move |core| core.restore(&state))?
    }

    pub fn reset(&mut self, core: &Core) -> Result<(), String> {
        self.forget();
        self.at_shown(core, Core::reset)
    }

    pub fn set_cheats(&mut self, codes: &[String]) -> Result<(), String> {
        let codes = codes.to_vec();
        self.others(move |core| core.set_cheats(&codes))
    }

    /// The others get the options that were changed. `before`: `play::options()` from then
    pub fn share_options(&mut self, before: &BTreeMap<String, Option<String>>) -> Result<(), String> {
        for (key, new) in play::options().into_iter().filter(|(k, v)| before.get(k).is_some_and(|b| b != v)) {
            self.others(move |_| state().choose_option(&key, new.as_deref()))?;
        }
        Ok(())
    }

    /// What there is to say to the user
    pub fn news(&mut self) -> Option<String> {
        self.news.pop_front()
    }
}

impl Drop for Stress {
    fn drop(&mut self) {
        // They still write to it.
        self.others = None;
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

pub fn frames(n: u64) -> String {
    tn!("{n} frame", "{n} frames", n)
}

impl Test {
    fn about(&self) -> String {
        [t!("Consoles: {n}", n = self.consoles), t!("Rollback: {frames}", frames = frames(self.rollback)), t!("Delay: {frames}", frames = frames(self.delay))].join("  -  ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// RFE_TRIAL_CORE: melonDS DS, RFE_TRIAL_ROM: a DS game
    #[test]
    #[ignore = "needs a core and a game"]
    fn names() {
        let of = |name: &str| PathBuf::from(std::env::var(format!("RFE_TRIAL_{name}")).unwrap());
        let (lib, game) = (of("CORE"), of("ROM"));
        let (_root, dirs) = crate::warm::tests::dirs("stress-names");
        std::fs::create_dir_all(&dirs.system).unwrap();
        std::fs::create_dir_all(&dirs.saves).unwrap();
        let info = crate::cores::by_id("melondsds").unwrap();
        let mut options = HashMap::new();
        let test = Test { on: true, consoles: MOST_CONSOLES as u64, rollback: 0, delay: 0 };
        let mut stress = Stress::prepare(test, info, &dirs, &mut options).unwrap();
        let mut core = Core::open(&lib, &dirs, options.clone()).unwrap();
        core.load_game(&game).unwrap();
        stress.open(&lib, &dirs, &options, &game).unwrap();
        stress.begin(&mut core).unwrap();
        for _ in 0..5 {
            stress.frame(&core, Input::default()).unwrap();
        }
        // As the DS has it in its memory
        let has = |state: &[u8], name: &str| {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            state.windows(name.len()).any(|w| w == name)
        };
        let of_each = |state: &[u8]| NAMES.map(|name| has(state, name));
        assert_eq!(of_each(&core.save_state().unwrap()), [true, false, false, false]);
        let (out, states) = std::sync::mpsc::channel();
        stress.others(move |core| drop(out.send(core.save_state().unwrap()))).unwrap();
        let mut all: Vec<_> = states.iter().map(|s| of_each(&s)).collect();
        all.sort();
        assert_eq!(all, [[false, false, false, true], [false, false, true, false], [false, true, false, false]]);
    }

    #[test]
    fn going_back() {
        // A console that only remembers what was pressed
        #[derive(Default)]
        struct Tape(Vec<u8>, RefCell<Vec<(usize, bool)>>);
        let press = |back: &mut Back, tape: &mut Tape, rollback, input: u8| {
            tape.1.borrow_mut().clear();
            back.step(tape, rollback, false, |t| Ok(t.0.clone()), |t, s| { t.0 = s.to_vec(); Ok(()) }, |t, seen| {
                t.1.borrow_mut().push((t.0.len(), seen));
                t.0.push(input);
            }).unwrap();
        };
        let (mut back, mut tape) = (Back::default(), Tape::default());
        for input in 1..=6 {
            press(&mut back, &mut tape, 2, input);
            assert_eq!(tape.0.len(), input as usize);
        }
        // The last one counts for the frame two frames ago, and those since. Each time three are done, and the last is seen.
        assert_eq!(tape.0, [3, 4, 5, 6, 6, 6].map(|n: u8| n));
        assert_eq!(*tape.1.borrow(), [(3, false), (4, false), (5, true)]);
        // Without any
        let (mut back, mut tape) = (Back::default(), Tape::default());
        (1..=3).for_each(|n| press(&mut back, &mut tape, 0, n));
        assert_eq!((tape.0, back.states.len()), (vec![1, 2, 3], 0));
    }
}
