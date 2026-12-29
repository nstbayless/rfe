//! One console for each player, and all of them on every device: what is sent is still only what the players press. The
//! consoles talk to each other as the core has them do ("DS Wireless Emulation"), but within this process.
//! That has to go the same way on every device, so they take turns: one runs until it finds no packet that it waits for, or
//! until its frame is over; then the next one goes on. With the clock of `clock` nothing else decides what they do.
//! This device's own console runs in the thread that the game always has, and each of the others in one of its own.
use super::clock;
use super::play::Player;
use super::wire::{Event, Pad, SLOT_COUNT};
use crate::core::{be_console, state, Carrier, Core, Input, TO_ALL};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

pub use crate::core::CONSOLES as MOST;

#[derive(Default)]
struct Turns {
    /// Whose turn it is, between frames nobody's
    now: Option<usize>,
    /// Who is not done with this frame
    busy: [bool; MOST],
    /// What was sent to each: from whom, and what
    packets: [VecDeque<(u16, Vec<u8>)>; MOST],
}

impl Turns {
    fn after(&self, me: usize) -> Option<usize> {
        (1..=MOST).map(|n| (me + n) % MOST).find(|n| self.busy[*n])
    }
}

#[derive(Default)]
struct Stage {
    turns: Mutex<Turns>,
    changed: Condvar,
}

impl Stage {
    fn lock(&self) -> MutexGuard<'_, Turns> {
        self.turns.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_for(&self, turns: MutexGuard<'_, Turns>, whose: Option<usize>) {
        drop(self.changed.wait_while(turns, |t| t.now != whose));
    }

    /// The others go on until it is this one's turn again.
    fn pass(&self, me: usize) {
        let mut turns = self.lock();
        // Outside of a frame, or nobody else is left
        if turns.now != Some(me) || turns.after(me) == Some(me) {
            return;
        }
        turns.now = turns.after(me);
        self.changed.notify_all();
        self.wait_for(turns, Some(me));
    }

    /// One frame of this console, once it is its turn
    fn run(&self, me: usize, core: &Core) {
        /// Also if the core's thread ends early: the others would wait forever.
        struct Done<'a>(&'a Stage, usize);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                let mut turns = self.0.lock();
                turns.busy[self.1] = false;
                turns.now = turns.after(self.1);
                self.0.changed.notify_all();
            }
        }
        self.wait_for(self.lock(), Some(me));
        let _done = Done(self, me);
        core.poll_packets();
        core.run();
        clock::frame();
    }
}

/// How one of the consoles reaches the others
struct Air {
    stage: Arc<Stage>,
    me: usize,
    count: usize,
}

impl Carrier for Air {
    fn send(&mut self, _: u8, data: &[u8], to: u16) {
        let mut turns = self.stage.lock();
        for other in (0..self.count).filter(|o| *o != self.me && (to == TO_ALL || to as usize == *o)) {
            turns.packets[other].push_back((self.me as u16, data.to_vec()));
        }
    }

    fn receive(&mut self) -> Vec<(u16, Vec<u8>)> {
        clock::waited();
        let mut came = std::mem::take(&mut self.stage.lock().packets[self.me]);
        if came.is_empty() {
            self.stage.pass(self.me);
            came = std::mem::take(&mut self.stage.lock().packets[self.me]);
        }
        came.into()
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
        let mut all = Consoles { stage: Arc::default(), owners: players.iter().map(|p| p.id).collect(), own, others: Vec::new() };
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
            let air = Box::new(Air { stage: self.stage.clone(), me: index, count });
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
                return Err(t!("{core} does not take that many players.", core = core.name));
            }
        }
        Ok(())
    }

    /// One frame of each. Slot n is for the console of the player with that number: whoever is at it has that slot.
    pub fn run(&self, core: &Core, pads: &[Pad; SLOT_COUNT]) {
        self.go(core, |index| of(&pads[(self.owners[index] as usize).min(SLOT_COUNT - 1)]), true);
    }

    /// One frame of each, with all input for one of them
    pub fn run_one(&self, core: &Core, which: usize, input: &Input, seen: bool) {
        self.go(core, |index| if index == which { input.clone() } else { Input::default() }, seen);
    }

    fn go(&self, core: &Core, input: impl Fn(usize) -> Input, seen: bool) {
        {
            let mut turns = self.stage.lock();
            (0..self.owners.len()).for_each(|n| turns.busy[n] = true);
            turns.now = Some(0);
        }
        for other in &self.others {
            if other.jobs.send(Job::Run(other.index, Box::new(input(other.index)), seen)).is_err() {
                // Its thread is gone.
                let mut turns = self.stage.lock();
                turns.busy[other.index] = false;
                if turns.now == Some(other.index) {
                    turns.now = turns.after(other.index);
                }
            }
        }
        self.stage.changed.notify_all();
        (state().input, state().unseen) = (input(self.own), !seen);
        self.stage.run(self.own, core);
        state().unseen = false;
        self.stage.wait_for(self.stage.lock(), None);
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
        Ok(all)
    }

    pub fn load(&self, core: &Core, mut all: &[u8]) -> Result<(), String> {
        for index in 0..self.owners.len() {
            let (size, rest) = all.split_first_chunk::<8>().ok_or("bad state")?;
            let (state, rest) = rest.split_at_checked(u64::from_le_bytes(*size) as usize).ok_or("bad state")?;
            all = rest;
            match self.others.iter().find(|o| o.index == index) {
                Some(other) => {
                    let state = state.to_vec();
                    other.ask(move |core| core.restore(&state))??;
                }
                None => core.restore(state)?,
            }
        }
        // What was on its way is not part of it.
        self.stage.lock().packets.iter_mut().for_each(VecDeque::clear);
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
    (input.buttons[0], input.sticks[0], input.points[0]) = (pad.buttons, pad.sticks, pad.point);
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

    /// Consoles of which each waits for what the one before says, whichever thread is faster
    #[test]
    fn they_take_turns() {
        let play = |slow: usize| {
            let stage = Arc::new(Stage::default());
            let said = Arc::new(Mutex::new(Vec::new()));
            {
                let mut t = stage.lock();
                (0..3).for_each(|n| t.busy[n] = true);
                t.now = Some(0);
            }
            std::thread::scope(|s| {
                for me in 0..3 {
                    let (stage, said) = (stage.clone(), said.clone());
                    s.spawn(move || {
                        let mut air = Air { stage: stage.clone(), me, count: 3 };
                        stage.wait_for(stage.lock(), Some(me));
                        for round in 0..4u8 {
                            if me == slow {
                                std::thread::sleep(std::time::Duration::from_millis(3));
                            }
                            air.send(0, &[round], if me == 0 { TO_ALL } else { 0 });
                            let came = air.receive();
                            said.lock().unwrap().push((me, round, came));
                        }
                        let mut t = stage.lock();
                        t.busy[me] = false;
                        t.now = t.after(me);
                        stage.changed.notify_all();
                    });
                }
            });
            assert!(stage.lock().now.is_none());
            Arc::into_inner(said).unwrap().into_inner().unwrap()
        };
        let first = play(0);
        assert_eq!(first.len(), 12);
        assert!(first.iter().any(|(me, _, came)| *me == 0 && came.len() == 2), "{first:?}");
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
        let can = super::super::rules::abilities("melondsds");
        let options: HashMap<String, String> = can.options.into_iter().chain(can.each.unwrap()).collect();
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
            for n in 0..frames {
                // A, now and then
                (pads[0].buttons, pads[1].buttons) = (((n % 60 < 6) as u16) << 8, ((n % 70 < 6) as u16) << 8);
                all.run(&own, &pads);
            }
            super::super::session::Machine::hash(&mut super::super::device::Emulated { core: &own, settles: false, consoles: Some(&all) })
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
