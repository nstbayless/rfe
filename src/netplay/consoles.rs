//! One console for each client (which may have several players), and all of them on every device: what is sent is still
//! only what the players press. The consoles talk to each other as the core has them do ("DS Wireless Emulation"), but within this process.
//! That has to go the same way on every device, however fast each console's thread is there. So a frame is done in rounds: in
//! a round all consoles run at once and hear nothing new, until each of them waits for a packet or is done with the frame.
//! Then everybody gets what was sent to them, always in the same order, and the next round begins. With the clock of `clock`
//! nothing else decides what they do.
//! This device's own console runs in the thread that the game always has, and each of the others in one of its own.
use super::clock;
use super::play::Player;
use super::session::mixed;
use super::wire::{Event, Pad, SLOT_COUNT};
use crate::core::{be_console, state, Carrier, Core, Input, TO_ALL};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use crate::core::CONSOLES as MOST;

/// From whom, and what
type Packets = VecDeque<(u16, Vec<u8>)>;

#[derive(Default)]
struct Round {
    /// Who is not done with this frame
    busy: [bool; MOST],
    /// Who of them waits for the next round
    waits: [bool; MOST],
    /// What each has sent in this round, and to whom
    sent: [Packets; MOST],
    /// What has come for each, and was not looked at yet
    came: [Packets; MOST],
}

/// So long a console looks whether the next round has begun before it sleeps: to be woken may take longer than most rounds,
/// on a phone above all. And a processor whose threads sleep that often looks idle, so that it is not made faster.
const AWAKE: Duration = Duration::from_millis(3);
/// The same if there are not enough processors for all: then the others need this one.
const SHORT: Duration = Duration::from_micros(50);
/// Each console may have a second thread, for drawing.
const PROCESSORS: usize = 2;

/// A console that only looks for packets now and then goes on at once if there are none. After so many times it waits for the
/// others all the same, so that it hears of them within the frame.
const LOOKS: usize = 32;

struct Stage {
    awake: Duration,
    round: Mutex<Round>,
    /// Counts the rounds. The mutex is held when it changes.
    number: AtomicUsize,
    changed: Condvar,
    /// Has something come for this one? So it need not take the mutex, some thousand times in a frame.
    mail: [AtomicBool; MOST],
    /// How often this one has looked in this round, and found nothing
    looks: [AtomicUsize; MOST],
    /// Which step this frame is, and what `device::mark` says of each console after it. Each does that in its own thread.
    step: AtomicU64,
    marks: [AtomicU64; MOST],
}

impl Stage {
    fn new(consoles: usize) -> Stage {
        let enough = std::thread::available_parallelism().is_ok_and(|n| n.get() >= PROCESSORS * consoles);
        Stage { awake: if enough { AWAKE } else { SHORT }, round: Mutex::default(), number: AtomicUsize::new(0), changed: Condvar::new(), mail: Default::default(), looks: Default::default(), step: AtomicU64::new(0), marks: Default::default() }
    }

    fn lock(&self) -> MutexGuard<'_, Round> {
        self.round.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// If nobody has anything left to do in this round: everybody gets their packets, and the next one begins.
    fn end_round(&self, round: &mut Round) {
        if (0..MOST).any(|n| round.busy[n] && !round.waits[n]) {
            return;
        }
        for from in 0..MOST {
            for (to, data) in std::mem::take(&mut round.sent[from]) {
                for other in (0..MOST).filter(|o| *o != from && (to == TO_ALL || to as usize == *o)) {
                    round.came[other].push_back((from as u16, data.clone()));
                }
            }
        }
        for n in 0..MOST {
            self.mail[n].store(!round.came[n].is_empty(), Relaxed);
            self.looks[n].store(0, Relaxed);
        }
        round.waits = [false; MOST];
        self.number.fetch_add(1, Release);
        self.changed.notify_all();
    }

    /// Until another round than this one has begun
    fn wait_for_next<'a>(&'a self, round: MutexGuard<'a, Round>) -> MutexGuard<'a, Round> {
        let now = self.number.load(Relaxed);
        drop(round);
        let start = Instant::now();
        while self.number.load(Acquire) == now && start.elapsed() < self.awake {
            std::hint::spin_loop();
        }
        self.changed.wait_while(self.lock(), |_| self.number.load(Relaxed) == now).unwrap_or_else(|e| e.into_inner())
    }

    /// What has come for this one. `waits`: it can do nothing else until something does.
    fn receive(&self, me: usize, waits: bool) -> Packets {
        if !self.mail[me].load(Relaxed) && !waits && self.looks[me].fetch_add(1, Relaxed) < LOOKS {
            return Packets::new();
        }
        let mut round = self.lock();
        // Not outside of a frame
        if round.came[me].is_empty() && round.busy[me] {
            let now = self.number.load(Relaxed);
            round.waits[me] = true;
            self.end_round(&mut round);
            if self.number.load(Relaxed) == now {
                round = self.wait_for_next(round);
            }
        }
        self.mail[me].store(false, Relaxed);
        // The others are done with the frame, so nothing will come: it need not try again and again until it gives up.
        if waits && round.came[me].is_empty() && round.busy[me] && (0..MOST).all(|n| n == me || !round.busy[n]) {
            clock::waited_enough();
        }
        std::mem::take(&mut round.came[me])
    }

    /// This one is done with the frame.
    fn leave(&self, me: usize) {
        let mut round = self.lock();
        round.busy[me] = false;
        self.end_round(&mut round);
    }

    /// One frame of this console
    fn run(&self, me: usize, core: &Core) {
        /// Also if the core's thread ends early: the others would wait forever.
        struct Done<'a>(&'a Stage, usize);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.leave(self.1);
            }
        }
        let _done = Done(self, me);
        core.poll_packets();
        core.run();
        clock::frame();
        self.marks[me].store(super::device::mark(core, self.step.load(Relaxed)), Relaxed);
    }

    /// Until everybody is done with the frame
    fn wait_for_all(&self) {
        let mut round = self.lock();
        while round.busy.contains(&true) {
            round = self.wait_for_next(round);
        }
    }
}

/// How one of the consoles reaches the others
struct Air {
    stage: Arc<Stage>,
    me: usize,
}

impl Carrier for Air {
    fn send(&mut self, _: u8, data: &[u8], to: u16) {
        self.stage.lock().sent[self.me].push_back((to, data.to_vec()));
    }

    fn receive(&mut self) -> Vec<(u16, Vec<u8>)> {
        // While the core waits it looks at the clock again and again, for when to give up.
        let waits = clock::was_asked();
        clock::waited();
        self.stage.receive(self.me, waits).into()
    }
}

enum Job {
    /// Which of them it is now, what is pressed, and whether the frame is seen
    Run(usize, Box<Input>, bool),
    Do(Box<dyn FnOnce(&mut Core) + Send>),
}

struct Other {
    /// Whose it is
    owner: u8,
    index: usize,
    jobs: Sender<Job>,
    thread: Option<JoinHandle<()>>,
}

impl Other {
    /// Does this in the console's thread, and waits for it.
    fn ask<T: Send + 'static>(&self, what: impl FnOnce(&mut Core) -> T + Send + 'static) -> Result<T, String> {
        let (out, answer) = channel();
        let _ = self.jobs.send(Job::Do(Box::new(move |core| drop(out.send(what(core))))));
        answer.recv().map_err(|_| t!("The emulator ended.").to_string())
    }
}

/// What every one of them is opened with
pub struct With<'a> {
    pub core: &'a Path,
    pub dirs: &'a crate::cores::Dirs,
    pub options: &'a HashMap<String, String>,
    pub game: &'a Path,
    /// Only for this game
    pub folder: &'a Path,
}

pub struct Consoles {
    stage: Arc<Stage>,
    /// Whose they are, in their order
    owners: Vec<u8>,
    own: usize,
    others: Vec<Other>,
}

/// A folder for what the console itself writes. Empty at first: what the devices have there may differ.
pub fn folder_of(folder: &Path, index: usize) -> Result<PathBuf, String> {
    let saves = folder.join(format!("console-{index}"));
    let _ = std::fs::remove_dir_all(&saves);
    std::fs::create_dir_all(&saves).map_err(|e| format!("{}: {e}", saves.display()))?;
    Ok(saves)
}

impl Consoles {
    /// Opens those of the others, with the game.
    pub fn open(players: &[Player], me: u8, with: &With) -> Result<Consoles, String> {
        let own = players.iter().position(|p| p.id == me).ok_or("not one of the players")?;
        let mut all = Consoles { stage: Arc::new(Stage::new(players.len())), owners: players.iter().map(|p| p.id).collect(), own, others: Vec::new() };
        if players.len() > MOST {
            return Err(t!("At most {n} consoles", n = MOST));
        }
        for (index, player) in players.iter().enumerate().filter(|p| p.0 != own) {
            // The same file would be the same library, with the same memory.
            let library = with.folder.join(format!("core-{index}{}", std::env::consts::DLL_SUFFIX));
            std::fs::copy(with.core, &library).map_err(|e| format!("{}: {e}", library.display()))?;
            let dirs = crate::cores::Dirs { saves: folder_of(with.folder, index)?, ..with.dirs.clone() };
            let (options, game, name) = (with.options.clone(), with.game.to_path_buf(), CString::new(player.name.as_str()).ok());
            // The first is this device's own.
            let (place, stage) = (all.others.len() + 1, all.stage.clone());
            let (rolls_back, only_software) = { let s = state(); (s.rolls_back, s.only_software) };
            let (jobs, to_do) = channel();
            let (out, opened) = channel();
            let thread = std::thread::Builder::new().name(format!("console {index}")).stack_size(8 << 20).spawn(move || {
                be_console(place);
                {
                    let mut s = state();
                    (s.username, s.rolls_back, s.only_software) = (name, rolls_back, only_software);
                }
                let core = Core::open(&library, &dirs, options).and_then(|mut core| core.load_game(&game).map(|_| core));
                let mut core = match core {
                    Ok(core) => core,
                    Err(e) => return drop(out.send(Err(e))),
                };
                let _ = out.send(Ok(()));
                while let Ok(job) = to_do.recv() {
                    match job {
                        Job::Run(index, input, seen) => {
                            {
                                let mut s = state();
                                (s.input, s.unseen) = (*input, !seen);
                                // Nobody has heard it.
                                s.audio.clear();
                            }
                            stage.run(index, &core);
                        }
                        Job::Do(what) => what(&mut core),
                    }
                }
                core.stop_packets();
            }).map_err(|e| e.to_string())?;
            all.others.push(Other { owner: player.id, index, jobs, thread: Some(thread) });
            opened.recv().map_err(|_| t!("The emulator ended.").to_string())??;
        }
        Ok(all)
    }

    /// Only these are needed, in this order, with this device's among them.
    pub fn keep(&mut self, owners: &[u8]) {
        let own = self.owners[self.own];
        self.others.retain(|o| owners.contains(&o.owner));
        self.owners = owners.to_vec();
        let place = |owner: u8| owners.iter().position(|o| *o == owner).unwrap_or(0);
        self.own = place(own);
        self.others.iter_mut().for_each(|o| o.index = place(o.owner));
    }

    /// They hear each other from now on, and each has what its player had saved.
    pub fn connect(&self, core: &Core, saved: &BTreeMap<u8, Vec<u8>>) -> Result<(), String> {
        if !core.has_packets() {
            return Err(t!("{core} does not support wireless play.", core = core.name));
        }
        let count = self.owners.len();
        let all: Vec<u16> = (0..count as u16).collect();
        for index in 0..count {
            let air = Box::new(Air { stage: self.stage.clone(), me: index });
            // For the core the first is the host.
            let others: Vec<u16> = all.iter().copied().filter(|o| index == 0 && *o != 0).collect();
            let there = match self.others.iter().find(|o| o.index == index) {
                None => core.start_packets(index as u16, &others, air),
                Some(other) => {
                    let saved = saved.get(&self.owners[index]).cloned().unwrap_or_default();
                    other.ask(move |core| {
                        let ram = core.save_ram();
                        let n = saved.len().min(ram.len());
                        ram[..n].copy_from_slice(&saved[..n]);
                        core.start_packets(index as u16, &others, air)
                    })?
                }
            };
            if !there {
                return Err(t!("{core} does not take that many clients.", core = core.name));
            }
        }
        Ok(())
    }

    /// One frame of each. Slot n is for the console of the player with that number: whoever is at it has that slot.
    /// See `Machine::run`.
    pub fn run(&self, core: &Core, pads: &[Pad; SLOT_COUNT], step: u64) -> u64 {
        self.stage.step.store(step, Relaxed);
        self.go(core, |index| of(&pads[(self.owners[index] as usize).min(SLOT_COUNT - 1)]), true);
        self.stage.marks[..self.owners.len()].iter().fold(0, |all, m| mixed(all, m.load(Relaxed)))
    }

    /// One frame of each, with all input for one of them
    pub fn run_one(&self, core: &Core, which: usize, input: &Input, seen: bool) {
        // It takes as long as in netplay.
        self.stage.step.fetch_add(1, Relaxed);
        self.go(core, |index| if index == which { input.clone() } else { Input::default() }, seen);
    }

    fn go(&self, core: &Core, input: impl Fn(usize) -> Input, seen: bool) {
        {
            let mut round = self.stage.lock();
            (0..self.owners.len()).for_each(|n| round.busy[n] = true);
        }
        for other in &self.others {
            if other.jobs.send(Job::Run(other.index, Box::new(input(other.index)), seen)).is_err() {
                // Its thread is gone.
                self.stage.leave(other.index);
            }
        }
        (state().input, state().unseen) = (input(self.own), !seen);
        self.stage.run(self.own, core);
        state().unseen = false;
        self.stage.wait_for_all();
    }

    /// Does this with one of the others.
    pub fn ask<T: Send + 'static>(&self, index: usize, what: impl FnOnce(&mut Core) -> T + Send + 'static) -> Result<T, String> {
        self.others.iter().find(|o| o.index == index).ok_or("no such console")?.ask(what)
    }

    /// Does this with all but this device's own.
    pub fn others(&self, what: impl Fn(&mut Core) + Clone + Send + 'static) -> Result<(), String> {
        self.others.iter().try_for_each(|other| other.ask(what.clone()))
    }

    /// Where the state of one of the others is, for `core::state_of`
    pub fn place(&self, index: usize) -> usize {
        self.others.iter().position(|o| o.index == index).map_or(0, |n| n + 1)
    }

    /// Something of each, in their order
    pub fn each<T: Send + 'static>(&self, core: &Core, what: impl Fn(&Core) -> T + Copy + Send + 'static) -> Result<Vec<T>, String> {
        (0..self.owners.len()).map(|index| match self.others.iter().find(|o| o.index == index) {
            Some(other) => other.ask(move |core| what(core)),
            None => Ok(what(core)),
        }).collect()
    }

    pub fn save(&self, core: &Core) -> Result<Vec<u8>, String> {
        let mut all = Vec::new();
        for state in self.each(core, Core::save_state)? {
            let state = state?;
            all.extend((state.len() as u64).to_le_bytes());
            all.extend(state);
        }
        // What is on its way
        let round = self.stage.lock();
        for packets in round.sent.iter().chain(&round.came) {
            all.extend((packets.len() as u64).to_le_bytes());
            for (who, data) in packets {
                all.extend((*who as u64).to_le_bytes());
                all.extend((data.len() as u64).to_le_bytes());
                all.extend(data);
            }
        }
        Ok(all)
    }

    pub fn load(&self, core: &Core, mut all: &[u8]) -> Result<(), String> {
        fn number(all: &mut &[u8]) -> Result<usize, String> {
            let (n, rest) = all.split_first_chunk::<8>().ok_or("bad state")?;
            *all = rest;
            Ok(u64::from_le_bytes(*n) as usize)
        }
        for index in 0..self.owners.len() {
            let size = number(&mut all)?;
            let (state, rest) = all.split_at_checked(size).ok_or("bad state")?;
            all = rest;
            match self.others.iter().find(|o| o.index == index) {
                Some(other) => {
                    let state = state.to_vec();
                    other.ask(move |core| core.restore(&state))??;
                }
                None => core.restore(state)?,
            }
        }
        let mut round = self.stage.lock();
        let Round { sent, came, .. } = &mut *round;
        for packets in sent.iter_mut().chain(came) {
            packets.clear();
            for _ in 0..number(&mut all)? {
                let (who, size) = (number(&mut all)?, number(&mut all)?);
                let (data, rest) = all.split_at_checked(size).ok_or("bad state")?;
                packets.push_back((who as u16, data.to_vec()));
                all = rest;
            }
        }
        for n in 0..MOST {
            self.stage.mail[n].store(!round.came[n].is_empty(), Relaxed);
            self.stage.looks[n].store(0, Relaxed);
        }
        Ok(())
    }

    pub fn happen(&self, core: &Core, event: &Event) {
        for other in &self.others {
            let event = event.clone();
            let _ = other.ask(move |core| super::device::happen(core, &event));
        }
        super::device::happen(core, event);
    }
}

/// On its first gamepad, and the screen
fn of(pad: &Pad) -> Input {
    let mut input = Input::default();
    (input.buttons[0], input.sticks[0], input.triggers[0], input.points[0]) = (pad.buttons, pad.sticks, pad.triggers, pad.point);
    input
}

impl Drop for Other {
    fn drop(&mut self) {
        // It ends when nobody can ask it for anything.
        self.jobs = channel().0;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Consoles that wait for what the others say, whichever thread is faster
    #[test]
    fn the_same_at_any_speed() {
        let play = |slow: usize| {
            let stage = Arc::new(Stage::new(2));
            let said = Mutex::new(BTreeMap::new());
            stage.lock().busy[..3].fill(true);
            std::thread::scope(|s| {
                for me in 0..3 {
                    let (stage, said) = (stage.clone(), &said);
                    s.spawn(move || {
                        let mut air = Air { stage: stage.clone(), me };
                        for round in 0..4u8 {
                            if me == slow {
                                std::thread::sleep(Duration::from_millis(3));
                            }
                            air.send(0, &[round], if me == 0 { TO_ALL } else { 0 });
                            // The last one only looks now and then.
                            let came: Vec<_> = (0..LOOKS + 1).map(|_| stage.receive(me, me != 2)).collect();
                            said.lock().unwrap().insert((me, round), came);
                        }
                        stage.leave(me);
                    });
                }
            });
            stage.wait_for_all();
            said.into_inner().unwrap()
        };
        let first = play(0);
        assert_eq!(first.len(), 12);
        assert!(first.iter().any(|((me, _), came)| *me == 0 && came.iter().any(|c| c.len() == 2)), "{first:?}");
        assert!(first.iter().any(|((me, _), came)| *me == 2 && came.iter().any(|c| !c.is_empty())), "{first:?}");
        assert!([1, 2, 9].iter().all(|slow| play(*slow) == first));
    }

    /// With a real core and game (RFE_TRIAL_CORE, RFE_TRIAL_ROM): the same again, and the same each time after going back to a state
    #[test]
    #[ignore = "needs a core and a game"]
    fn two_consoles() {
        let of = |name: &str| PathBuf::from(std::env::var(format!("RFE_TRIAL_{name}")).unwrap());
        let (core, game) = (of("CORE"), of("ROM"));
        let (root, dirs) = crate::warm::tests::dirs("two-consoles");
        std::fs::create_dir_all(&dirs.system).unwrap();
        // All that rules can set, also what is only for devices with different processors
        use crate::overrides::{Circumstance::*, Overrides};
        let options: HashMap<String, String> = Overrides::of("melondsds", &[Netplay, PerClient, MixedProcessors]).values().collect();
        let players: Vec<Player> = (0..2).map(|id| Player { id, name: format!("P{id}"), colour: [0; 3], slots: 1 << id }).collect();
        clock::begin(1_798_000_000);
        state().username = CString::new("P0").ok();
        let with = With { core: &core, dirs: &dirs, options: &options, game: &game, folder: &root };
        let mut own = Core::open(&core, &crate::cores::Dirs { saves: folder_of(&root, 9).unwrap(), ..dirs.clone() }, options.clone()).unwrap();
        own.load_game(&game).unwrap();
        for (key, value) in &options {
            assert_eq!(&state().option_value(key), value, "the core does not take that for {key}");
        }
        let all = Consoles::open(&players, 0, &with).unwrap();
        all.connect(&own, &BTreeMap::new()).unwrap();
        let mut pads = [Pad::default(); SLOT_COUNT];
        let mut go = |frames: u32| {
            let mut sum = 0;
            for n in 0..frames {
                // A, now and then
                (pads[0].buttons, pads[1].buttons) = (((n % 60 < 6) as u16) << 8, ((n % 70 < 6) as u16) << 8);
                sum = mixed(sum, all.run(&own, &pads, n as u64));
            }
            sum
        };
        go(600);
        let kept = all.save(&own).unwrap();
        let passed = go(300);
        all.load(&own, &kept).unwrap();
        let first = go(300);
        all.load(&own, &kept).unwrap();
        let again = go(300);
        println!("{} bytes; {passed:x} {first:x} {again:x}", kept.len());
        assert_eq!(first, again);
        drop(all);
        drop(own);
        let _ = std::fs::remove_dir_all(root);
    }
}
