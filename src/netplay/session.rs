//! Keeps several devices in step. Each emulates the whole machine, and needs what everyone does in a step (their
//! `Turn`) to be right about it.
//!
//! Step s runs once everybody's turns up to s - `rollback` are here. What is still missing is guessed: that they hold
//! what they last held. When a turn shows that a guess was wrong, the machine goes back to before that step and runs
//! again from there. With a rollback of 0 nothing is ever guessed.
//!
//! What a player does now counts `delay` steps later, which gives it time to get to the others.
//!
//! Events of step s have their effect in step s + `rollback`: by then they are known, and never undone. For some steps
//! after a reset or a changed option nothing is guessed: cores may count down something then that is not in their states.
//!
//! The rollback and the delay can be changed (`Event::Tune`). Another rollback counts in a step for which nothing is guessed
//! either, so that all machines are the same after it. From there each device goes on with a new session, of the next epoch,
//! and keeps the one before until the others have got as far.
//!
//! For another delay nobody has to wait. While it grows, each device gives two turns in a step instead of one, the second as
//! the first. While it shrinks, it gives none in every other step, and the next turn has what was done in both.
//!
//! Turns are only taken in their order. Those that a peer has not acknowledged are sent again and again, so a lost
//! datagram does no harm.
use super::wire::{Event, Message, Pad, Part, Reader, Turn, ACK, DATAGRAM, SLOT_COUNT};
use std::collections::{BTreeMap, VecDeque};

pub const MOST_ROLLBACK: u64 = 30;
pub const MOST_DELAY: u64 = 16;
/// The devices compare what has become of their machines after so many steps: a sum of the marks of all of these.
pub const COMPARED: u64 = 20;
/// So many of these sums are kept for those that are behind.
const KEPT: usize = 24;
pub const HOST: u8 = 0;
/// So many steps after a reset are not guessed.
const CALM: u64 = 15;

/// One sum of several, which depends on their order
pub fn mixed(all: u64, one: u64) -> u64 {
    (all ^ one).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23)
}

fn slots_in(bits: u64) -> impl Iterator<Item = u8> {
    (0..SLOT_COUNT as u8).filter(move |s| bits >> s & 1 != 0)
}

/// What is kept in step
pub trait Machine {
    fn save(&mut self) -> Result<Vec<u8>, String>;
    fn load(&mut self, state: &[u8]) -> Result<(), String>;
    /// `seen`: false if it only catches up, and picture and sound are not wanted
    /// The result is a mark: the same on all devices if the machines are the same after this step. That may be only of a
    /// part, another one in each step, so that it takes no time.
    fn run(&mut self, pads: &[Pad; SLOT_COUNT], seen: bool, step: u64) -> u64;
    /// A reset, or an option that was changed. Before the step in which it counts, and again if that is run again
    fn happen(&mut self, event: &Event);
    /// Some cores go on in a slightly different way once they have been given a state, but always in the same. If this is
    /// one, that is done before every step on all devices, or those that went back would differ from the others.
    fn settles(&self) -> bool {
        false
    }
}

/// Of a client, from some step on
#[derive(Clone, Copy, Debug, PartialEq)]
struct Standing {
    from: u64,
    slots: u64,
    paused: bool,
    here: bool,
}

struct Client {
    id: u8,
    /// Their turns, without gaps. The first is that of step `first`.
    turns: VecDeque<Turn>,
    first: u64,
    /// By steps, the first of which goes for everything before, too
    standings: Vec<Standing>,
    /// The last pads that are known, for guessing
    held: Vec<(u8, Pad)>,
}

impl Client {
    fn new(id: u8, slots: u64, after: u64) -> Client {
        Client { id, turns: VecDeque::new(), first: after + 1, standings: vec![Standing { from: 0, slots, paused: false, here: true }], held: Vec::new() }
    }

    /// The last step whose turn is here
    fn last(&self) -> u64 {
        self.first + self.turns.len() as u64 - 1
    }

    fn turn(&self, step: u64) -> Option<&Turn> {
        self.turns.get(step.checked_sub(self.first)? as usize)
    }

    fn at(&self, step: u64) -> Standing {
        *self.standings.iter().rev().find(|s| s.from <= step).unwrap_or(&self.standings[0])
    }

    /// From when on they are not there any more
    fn gone_from(&self) -> Option<u64> {
        self.standings.last().filter(|s| !s.here).map(|s| s.from)
    }

    /// Up to where nothing is missing from them. After they left, nothing ever is.
    fn known(&self) -> u64 {
        if self.gone_from().is_some_and(|from| self.last() + 1 >= from) { u64::MAX } else { self.last() }
    }

    /// Err: it is not a turn that they could have.
    fn add(&mut self, turn: Turn, rollback: u64) -> Result<(), String> {
        let step = self.last() + 1;
        let mut now = *self.standings.last().expect("there is always one");
        for e in &turn.events {
            match e {
                Event::Claim(slots) => now.slots = *slots,
                Event::Pause(on) => now.paused = *on,
                Event::Leave => now.here = false,
                _ => continue,
            }
            now.from = step + rollback;
            self.standings.retain(|s| s.from != now.from);
            self.standings.push(now);
        }
        let slots = turn.pads.iter().fold(0u64, |all, p| all | 1 << p.0);
        if slots != self.at(step).slots {
            return Err(format!("client {}: slots {slots:x} in step {step}, not {:x}", self.id, self.at(step).slots));
        }
        self.held.clone_from(&turn.pads);
        self.turns.push_back(turn);
        Ok(())
    }
}

/// For one of the others: all of them for the host, only the host for the rest
struct Peer {
    id: u8,
    /// Up to which step they have each client's turns
    has: BTreeMap<u8, u64>,
    /// By how many steps they are ahead of what they have of us, as they said last
    ahead: i32,
    /// Step up to which everything was sent once: over a stream that is enough.
    sent: BTreeMap<u8, u64>,
    /// Something came from them in this epoch.
    heard: bool,
}

#[derive(Debug, PartialEq)]
pub enum Tick {
    /// A step was run.
    Ran,
    /// So was a step, but the game is paused.
    Paused,
    /// Turns of these clients are missing.
    Waiting(Vec<u8>),
}

pub struct Session {
    pub me: u8,
    pub epoch: u32,
    rollback: u64,
    /// What it is to be. How many turns ahead this device really is comes closer by at most one in a step.
    delay: u64,
    /// The last step for which something was taken from this device's players
    taken: u64,
    /// Nothing was yet.
    fresh: bool,
    /// What they did since our last turn, if there was none for it
    kept: Option<Vec<(u8, Pad)>>,
    /// Nothing gets lost on the way.
    reliable: bool,
    clients: Vec<Client>,
    peers: Vec<Peer>,
    /// The last step that was run
    now: u64,
    /// The one before the first, if the game begins there
    begun: Option<u64>,
    /// The session before this one, for those who still need something of it
    last: Option<Box<Session>>,
    /// What came for the next one
    next: Vec<(u8, Message)>,
    /// What the machine was before a step that was run with guesses, and what it got
    before: BTreeMap<u64, (Vec<u8>, [Pad; SLOT_COUNT])>,
    /// The first step that was run with a wrong guess
    wrong: Option<u64>,
    /// Up to this step nothing is guessed.
    calm: u64,
    /// For the next turn
    events: Vec<Event>,
    /// Ours, and what others said theirs is
    hashes: BTreeMap<u64, u64>,
    /// See `Machine::run`: of the steps since. If one is run again, it gets another.
    marks: BTreeMap<u64, u64>,
    heard: Vec<(u8, u64, u64)>,
    /// The machine differs from this client's since a step.
    pub drifted: Option<(u8, u64)>,
    /// How often it was the same as theirs
    pub agreed: u64,
    /// How many steps were run again so far
    pub again: u64,
}

impl Session {
    /// `clients`: everybody's numbers and slots, the same on all devices. The next step is the one after `after`.
    pub fn new(me: u8, clients: &[(u8, u64)], (rollback, delay): (u64, u64), reliable: bool, (epoch, after): (u32, u64)) -> Session {
        let mut all: Vec<Client> = clients.iter().map(|c| Client::new(c.0, c.1, after)).collect();
        // The order counts where slots are shared.
        all.sort_by_key(|c| c.id);
        let has: BTreeMap<u8, u64> = all.iter().map(|c| (c.id, after)).collect();
        let peers = all.iter().filter(|c| c.id != me && (me == HOST || c.id == HOST)).map(|c| Peer { id: c.id, has: has.clone(), ahead: 0, sent: has.clone(), heard: false }).collect();
        Session {
            me, epoch, rollback: rollback.min(MOST_ROLLBACK), delay: delay.min(MOST_DELAY), taken: after, fresh: true, kept: None, reliable, clients: all, peers, now: after, begun: Some(after), last: None, next: Vec::new(), before: BTreeMap::new(), wrong: None, calm: 0,
            events: Vec::new(), hashes: BTreeMap::new(), marks: BTreeMap::new(), heard: Vec::new(), drifted: None, agreed: 0, again: 0,
        }
    }

    pub fn now(&self) -> u64 {
        self.now
    }

    /// Up to this step everything is known.
    pub fn confirmed(&self) -> u64 {
        self.clients.iter().map(Client::known).min().unwrap_or(u64::MAX)
    }

    /// So many more steps could be run right now.
    pub fn ready(&self) -> u64 {
        self.confirmed().saturating_add(self.rollback).saturating_sub(self.now)
    }

    /// For everybody, as soon as it can be
    pub fn say(&mut self, event: Event) {
        self.events.push(event);
    }

    /// Rollback and delay
    pub fn tuning(&self) -> (u64, u64) {
        (self.rollback, self.delay)
    }

    /// What this device said that has had no effect yet
    pub fn pending(&self) -> Vec<Event> {
        let own = self.own();
        let turns = (own.first..=own.last()).filter(|s| s + self.rollback > self.now).filter_map(|s| own.turn(s));
        turns.flat_map(|t| &t.events).chain(&self.events).filter(|e| !matches!(e, Event::Hash(..) | Event::Leave)).cloned().collect()
    }

    /// Goes on with these, right after a step of which nothing was guessed. All devices do that after the same one, so all of
    /// this is to come from what counts in that step, not from what is known here besides.
    fn tune(&mut self, settings: (u64, u64)) -> Result<(), String> {
        let step = self.now;
        let here: Vec<&Client> = self.clients.iter().filter(|c| c.at(step).here).collect();
        let seats: Vec<(u8, u64)> = here.iter().map(|c| (c.id, c.at(step).slots)).collect();
        // They are gone, but not yet in that step.
        let gone: Vec<u8> = here.iter().filter(|c| c.gone_from().is_some()).map(|c| c.id).collect();
        let mut new = Session::new(self.me, &seats, settings, self.reliable, (self.epoch.wrapping_add(1), step));
        for c in &mut new.clients {
            c.standings[0].paused = self.clients.iter().any(|o| o.id == c.id && o.at(step).paused);
        }
        (new.events, new.begun, new.calm, new.agreed, new.again) = (self.pending(), None, self.calm, self.agreed, self.again);
        let mut old = std::mem::replace(self, new);
        old.before.clear();
        self.kept = old.kept.take();
        old.last = None;
        let came = std::mem::take(&mut old.next);
        self.last = Some(Box::new(old));
        for (from, m) in came {
            self.receive(from, &m)?;
        }
        if self.me == HOST {
            gone.into_iter().try_for_each(|id| self.drop_client(id))?;
        }
        Ok(())
    }

    /// The slots that are ours in the turn that is next
    pub fn slots(&self) -> u64 {
        let own = self.own();
        own.at(own.last() + 1).slots
    }

    fn own(&self) -> &Client {
        self.clients.iter().find(|c| c.id == self.me).expect("one of them is this device")
    }

    /// Runs the next step if it can. `pad`: what is done here now, in each slot
    pub fn tick(&mut self, machine: &mut impl Machine, pad: impl Fn(u8) -> Pad) -> Result<Tick, String> {
        let (step, rollback) = (self.now + 1, self.rollback);
        // Once for each step, even if that has to wait then
        if self.taken < step {
            self.taken = step;
            self.take_own(step, rollback, &pad)?;
        }
        self.put_right(machine)?;
        let confirmed = self.confirmed();
        // Another delay does nothing to the machine.
        if step <= confirmed.saturating_add(rollback) && self.changes(step).any(|e| !matches!(e, Event::Tune(r, _) if *r == rollback)) {
            self.calm = step + CALM;
        }
        let guesses = if step <= self.calm { 0 } else { rollback };
        if step > confirmed.saturating_add(guesses) {
            let missing = self.clients.iter().filter(|c| step > c.known().saturating_add(guesses)).map(|c| c.id).collect();
            return Ok(Tick::Waiting(missing));
        }
        let paused = self.run(machine, step, true)?;
        self.now = step;
        let tuned = self.changes(step).filter_map(|e| if let Event::Tune(rollback, delay) = e { Some((*rollback, *delay)) } else { None }).last();
        self.compare();
        self.forget();
        match tuned {
            Some((same, delay)) if same == rollback => self.delay = delay,
            Some(settings) => self.tune(settings)?,
            None => {}
        }
        Ok(if paused { Tick::Paused } else { Tick::Ran })
    }

    /// This device's turns that are due in this step: usually one
    fn take_own(&mut self, step: u64, rollback: u64, pad: &impl Fn(u8) -> Pad) -> Result<(), String> {
        let (last, due) = (self.own().last(), step + self.delay);
        let fresh = std::mem::take(&mut self.fresh);
        let blank = fresh && self.begun == Some(self.now);
        if last >= due && self.kept.is_none() {
            let slots = self.slots();
            self.kept = Some(slots_in(slots).map(|s| (s, pad(s))).collect());
            return Ok(());
        }
        let count = if fresh { due - last } else { (due.saturating_sub(last)).clamp(1, 2) };
        let kept = self.kept.take().unwrap_or_default();
        for n in 1..=count {
            // At the very start nothing can have been done for the steps that the delay skips.
            let early = blank && n < count;
            let what = |s: u8| {
                let now = kept.iter().find(|k| k.0 == s).map_or_else(|| pad(s), |k| k.1.then(&pad(s)));
                (s, if early { Pad::default() } else if n > 1 && !blank { now.again() } else { now })
            };
            let events = std::mem::take(&mut self.events);
            // With no rollback a claim counts at once, also for this turn.
            let claimed = events.iter().rev().find_map(|e| if let Event::Claim(slots) = e { Some(*slots) } else { None }).filter(|_| rollback == 0);
            let turn = Turn { pads: slots_in(claimed.unwrap_or(self.slots())).map(what).collect(), events };
            let me = self.me;
            self.clients.iter_mut().find(|c| c.id == me).expect("this device").add(turn, rollback)?;
        }
        Ok(())
    }

    /// Goes back if a guess was wrong.
    fn put_right(&mut self, machine: &mut impl Machine) -> Result<(), String> {
        let Some(from) = self.wrong.take() else { return Ok(()) };
        let state = self.before.get(&from).ok_or("the state to go back to is missing")?;
        machine.load(&state.0)?;
        for step in from..=self.now {
            self.run(machine, step, false)?;
            self.again += 1;
        }
        self.compare();
        Ok(())
    }

    /// Whether it was paused
    fn run(&mut self, machine: &mut impl Machine, step: u64, seen: bool) -> Result<bool, String> {
        let pads = self.pads(step);
        let guessed = step > self.confirmed();
        let settles = self.rollback > 0 && machine.settles();
        self.before.remove(&step);
        if guessed || settles {
            let state = machine.save()?;
            if settles {
                machine.load(&state)?;
            }
            if guessed {
                self.before.insert(step, (state, pads));
            }
        }
        for e in self.changes(step) {
            machine.happen(e);
        }
        let paused = self.clients.iter().any(|c| c.at(step).paused && c.at(step).here);
        let mark = if paused { 0 } else { machine.run(&pads, seen, step) };
        self.marks.insert(step, mark);
        Ok(paused)
    }

    /// What happens to the machine right before this step
    fn changes(&self, step: u64) -> impl Iterator<Item = &Event> {
        let turns = step.checked_sub(self.rollback).into_iter().flat_map(|s| self.clients.iter().filter_map(move |c| c.turn(s)));
        turns.flat_map(|t| &t.events).filter(|e| matches!(e, Event::Reset | Event::Option(..) | Event::Tune(..)))
    }

    /// What is in each slot in this step, as far as it is known
    fn pads(&self, step: u64) -> [Pad; SLOT_COUNT] {
        let mut all = [Pad::default(); SLOT_COUNT];
        for c in &self.clients {
            let standing = c.at(step);
            if !standing.here {
                continue;
            }
            for (slot, pad) in c.turn(step).map_or(&c.held, |t| &t.pads).iter().filter(|p| standing.slots >> p.0 & 1 != 0) {
                // A mouse is not guessed to go on.
                let mut pad = *pad;
                if c.turn(step).is_none() {
                    pad.point.moved = (0, 0);
                }
                all[*slot as usize] = all[*slot as usize].with(&pad);
            }
        }
        all
    }

    /// Every now and then: is the machine still what the others' are?
    fn compare(&mut self) {
        // Only what is certain
        let confirmed = self.confirmed().min(self.now);
        while let Some((first, _)) = self.marks.first_key_value() {
            let due = first.div_ceil(COMPARED) * COMPARED;
            if due > confirmed {
                break;
            }
            let rest = self.marks.split_off(&(due + 1));
            let marks = std::mem::replace(&mut self.marks, rest);
            // The first ones may be missing, on all devices.
            if marks.len() as u64 == COMPARED {
                let hash = marks.values().fold(0, |all, m| mixed(all, *m));
                self.hashes.insert(due, hash);
                self.events.push(Event::Hash(due, hash));
            }
        }
        while self.hashes.len() > KEPT {
            self.hashes.pop_first();
        }
        let hashes = &self.hashes;
        let (mut drifted, mut agreed) = (None, 0);
        self.heard.retain(|(client, step, hash)| match hashes.get(step) {
            Some(own) => {
                if own != hash {
                    drifted = drifted.or(Some((*client, *step)));
                } else {
                    agreed += 1;
                }
                false
            }
            // Not there yet, or too old
            None => hashes.last_key_value().is_none_or(|h| h.0 < step),
        });
        self.agreed += agreed;
        self.drifted = self.drifted.or(drifted);
    }

    /// What nobody needs any more
    fn forget(&mut self) {
        let confirmed = self.confirmed();
        self.before.retain(|step, _| *step > confirmed);
        let done = self.now.min(confirmed).saturating_sub(self.rollback);
        for c in &mut self.clients {
            // Only the host passes on what is not its own.
            let sent_on = self.me == HOST || c.id == self.me;
            let has = self.peers.iter().filter(|p| sent_on && p.id != c.id).filter_map(|p| p.has.get(&c.id)).min().copied().unwrap_or(u64::MAX);
            while c.first < has.min(done) && c.turns.len() > 1 {
                c.turns.pop_front();
                c.first += 1;
            }
            while c.standings.len() > 1 && c.standings[1].from <= done {
                c.standings.remove(0);
            }
        }
    }

    /// Something that came from a peer. Whatever is not from this epoch is left alone. Err: they do not keep to the rules.
    pub fn receive(&mut self, peer: u8, m: &Message) -> Result<(), String> {
        /// More than anyone sends before they need something from here
        const MOST: usize = 4 * (MOST_ROLLBACK + MOST_DELAY) as usize;
        let Some(who) = self.peers.iter_mut().find(|p| p.id == peer) else { return Ok(()) };
        if m.epoch == self.epoch.wrapping_add(1) {
            // They are there already. A datagram comes again.
            if self.reliable && m.step > 0 {
                if self.next.len() > MOST * SLOT_COUNT {
                    return Err(format!("client {peer} is too far ahead"));
                }
                self.next.push((peer, m.clone()));
            }
            return Ok(());
        }
        if m.epoch != self.epoch {
            return match &mut self.last {
                Some(last) if last.epoch == m.epoch => last.receive(peer, m),
                _ => Ok(()),
            };
        }
        who.heard = true;
        if m.step == 0 {
            for part in m.parts.iter().filter(|p| p.kind == ACK) {
                self.acknowledged(peer, &part.data).ok_or("bad acknowledgement")?;
            }
            return Ok(());
        }
        for (from, turn) in Turn::read(&m.parts).ok_or("bad turn")? {
            // Only the host speaks for others.
            if from == self.me || self.me == HOST && from != peer {
                return Err(format!("client {peer} spoke for client {from}"));
            }
            if turn.events.iter().any(|e| matches!(e, Event::Tune(rollback, delay) if from != HOST || *rollback > MOST_ROLLBACK || *delay > MOST_DELAY)) {
                return Err(format!("client {from} cannot change that"));
            }
            if self.me == HOST && turn.events.contains(&Event::Leave) {
                return Err(format!("client {peer} left by itself"));
            }
            self.take(from, m.step, turn)?;
        }
        Ok(())
    }

    fn take(&mut self, from: u8, step: u64, turn: Turn) -> Result<(), String> {
        let (now, rollback) = (self.now, self.rollback);
        let Some(client) = self.clients.iter_mut().find(|c| c.id == from) else { return Ok(()) };
        // Again, or after a gap, which will be filled; or they have been given up.
        if step != client.last() + 1 || client.known() == u64::MAX {
            return Ok(());
        }
        // Nobody can be that far ahead.
        if step > now + 2 * (MOST_ROLLBACK + MOST_DELAY) + 2 {
            return Ok(());
        }
        self.heard.extend(turn.events.iter().filter_map(|e| if let Event::Hash(step, hash) = e { Some((from, *step, *hash)) } else { None }));
        client.add(turn, rollback)?;
        // Everything that was guessed from here on may be wrong, as guesses go by what was last known.
        if step <= now && self.wrong.is_none_or(|w| w > step) {
            let used = |s: u64| self.before.get(&s).map(|b| b.1);
            self.wrong = (step..=now).find(|s| used(*s).is_some_and(|u| u != self.pads(*s))).map_or(self.wrong, |s| Some(self.wrong.map_or(s, |w| w.min(s))));
        }
        Ok(())
    }

    /// For the host: this client's connection is gone. The host ends their part for them, so that all of the others see the
    /// same.
    pub fn drop_client(&mut self, id: u8) -> Result<(), String> {
        self.peers.retain(|p| p.id != id);
        self.last.iter_mut().for_each(|l| l.peers.retain(|p| p.id != id));
        let rollback = self.rollback;
        let Some(client) = self.clients.iter().find(|c| c.id == id).filter(|c| c.gone_from().is_none()) else { return Ok(()) };
        let first = client.last() + 1;
        for step in first..first + rollback.max(1) {
            let client = self.clients.iter().find(|c| c.id == id).expect("it was just there");
            let slots = client.at(step).slots;
            let pads = (0..SLOT_COUNT as u8).filter(|s| slots >> s & 1 != 0).map(|s| (s, Pad::default())).collect();
            self.take(id, step, Turn { events: if step == first { vec![Event::Leave] } else { Vec::new() }, pads })?;
        }
        Ok(())
    }

    /// Everybody who is still there, and their slots
    pub fn seats(&self) -> Vec<(u8, u64)> {
        self.clients.iter().filter(|c| c.gone_from().is_none()).map(|c| (c.id, c.at(c.last() + 1).slots)).collect()
    }

    /// Who paused the game, in the last step that was run
    pub fn paused_by(&self) -> Option<u8> {
        self.clients.iter().find(|c| c.at(self.now).paused && c.at(self.now).here).map(|c| c.id)
    }

    /// Who is still there
    pub fn present(&self) -> Vec<u8> {
        self.clients.iter().filter(|c| c.gone_from().is_none()).map(|c| c.id).collect()
    }

    fn acknowledged(&mut self, peer: u8, data: &[u8]) -> Option<()> {
        let mut r = Reader(data);
        let peer = self.peers.iter_mut().find(|p| p.id == peer)?;
        let ahead = r.i16()? as i32;
        while !r.0.is_empty() {
            let (id, step) = (r.u8()?, r.u48()?);
            // Only what was sent to them
            let last = self.clients.iter().find(|c| c.id == id)?.last();
            let has = peer.has.get_mut(&id)?;
            *has = step.min(last).max(*has);
        }
        peer.ahead = ahead;
        Some(())
    }

    /// By how many steps this device is ahead of the others. It should run a little slower while that is more than about one.
    pub fn lead(&self) -> f64 {
        self.peers.iter().map(|p| (self.ahead_of(p.id) - p.ahead) as f64 / 2.0).fold(f64::NEG_INFINITY, f64::max).max(-99.0)
    }

    /// As far as is known here: their turns come as many steps early as ours.
    fn ahead_of(&self, id: u8) -> i32 {
        let last = self.clients.iter().find(|c| c.id == id).map_or(0, Client::last);
        (self.now as i64 + self.own().last() as i64 - self.taken as i64 - last as i64).clamp(-999, 999) as i32
    }

    /// What is to be sent now, and to whom: what they do not have yet, and what is here. Best after each `tick`, and some
    /// times a second while waiting
    pub fn send(&mut self) -> Vec<(u8, Message)> {
        let mut out = self.last.as_mut().map_or(Vec::new(), |l| l.send());
        // Who is in this epoch has all of the one before.
        self.last.take_if(|_| self.peers.iter().all(|p| p.heard));
        for i in 0..self.peers.len() {
            let peer = &self.peers[i];
            let to = peer.id;
            let mut data = (self.ahead_of(to) as i16).to_le_bytes().to_vec();
            for c in self.clients.iter().filter(|c| c.id != self.me && (self.me != HOST || c.id == to)) {
                data.push(c.id);
                data.extend(&c.last().to_le_bytes()[..6]);
            }
            out.push((to, Message { epoch: self.epoch, step: 0, parts: vec![Part { kind: ACK, data }] }));
            let theirs: Vec<(&Client, u64)> = self.clients.iter().filter(|c| c.id != to && (self.me == HOST || c.id == self.me))
                .map(|c| (c, if self.reliable { peer.sent[&c.id] } else { peer.has[&c.id] })).collect();
            let first = theirs.iter().map(|t| t.1 + 1).min().unwrap_or(1);
            let last = theirs.iter().map(|t| t.0.last()).max().unwrap_or(0);
            let mut size = 0;
            for step in first..=last {
                let parts: Vec<Part> = theirs.iter().filter(|t| step > t.1).filter_map(|t| Some(t.0.turn(step)?.parts(t.0.id))).flatten().collect();
                size += parts.iter().map(|p| p.data.len() + 3).sum::<usize>() + 17;
                // The rest once they have these: what comes after a gap is of no use.
                if !self.reliable && size > 4 * DATAGRAM {
                    break;
                }
                if !parts.is_empty() {
                    out.push((to, Message { epoch: self.epoch, step, parts }));
                }
            }
            if self.reliable {
                let sent: Vec<(u8, u64)> = theirs.iter().map(|t| (t.0.id, t.0.last())).collect();
                self.peers[i].sent.extend(sent);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A machine that remembers everything it was given
    #[derive(Default, Clone)]
    struct Toy {
        state: u64,
        steps: u64,
        /// What was seen, for the player
        seen: u64,
        saves: u64,
        fault: Option<u64>,
        /// Counts, but is not in the state, as in Genesis Plus GX: each load forgets it.
        hidden: Option<u64>,
        /// Steps after a reset in which it does something else, which are not in the state either
        dead: u64,
    }

    impl Machine for Toy {
        fn save(&mut self) -> Result<Vec<u8>, String> {
            self.saves += 1;
            Ok([self.state.to_le_bytes(), self.steps.to_le_bytes()].concat())
        }

        fn load(&mut self, state: &[u8]) -> Result<(), String> {
            let mut r = Reader(state);
            (self.state, self.steps) = (r.u64().unwrap(), r.u64().unwrap());
            self.hidden = self.hidden.map(|_| 0);
            Ok(())
        }

        fn settles(&self) -> bool {
            self.hidden.is_some()
        }

        fn run(&mut self, pads: &[Pad; SLOT_COUNT], seen: bool, _step: u64) -> u64 {
            if self.dead > 0 {
                self.dead -= 1;
                self.state = self.state.wrapping_add(self.dead);
            }
            for (i, p) in pads.iter().enumerate() {
                let n = p.buttons as u64 ^ (p.sticks[0] as u64) << 16 ^ (i as u64) << 40;
                self.state = (self.state ^ n).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23);
            }
            self.steps += 1;
            if let Some(hidden) = &mut self.hidden {
                *hidden += 1;
                self.state ^= *hidden;
            }
            self.seen += seen as u64;
            if self.fault == Some(self.steps) {
                self.state ^= 1;
            }
            self.state
        }

        fn happen(&mut self, event: &Event) {
            if *event == Event::Reset {
                (self.state, self.dead) = (1, 2);
            }
        }
    }

    struct Chance(u64);

    impl Chance {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) % below
        }
    }

    /// Devices, and a network between them that delays, loses, repeats and reorders
    struct Net {
        all: Vec<(Session, Toy)>,
        chance: Chance,
        way: Vec<(u64, u8, u8, Message)>,
        time: u64,
        /// Up to so long, and one of so many is lost (0: none)
        latency: u64,
        loss: u64,
        reliable: bool,
        cut: Vec<u8>,
        /// Presses for each device, by step
        done: Vec<u64>,
    }

    impl Net {
        fn new(slots: &[u64], settings: (u64, u64), latency: u64, loss: u64, seed: u64) -> Net {
            let clients: Vec<(u8, u64)> = slots.iter().enumerate().map(|(i, s)| (i as u8, *s)).collect();
            let reliable = loss == 0;
            let all = clients.iter().map(|c| (Session::new(c.0, &clients, settings, reliable, (5, 0)), Toy::default())).collect();
            Net { all, chance: Chance(seed), way: Vec::new(), time: 0, latency, loss, reliable, cut: Vec::new(), done: vec![0; slots.len()] }
        }

        fn round(&mut self) {
            self.time += 1;
            let mut due = Vec::new();
            self.way.retain(|m| {
                let now = m.0 <= self.time;
                if now {
                    due.push((m.1, m.2, m.3.clone()));
                }
                !now
            });
            for (from, to, m) in due {
                if !self.cut.contains(&from) && !self.cut.contains(&to) {
                    self.all[to as usize].0.receive(from, &m).unwrap();
                }
            }
            for i in 0..self.all.len() {
                // Not all at the same speed
                if self.cut.contains(&(i as u8)) || self.chance.next(10) == 0 {
                    continue;
                }
                let press = self.chance.next(4) as u16 * (self.chance.next(3) == 0) as u16;
                let (s, m) = &mut self.all[i];
                if !matches!(s.tick(m, |slot| Pad { buttons: press << slot % 8, sticks: [press as i16, 0, 0, 0], ..Pad::default() }).unwrap(), Tick::Waiting(_)) {
                    self.done[i] += 1;
                }
                for (to, m) in self.all[i].0.send() {
                    if self.loss > 0 && self.chance.next(self.loss) == 0 {
                        continue;
                    }
                    // What is reliable also keeps its order.
                    let wait = if self.reliable { self.latency } else { 1 + self.chance.next(self.latency.max(1)) };
                    if !self.reliable && self.chance.next(10) == 0 {
                        self.way.push((self.time + wait + 3, i as u8, to, m.clone()));
                    }
                    let medium = super::super::wire::Medium::Udp { key: 1 };
                    let data = m.encode(medium).unwrap();
                    assert!(data.len() <= DATAGRAM);
                    self.way.push((self.time + wait, i as u8, to, Message::decode(&data, medium).unwrap().unwrap().0));
                }
            }
        }

        /// Until everybody that is there has got so far
        fn until(&mut self, step: u64) {
            for _ in 0..step * 60 + 5000 {
                if (0..self.all.len()).filter(|i| !self.cut.contains(&(*i as u8))).all(|i| self.all[i].0.now() >= step) {
                    return;
                }
                self.round();
            }
            panic!("stuck at {:?}", self.all.iter().map(|a| (a.0.now(), a.0.confirmed())).collect::<Vec<_>>());
        }

        /// The hashes of all that are there, up to the last that all have
        fn same(&self) -> bool {
            let here: Vec<&Session> = self.all.iter().map(|a| &a.0).filter(|s| !self.cut.contains(&s.me)).collect();
            let common: Vec<u64> = here[0].hashes.keys().copied().filter(|k| here.iter().all(|s| s.hashes.contains_key(k))).collect();
            assert!(!common.is_empty());
            common.iter().all(|k| here.iter().all(|s| s.hashes[k] == here[0].hashes[k]))
        }
    }

    #[test]
    fn all_stay_the_same() {
        for (rollback, delay) in [(0, 0), (0, 2), (1, 0), (4, 2), (8, 0), (30, 16)] {
            for (latency, loss) in [(1, 0), (6, 0), (4, 5), (12, 3)] {
                for slots in [&[1, 2][..], &[1, 2, 0, 1 << 40 | 2], &[0, 1, 1]] {
                    let mut net = Net::new(slots, (rollback, delay), latency, loss, 7 + rollback * 31 + latency);
                    net.until(400);
                    let what = format!("rollback {rollback}, delay {delay}, latency {latency}, loss {loss}, {slots:?}");
                    assert!(net.same(), "{what}");
                    assert!(net.all.iter().all(|a| a.0.drifted.is_none()), "{what}");
                    for (s, toy) in &net.all {
                        // The player saw each step once, and nothing is kept for good.
                        assert_eq!((toy.seen, toy.steps), (s.now(), s.now()), "{what}");
                        assert!(rollback > 0 || toy.saves == 0 && s.again == 0, "{what}");
                        assert!(s.before.len() <= rollback as usize + 2 && s.clients.iter().all(|c| c.turns.len() < 200), "{what}");
                    }
                }
            }
        }
    }

    #[test]
    fn rolls_back_where_it_has_to() {
        let mut net = Net::new(&[1, 2], (8, 0), 3, 0, 3);
        net.until(300);
        assert!(net.all.iter().all(|a| a.0.again > 0));
        // With enough delay nothing has to be guessed.
        let mut net = Net::new(&[1, 2], (8, 16), 2, 0, 3);
        net.until(300);
        assert!(net.all.iter().all(|a| a.0.again == 0), "{:?}", net.all.iter().map(|a| a.0.again).collect::<Vec<_>>());
    }

    #[test]
    fn resets_leave_all_the_same() {
        for seed in 1..12 {
            let mut net = Net::new(&[1, 2], (6, 1), 4, 5, seed);
            for i in 1..8 {
                net.until(i * 50);
                net.all[0].0.say(Event::Reset);
            }
            net.until(600);
            assert!(net.same() && net.all.iter().all(|a| a.0.drifted.is_none() && a.0.again > 0 && a.0.agreed > 0), "{seed} {} {:?}", net.same(), net.all.iter().map(|a| (a.0.now(), a.0.drifted, a.0.again, a.0.agreed)).collect::<Vec<_>>());
        }
    }

    #[test]
    fn events_count_everywhere_at_once() {
        for (rollback, loss) in [(0, 0), (6, 4)] {
            let mut net = Net::new(&[1, 2, 0], (rollback, 1), 4, loss, 11);
            net.until(100);
            net.all[2].0.say(Event::Claim(1 << 3 | 1 << 35));
            net.all[1].0.say(Event::Claim(0));
            net.all[1].0.say(Event::Reset);
            net.until(300);
            assert_eq!([0, 1, 2].map(|i| net.all[i].0.slots()), [1, 0, 1 << 3 | 1 << 35]);
            assert!(net.same() && net.all.iter().all(|a| a.0.drifted.is_none()));
            // While one of them has paused it, steps go by and the machine rests.
            net.all[1].0.say(Event::Pause(true));
            net.until(400);
            let steps: Vec<u64> = net.all.iter().map(|a| a.1.steps).collect();
            assert!(steps.iter().all(|s| *s == steps[0] && *s < 330), "{steps:?}");
            net.all[1].0.say(Event::Pause(false));
            net.until(700);
            assert!(net.same() && net.all.iter().all(|a| a.0.drifted.is_none() && a.1.steps > 500));
        }
    }

    #[test]
    fn other_values_while_it_runs() {
        for (latency, loss) in [(1, 0), (6, 0), (4, 5), (12, 3)] {
            for seed in 1..8 {
                let mut net = Net::new(&[1, 2, 4], (0, 2), latency, loss, seed);
                // Whatever goes on in its core that is not in its states
                net.all.iter_mut().for_each(|a| a.1.hidden = Some(0));
                let all = [(6, 0), (0, 5), (30, 16), (3, 1), (3, 0), (0, 0), (8, 2)];
                for (i, (rollback, delay)) in all.into_iter().enumerate() {
                    net.until(100 * (i as u64 + 1));
                    if i % 2 == 0 {
                        // Two at once, and what somebody else says at the same time counts, too.
                        net.all[0].0.say(Event::Tune(9, 9));
                        net.round();
                        net.all[1].0.say(Event::Pause(i % 4 == 0));
                        net.all[2].0.say(Event::Reset);
                    }
                    net.all[0].0.say(Event::Tune(rollback, delay));
                    net.until(100 * (i as u64 + 1) + 90);
                    assert!(net.all.iter().all(|a| a.0.tuning() == (rollback, delay) && a.0.last.is_none() && a.0.next.is_empty()), "{latency} {loss} {seed}");
                    assert!(net.all.iter().all(|a| a.0.paused_by() == Some(1).filter(|_| i % 4 < 2)), "{i}");
                }
                net.until(1000);
                let what = format!("{latency} {loss} {seed}: {:?}", net.all.iter().map(|a| (a.0.now(), a.0.epoch, a.0.drifted, a.0.agreed)).collect::<Vec<_>>());
                assert!(net.same() && net.all.iter().all(|a| a.0.drifted.is_none() && a.0.agreed > 5 && (11..=16).contains(&a.0.epoch) && a.0.epoch == net.all[0].0.epoch), "{what}");
            }
        }
    }

    /// Two devices at a steady speed. Turns take `way` tenths of a frame, and the host says `to` in step 100. The result has for
    /// each device when it ran each step, in tenths, and the pads that counted for the host's player.
    fn paced(settings: (u64, u64), to: u64, way: u64, pad: impl Fn(u64) -> Pad) -> [(Vec<u64>, Vec<Pad>); 2] {
        struct Seen(Vec<Pad>);
        impl Machine for Seen {
            fn save(&mut self) -> Result<Vec<u8>, String> {
                Ok((self.0.len() as u64).to_le_bytes().to_vec())
            }
            fn load(&mut self, state: &[u8]) -> Result<(), String> {
                self.0.truncate(Reader(state).u64().unwrap() as usize);
                Ok(())
            }
            fn run(&mut self, pads: &[Pad; SLOT_COUNT], _: bool, _: u64) -> u64 {
                self.0.push(pads[0]);
                0
            }
            fn happen(&mut self, _: &Event) {}
        }
        let mut all = [0, 1].map(|me| (Session::new(me, &[(0, 1), (1, 2)], settings, true, (5, 0)), Seen(Vec::new()), Vec::new()));
        let mut under_way: Vec<(u64, usize, u8, Message)> = Vec::new();
        let mut due = [0, 0];
        for time in 0..2000 {
            let (here, later): (Vec<_>, Vec<_>) = under_way.into_iter().partition(|m| m.0 <= time);
            under_way = later;
            here.into_iter().for_each(|(_, to, from, m)| all[to].0.receive(from, &m).unwrap());
            for (i, (session, machine, ran)) in all.iter_mut().enumerate() {
                if time < due[i] {
                    continue;
                }
                if i == 0 && session.now() == 100 && session.tuning().1 != to && session.pending().is_empty() {
                    session.say(Event::Tune(settings.0, to));
                }
                let step = session.now() + 1;
                if !matches!(session.tick(machine, |_| if i == 0 { pad(step) } else { Pad::default() }).unwrap(), Tick::Waiting(_)) {
                    ran.push(time);
                    due[i] = time + 10;
                }
                under_way.extend(session.send().into_iter().map(|(to, m)| (time + way, to as usize, i as u8, m)));
            }
        }
        assert!(all.iter().all(|a| a.0.tuning() == (settings.0, to) && a.0.epoch == 5));
        all.map(|a| (a.2, a.1.0))
    }

    #[test]
    fn nobody_waits_for_another_delay() {
        for rollback in [0, 5] {
            for (from, to, way) in [(2, 3, 18), (3, 2, 18), (4, 12, 35), (12, 4, 35), (1, 9, 5), (9, 1, 5)] {
                // The first steps are at the start of the game.
                for (ran, _) in paced((rollback, from), to, way, |_| Pad::default()) {
                    assert!(ran.len() > 180 && ran[20..].windows(2).all(|r| r[1] - r[0] == 10), "{rollback} {from} {to} {way} {ran:?}");
                }
            }
        }
    }

    #[test]
    fn what_was_done_stays_while_the_delay_changes() {
        // Each step another number, and a mouse that goes by one in each
        let number = |step: u64| Pad { triggers: [step as i16, 0], buttons: 1 << (step % 16), point: crate::core::Point { moved: (1, 0), ..Default::default() }, ..Pad::default() };
        for rollback in [0, 5] {
            let [(_, more), (_, also)] = paced((rollback, 0), 8, 0, number);
            // The last ones may still be guesses.
            assert_eq!(more[..160], also[..160]);
            let steps = |pads: &[Pad]| pads.iter().map(|p| p.triggers[0]).collect::<Vec<_>>();
            let begins = steps(&more).windows(2).position(|w| w[0] == w[1]).unwrap();
            // Eight in a row count twice each, and then it goes on as before.
            let first = more[begins].triggers[0];
            let expected: Vec<i16> = (0..8).flat_map(|n| [first + n; 2]).chain((8..40).map(|n| first + n)).collect();
            assert_eq!(steps(&more[begins..begins + 48]), expected);
            assert_eq!(more[..begins + 48].iter().map(|p| p.point.moved.0 as usize).sum::<usize>(), begins + 40);

            let [(_, less), (_, also)] = paced((rollback, 8), 0, 0, number);
            assert_eq!(less[..160], also[..160]);
            // Two in one, eight times: every button and all of the movement is there.
            let begins = less.iter().position(|p| p.point.moved.0 == 2).unwrap();
            assert!(less[begins..begins + 8].iter().all(|p| p.point.moved.0 == 2 && p.buttons.count_ones() == 2), "{:?}", &less[begins..begins + 10]);
            assert!(less[begins + 8..begins + 40].iter().all(|p| p.point.moved.0 == 1 && p.buttons.count_ones() == 1));
            assert_eq!(steps(&less[begins..begins + 40]), (0..8).map(|n| less[begins].triggers[0] + 2 * n).chain((0..32).map(|n| less[begins + 8].triggers[0] + n)).collect::<Vec<_>>());
        }
    }

    #[test]
    fn someone_drops_while_the_values_change() {
        for (rollback, loss) in [(0, 0), (5, 0), (5, 4)] {
            for rounds in 0..12 {
                let mut net = Net::new(&[1, 2, 4], (rollback, 2), 5, loss, 13 + rounds);
                net.until(130);
                net.all[0].0.say(Event::Tune(4, 1));
                (0..rounds).for_each(|_| net.round());
                net.cut.push(1);
                (0..rounds % 5).for_each(|_| net.round());
                net.all[0].0.drop_client(1).unwrap();
                net.until(400);
                assert!([0, 2].iter().all(|i| net.all[*i].0.present() == [0, 2] && net.all[*i].0.tuning() == (4, 1) && net.all[*i].0.drifted.is_none()), "{rollback} {loss} {rounds}");
                assert!(net.same());
            }
        }
    }

    #[test]
    fn only_the_host_changes_the_values() {
        let turn = |from: u8, event| Message { epoch: 5, step: 1, parts: Turn { events: vec![event], pads: vec![(from, Pad::default())] }.parts(from) };
        let session = |me| Session::new(me, &[(0, 1), (1, 2)], (0, 0), true, (5, 0));
        assert!(session(0).receive(1, &turn(1, Event::Tune(1, 1))).is_err() && session(1).receive(0, &turn(0, Event::Tune(200, 1))).is_err());
        session(1).receive(0, &turn(0, Event::Tune(1, 1))).unwrap();
    }

    #[test]
    fn states_that_leave_something_out() {
        let mut net = Net::new(&[1, 2], (6, 0), 4, 0, 23);
        net.all.iter_mut().for_each(|a| a.1.hidden = Some(0));
        net.until(500);
        assert!(net.same() && net.all.iter().all(|a| a.0.drifted.is_none() && a.0.again > 0));
    }

    #[test]
    fn someone_drops() {
        for (rollback, loss) in [(0, 0), (0, 4), (5, 0), (5, 4)] {
            let mut net = Net::new(&[1, 2, 4], (rollback, 2), 5, loss, 13);
            net.until(130);
            net.cut.push(1);
            for _ in 0..50 {
                net.round();
            }
            // Nobody goes on without them, until the host says so.
            let stuck = net.all[0].0.now();
            net.round();
            assert_eq!(net.all[0].0.now(), stuck);
            net.all[0].0.drop_client(1).unwrap();
            net.until(400);
            assert_eq!([0, 2].map(|i| net.all[i].0.present()), [[0, 2], [0, 2]]);
            assert!(net.same() && net.all[0].0.drifted.is_none() && net.all[2].0.drifted.is_none(), "{rollback} {loss}");
        }
    }

    #[test]
    fn drifting_is_noticed() {
        for rollback in [0, 5] {
            let mut net = Net::new(&[1, 2], (rollback, 1), 3, 0, 17);
            net.all[1].1.fault = Some(200);
            net.until(500);
            assert_eq!(net.all[0].0.drifted, Some((1, 200)), "{rollback}");
            assert_eq!(net.all[1].0.drifted, Some((0, 200)));
        }
    }

    #[test]
    fn strangers_and_the_past_do_not_count() {
        let mut s = Session::new(0, &[(0, 1), (1, 2), (2, 0)], (0, 0), false, (5, 0));
        let m = |epoch, from, slot| Message { epoch, step: 1, parts: Turn { pads: vec![(slot, Pad::default())], ..Turn::default() }.parts(from) };
        s.receive(1, &m(4, 1, 1)).unwrap();
        s.receive(9, &m(5, 9, 1)).unwrap();
        assert_eq!(s.clients[1].last(), 0);
        // For someone else, or a slot that is not theirs
        assert!(s.receive(1, &m(5, 2, 1)).is_err() && s.receive(1, &m(5, 1, 3)).is_err());
        s.receive(1, &m(5, 1, 1)).unwrap();
        assert_eq!(s.clients[1].last(), 1);
        // Nobody can say to have what they were never sent.
        let ack = |step: u64| [&[0, 0, 0][..], &step.to_le_bytes()[..6]].concat();
        s.receive(1, &Message { epoch: 5, step: 0, parts: vec![Part { kind: ACK, data: ack(999) }] }).unwrap();
        assert_eq!(s.peers[0].has[&0], 0);
        assert!(s.receive(1, &Message { epoch: 5, step: 0, parts: vec![Part { kind: ACK, data: vec![1] }] }).is_err());
    }
}
