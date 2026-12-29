//! Before a game of netplay begins: everyone takes their gamepads in the gamepad setup, sees what the others take, and once
//! all are ready there is a countdown on all devices. Several may take the same one. The host says at the end who has what,
//! so that the same is plugged in everywhere.
use super::link::{is_turn, Incoming, Link};
use super::play::{Start, LEAVE};
use super::session::HOST;
use super::wire::Message;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// What a player has taken so far; the host passes it on.
const SEATS: u8 = 0x15;
/// From the host: all are ready, and this is who has what.
const GO: u8 = 0x16;
/// From the host, before that, in pieces: is it the last (1), and what the game had saved
const SAVED: u8 = 0x17;
/// The same if each player has a console: whose it is, before that. From everyone
const OWN_SAVED: u8 = 0x18;

const PIECE: usize = 48 << 10;

const COUNTDOWN: Duration = Duration::from_secs(3);
/// Loading a large game can take a while, during which nothing is heard of a device.
pub const PATIENCE: Duration = Duration::from_secs(90);

/// What somebody takes
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taken {
    /// If there are several: the console that all gamepads of this device are at, by whose it is. None: still being chosen
    pub console: Option<u8>,
    /// The console's ports, and which of its gamepads there, once that is decided
    pub ports: Vec<(usize, Option<usize>)>,
    pub tap: usize,
    pub ready: bool,
}

impl Taken {
    fn json(&self) -> Value {
        json!({ "console": self.console, "ports": self.ports, "tap": self.tap, "ready": self.ready })
    }

    fn read(v: &Value) -> Option<Taken> {
        let ports: Vec<(usize, Option<usize>)> = serde_json::from_value(v["ports"].clone()).ok()?;
        let console: Option<u8> = serde_json::from_value(v["console"].clone()).ok()?;
        ports.iter().all(|p| p.0 < crate::core::PORTS && p.1.is_none_or(|t| t < 100)).then_some(())?;
        Some(Taken { console, ports, tap: v["tap"].as_u64()? as usize, ready: v["ready"].as_bool()? })
    }
}

pub struct Taking {
    link: Link,
    start: Start,
    all: BTreeMap<u8, Taken>,
    /// Where this device's players are: see `Taken::console`
    console: Option<u8>,
    /// The consoles that somebody is at, once that is settled
    used: Vec<u8>,
    go: Option<Instant>,
    saved: Option<Vec<u8>>,
    /// If each has a console: what it had saved. Complete when the countdown begins, as nobody is ready before they said all of it
    each_saved: BTreeMap<u8, Vec<u8>>,
    /// Turns of those whose countdown was over a little earlier
    early: Vec<(u8, Message)>,
    /// Something is different since `news`.
    changed: bool,
    shown: u32,
    /// Those that left meanwhile
    left: Vec<String>,
    called_off: bool,
}

thread_local!(static NOW: RefCell<Option<Taking>> = const { RefCell::new(None) });

/// What is done with the gamepads during `what` is for all devices. `saved`: the game's saved data, which is the host's
/// for all.
pub fn during<T>(start: Start, saved: Vec<u8>, what: impl FnOnce() -> T) -> Result<(T, Taking), String> {
    let mut link = Link::take_over(&start.link).ok_or("the connection was not handed over")?;
    link.wait_for(Some(PATIENCE));
    let mut each_saved = BTreeMap::new();
    if start.each {
        let pieces = saved.chunks(PIECE).count().max(1);
        for to in start.players.iter().map(|p| p.id).filter(|id| *id != start.me && (start.is_host() || *id == HOST)) {
            for n in 0..pieces {
                link.send_sure(to, OWN_SAVED, [&[start.me, (n + 1 == pieces) as u8], saved.chunks(PIECE).nth(n).unwrap_or_default()].concat());
            }
        }
        each_saved.insert(start.me, saved);
    } else if start.is_host() && !start.packets {
        let pieces = saved.chunks(PIECE).count().max(1);
        for p in start.players.iter().filter(|p| p.id != HOST) {
            for n in 0..pieces {
                let piece = saved.chunks(PIECE).nth(n).unwrap_or_default();
                link.send_sure(p.id, SAVED, [&[(n + 1 == pieces) as u8], piece].concat());
            }
        }
    }
    let all = start.players.iter().map(|p| (p.id, Taken::default())).collect();
    NOW.set(Some(Taking { link, start, all, console: None, used: Vec::new(), go: None, saved: None, each_saved, early: Vec::new(), changed: true, shown: 0, left: Vec::new(), called_off: false }));
    let result = what();
    let taking = NOW.take().ok_or("it was there")?;
    Ok((result, taking))
}

/// None: this is no netplay, or it has begun.
pub fn with<T>(what: impl FnOnce(&mut Taking) -> T) -> Option<T> {
    NOW.with_borrow_mut(|t| t.as_mut().map(what))
}

/// To be called often
pub fn meanwhile() {
    with(Taking::tick);
}

/// One of the others in the gamepad setup
#[derive(Clone, Debug, PartialEq)]
pub struct Other {
    pub name: String,
    pub colour: [u8; 3],
    pub taken: Taken,
}

/// One of several consoles
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// Whose it is: with their name, and what they had saved
    pub owner: u8,
    pub name: String,
    /// The players who are at it, also this device's
    pub there: Vec<String>,
    /// Can this device's players be at it?
    pub open: bool,
}

/// How it ended
pub struct Settled {
    pub start: Start,
    pub link: Link,
    /// Turns of those whose countdown was over a little earlier
    pub early: Vec<(u8, Message)>,
    /// The host's saved data
    pub saved: Option<Vec<u8>>,
    pub each_saved: BTreeMap<u8, Vec<u8>>,
    /// If every device runs all consoles: those that somebody is at, in their order, and this device's. By whose they are
    pub used: Vec<u8>,
    pub console: u8,
    pub left: Vec<String>,
}

impl Taking {
    /// What this device's players have taken. The console is what `choose` said.
    pub fn take(&mut self, taken: Taken) {
        let taken = Taken { console: self.console, ..taken };
        if self.go.is_some() || self.all.get(&self.start.me) == Some(&taken) {
            return;
        }
        let words = json!({ "who": self.start.me, "taken": taken.json() }).to_string().into_bytes();
        self.all.insert(self.start.me, taken);
        self.changed = true;
        for id in self.peers() {
            self.link.send_sure(id, SEATS, words.clone());
        }
    }

    fn peers(&self) -> Vec<u8> {
        if self.start.is_host() { self.start.players.iter().map(|p| p.id).filter(|id| *id != HOST).collect() } else { vec![HOST] }
    }

    fn tick(&mut self) {
        for incoming in self.link.receive() {
            match incoming {
                Incoming::Message(from, m) if is_turn(&m) || m.parts.iter().any(|p| p.kind == super::wire::PACKET) => self.early.push((from, m)),
                Incoming::Message(from, m) => m.parts.iter().for_each(|p| self.said(from, p.kind, &p.data)),
                Incoming::Gone(id) => self.lose(id),
                Incoming::Knock(from, _) => self.link.refuse(from, "playing"),
                _ => {}
            }
        }
        if self.start.is_host() && self.go.is_none() && self.all.values().all(|t| t.ready) {
            let all = self.settled();
            let words = json!(all.iter().map(|(id, t)| (id, t.json())).collect::<Vec<_>>()).to_string().into_bytes();
            self.peers().into_iter().for_each(|id| self.link.send_sure(id, GO, words.clone()));
            self.settle(all);
        }
        if let Some(n) = self.seconds() {
            self.changed |= std::mem::replace(&mut self.shown, n) != n;
        }
    }

    fn said(&mut self, from: u8, kind: u8, data: &[u8]) {
        let from_host = from == HOST && !self.start.is_host();
        match kind {
            SEATS => {
                let v: Value = serde_json::from_slice(data).unwrap_or_default();
                let who = v["who"].as_u64().and_then(|w| u8::try_from(w).ok()).filter(|w| from_host || *w == from);
                let (Some(who), Some(taken)) = (who.filter(|w| self.all.contains_key(w) && *w != self.start.me), Taken::read(&v["taken"])) else { return };
                if self.go.is_some() {
                    return;
                }
                self.all.insert(who, taken);
                self.changed = true;
                if self.start.is_host() {
                    self.peers().into_iter().filter(|id| *id != from).for_each(|id| self.link.send_sure(id, SEATS, data.to_vec()));
                }
            }
            GO if from_host => {
                let all: Vec<(u8, Value)> = serde_json::from_slice(data).unwrap_or_default();
                let all: Option<BTreeMap<u8, Taken>> = all.into_iter().map(|(id, t)| Some((id, Taken::read(&t)?))).collect();
                if let Some(all) = all.filter(|a| a.contains_key(&self.start.me)) {
                    self.start.players.retain(|p| all.contains_key(&p.id));
                    self.settle(all);
                }
            }
            SAVED if from_host => self.saved.get_or_insert_default().extend_from_slice(data.get(1..).unwrap_or_default()),
            OWN_SAVED => {
                let [who, _, piece @ ..] = data else { return };
                if *who == self.start.me || !(from_host || *who == from) {
                    return;
                }
                self.each_saved.entry(*who).or_default().extend_from_slice(piece);
                if self.start.is_host() {
                    self.peers().into_iter().filter(|id| *id != from).for_each(|id| self.link.send_sure(id, OWN_SAVED, data.to_vec()));
                }
            }
            LEAVE => {
                let who = if from_host { data.first().copied().unwrap_or(HOST) } else { from };
                self.lose(who);
            }
            _ => {}
        }
    }

    /// Somebody is not there any more. Without the host this device goes on alone.
    fn lose(&mut self, id: u8) {
        let gone: Vec<u8> = self.start.players.iter().map(|p| p.id).filter(|p| *p != self.start.me && (*p == id || id == HOST)).collect();
        for id in gone {
            self.left.extend(self.start.players.iter().find(|p| p.id == id).map(|p| p.name.clone()));
            self.start.players.retain(|p| p.id != id);
            self.all.remove(&id);
            self.changed = true;
        }
        if self.start.is_host() {
            self.peers().into_iter().for_each(|to| self.link.send_sure(to, LEAVE, vec![id]));
        } else if id == HOST && self.go.is_none() {
            // Nobody else says when.
            self.called_off = true;
            self.start.me = HOST;
            let own = self.all.pop_first().map(|t| t.1).unwrap_or_default();
            self.all = [(HOST, own)].into();
            self.start.players.iter_mut().for_each(|p| p.id = HOST);
        }
    }

    /// The same for all: of several gamepads for one port, that of whoever came first counts.
    fn settled(&self) -> BTreeMap<u8, Taken> {
        let mut types: BTreeMap<(u8, usize), usize> = BTreeMap::new();
        for (id, taken) in &self.all {
            for (port, kind) in &taken.ports {
                if let Some(kind) = kind {
                    types.entry((self.console_of(*id), *port)).or_insert(*kind);
                }
            }
        }
        self.all.iter().map(|(id, t)| {
            let console = self.console_of(*id);
            let ports = t.ports.iter().map(|p| (p.0, types.get(&(console, p.0)).copied())).collect();
            (*id, Taken { console: Some(console), ports, tap: self.tap_of(console), ready: true })
        }).collect()
    }

    fn settle(&mut self, all: BTreeMap<u8, Taken>) {
        self.used = all.values().filter_map(|t| t.console).collect::<std::collections::BTreeSet<u8>>().into_iter().collect();
        (self.all, self.go, self.changed) = (all, Some(Instant::now()), true);
    }

    /// The console that somebody is at, or would be if they do not say. That of someone who left is not there any more.
    fn console_of(&self, id: u8) -> u8 {
        if self.shares() {
            return HOST;
        }
        let chosen = self.all.get(&id).and_then(|t| t.console).filter(|_| self.start.each);
        chosen.filter(|c| self.go.is_some() || self.start.players.iter().any(|p| p.id == *c)).unwrap_or(id)
    }

    /// The multitap at a console is that of whoever came first.
    fn tap_of(&self, console: u8) -> usize {
        self.all.iter().find(|(id, _)| self.console_of(**id) == console).map_or(0, |(_, t)| t.tap)
    }

    /// Where this device's players are from now on. None: they are choosing.
    pub fn choose(&mut self, console: Option<u8>) {
        self.console = console;
    }

    /// The console that this device's players were at last, or begin with
    pub fn console(&self) -> u8 {
        self.console_of(self.start.me)
    }

    /// What there is to choose from
    pub fn places(&self) -> Vec<Place> {
        self.start.players.iter().map(|p| {
            let there = self.start.players.iter().filter(|o| self.console_of(o.id) == p.id && self.all.get(&o.id).is_some_and(|t| t.console.is_some()));
            Place { owner: p.id, name: p.name.clone(), there: there.map(|o| o.name.clone()).collect(), open: self.start.each || p.id == self.start.me }
        }).collect()
    }

    /// Those of the others who are at the same console as this device's players
    pub fn beside(&self) -> Vec<Other> {
        let here = |id: u8| self.console_of(id) == self.console() && (self.shares() || self.all.get(&id).is_some_and(|t| t.console.is_some()));
        self.start.players.iter().filter(|p| p.id != self.start.me && here(p.id)).filter_map(|p| self.other(p)).collect()
    }

    /// Is there something new to show?
    pub fn news(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn others(&self) -> Vec<Other> {
        self.start.players.iter().filter(|p| p.id != self.start.me).filter_map(|p| self.other(p)).collect()
    }

    fn other(&self, p: &super::play::Player) -> Option<Other> {
        Some(Other { name: p.name.clone(), colour: p.colour, taken: self.all.get(&p.id)?.clone() })
    }

    /// The ports are of one console for all, not of one for each.
    pub fn shares(&self) -> bool {
        !self.start.packets && !self.start.each
    }

    /// Does this device say which multitap there is at its console?
    pub fn leads(&self) -> bool {
        let first = self.all.keys().find(|id| self.console_of(**id) == self.console());
        first.is_none_or(|id| *id == self.start.me)
    }

    /// The host went away before the countdown: there will be no game.
    pub fn is_called_off(&self) -> bool {
        self.called_off
    }

    /// Which of the devices at its console this is, so that each begins at a port of its own
    pub fn place(&self) -> usize {
        self.start.players.iter().filter(|p| self.console_of(p.id) == self.console()).position(|p| p.id == self.start.me).unwrap_or(0)
    }

    /// Who is not ready yet
    pub fn awaited(&self) -> Vec<String> {
        self.others().into_iter().filter(|o| !o.taken.ready).map(|o| o.name).collect()
    }

    /// Of the countdown: 3, 2, 1, and 0 when the game begins
    pub fn seconds(&self) -> Option<u32> {
        self.go.map(|g| COUNTDOWN.saturating_sub(g.elapsed()).as_secs_f64().ceil() as u32)
    }

    /// The multitap at this device's console
    pub fn tap(&self) -> usize {
        self.tap_of(self.console())
    }

    /// Everything that is taken there, once it is settled
    pub fn ports(&self) -> Vec<(usize, Option<usize>)> {
        self.all.iter().filter(|(id, _)| self.console_of(**id) == self.console()).flat_map(|(_, t)| t.ports.clone()).collect()
    }

    /// For the game that begins now
    pub fn done(mut self) -> Settled {
        let console = self.console();
        // Whoever is at another's console opens it now, which takes a while.
        let moved = self.start.each && self.all.iter().any(|(id, t)| t.console.is_some_and(|c| c != *id));
        self.link.wait_for(moved.then_some(PATIENCE));
        let consoles: BTreeMap<u8, u8> = self.start.players.iter().map(|p| (p.id, self.console_of(p.id))).collect();
        for player in &mut self.start.players {
            let taken = self.all.get(&player.id).cloned().unwrap_or_default();
            player.slots = if self.start.packets || self.start.each { 1 << consoles[&player.id].min(63) } else { taken.ports.iter().fold(0, |all, p| all | 1 << p.0) };
        }
        Settled { start: self.start, link: self.link, early: self.early, saved: self.saved, each_saved: self.each_saved, used: self.used, console, left: self.left }
    }

    /// Nothing comes of it: how the connection is left
    pub fn give_up(mut self) -> Value {
        self.peers().into_iter().for_each(|id| self.link.send_sure(id, LEAVE, vec![self.start.me]));
        self.link.describe()
    }
}

#[cfg(test)]
mod tests {
    use super::super::play::Player;
    use super::*;

    /// They are on their own, not in `NOW`.
    fn three(tcp: bool) -> Vec<Taking> {
        let mut host = Link::host(tcp, 0).unwrap();
        let at = std::net::SocketAddr::new("127.0.0.1".parse().unwrap(), host.port().unwrap());
        let mut clients: Vec<Link> = (0..2).map(|_| Link::join(tcp, at, vec![1]).unwrap()).collect();
        let (mut next, mut ids) = (1, vec![0; 2]);
        while ids.contains(&0) {
            for incoming in host.receive() {
                if let Incoming::Knock(from, _) = incoming {
                    host.accept(from, next, b"");
                    next += 1;
                }
            }
            for (link, id) in clients.iter_mut().zip(&mut ids) {
                for incoming in link.receive() {
                    if let Incoming::Welcome(n, _) = incoming {
                        *id = n;
                    }
                }
            }
        }
        let players: Vec<Player> = (0..3).map(|id| Player { id, name: format!("P{id}"), colour: [0; 3], slots: 0 }).collect();
        [0].into_iter().chain(ids).zip([host].into_iter().chain(clients)).map(|(me, link)| {
            let start = Start { me, players: players.clone(), ..Default::default() };
            Taking { link, all: players.iter().map(|p| (p.id, Taken::default())).collect(), start, console: None, used: Vec::new(), go: None, saved: None, each_saved: BTreeMap::new(), early: Vec::new(), changed: true, shown: 0, left: Vec::new(), called_off: false }
        }).collect()
    }

    fn run(all: &mut [Taking], until: &dyn Fn(&[Taking]) -> bool) {
        let start = Instant::now();
        while !until(all) {
            assert!(start.elapsed() < Duration::from_secs(10));
            all.iter_mut().for_each(Taking::tick);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn all_end_with_the_same() {
        for tcp in [true, false] {
            let mut all = three(tcp);
            let taken = |port, kind, tap, ready| Taken { console: None, ports: vec![(port, kind)], tap, ready };
            all[2].take(taken(0, Some(3), 1, true));
            all[0].take(taken(0, Some(2), 0, true));
            run(&mut all, &|a| a[1].others().iter().filter(|o| o.taken.ready).count() == 2);
            assert!(all.iter().all(|t| t.go.is_none()) && all[0].awaited().len() == 1);
            all[1].take(taken(1, Some(1), 5, true));
            run(&mut all, &|a| a.iter().all(|t| t.seconds() == Some(0)));
            let ports = all[0].ports();
            assert!(ports.iter().filter(|p| p.0 == 0).all(|p| p.1 == Some(2)), "both share it: {ports:?}");
            assert!(all.iter().all(|t| t.ports() == ports && t.tap() == 0));
            let starts: Vec<Vec<u64>> = all.into_iter().map(|t| t.done().start.players.iter().map(|p| p.slots).collect()).collect();
            assert!(starts.iter().all(|s| *s == starts[0]) && starts[0].iter().sum::<u64>() == 4);
        }
    }

    #[test]
    fn at_consoles() {
        let mut all = three(true);
        all.iter_mut().for_each(|t| t.start.each = true);
        let ids: Vec<u8> = all.iter().map(|t| t.start.me).collect();
        assert_eq!((all[1].console(), all[1].places().len(), all[1].beside().len()), (ids[1], 3, 0));
        let taken = |ready| Taken { ports: vec![(0, Some(0))], ready, ..Default::default() };
        // Two at the last one's, and one at a console that nobody else is at.
        for (at, console) in [(0, ids[2]), (1, ids[1]), (2, ids[2])] {
            all[at].choose(Some(console));
            all[at].take(taken(at != 1));
        }
        run(&mut all, &|a| a[0].beside().len() == 1 && a[2].beside().len() == 1 && a[1].others().iter().all(|o| o.taken.ready));
        assert!(all[1].beside().is_empty() && all[0].leads() && !all[2].leads() && all[2].place() == 1);
        assert_eq!(all[1].places().iter().find(|p| p.owner == ids[2]).unwrap().there.len(), 2);
        all[1].take(taken(true));
        run(&mut all, &|a| a.iter().all(|t| t.seconds() == Some(0)));
        let mut used = vec![ids[1], ids[2]];
        used.sort();
        for (t, console) in all.into_iter().zip([ids[2], ids[1], ids[2]]) {
            let settled = t.done();
            assert_eq!((&settled.used, settled.console), (&used, console));
            assert!(settled.start.players.iter().all(|p| p.slots == 1 << if p.id == ids[1] { ids[1] } else { ids[2] }));
        }
    }

    /// Whose console is gone is at their own again.
    #[test]
    fn a_console_leaves() {
        let mut all = three(true);
        all.iter_mut().for_each(|t| t.start.each = true);
        let gone = all[1].start.me;
        all[2].choose(Some(gone));
        all[2].take(Taken::default());
        run(&mut all, &|a| a[0].places().iter().any(|p| p.owner == gone && p.there.len() == 1));
        all.remove(1).give_up();
        run(&mut all, &|a| a.iter().all(|t| t.start.players.len() == 2));
        let own = all[1].start.me;
        assert_eq!((all[1].console(), all[0].console_of(own)), (own, own));
    }

    #[test]
    fn some_leave() {
        let mut all = three(true);
        let (me, mut host_waits) = (all[1].start.me, all.pop().unwrap());
        // One of the others gives up.
        let gives_up = all.pop().unwrap().give_up();
        assert!(gives_up["peers"].is_array());
        all.push(host_waits);
        run(&mut all, &|a| a.iter().all(|t| !t.start.players.iter().any(|p| p.id == me)));
        host_waits = all.pop().unwrap();
        // Then the host does: the last one can still play.
        all.pop().unwrap().give_up();
        host_waits.take(Taken { console: None, ports: vec![(1, None)], tap: 0, ready: true });
        let mut last = [host_waits];
        run(&mut last, &|l| l[0].seconds() == Some(0));
        let [last] = last;
        let start = last.done().start;
        assert_eq!((start.players.len(), start.players[0].slots, start.is_host()), (1, 2, true));
    }
}
