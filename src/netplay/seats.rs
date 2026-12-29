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
const PATIENCE: Duration = Duration::from_secs(90);

/// What somebody takes
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taken {
    /// The console's ports, and which of its gamepads there, once that is decided
    pub ports: Vec<(usize, Option<usize>)>,
    pub tap: usize,
    pub ready: bool,
}

impl Taken {
    fn json(&self) -> Value {
        json!({ "ports": self.ports, "tap": self.tap, "ready": self.ready })
    }

    fn read(v: &Value) -> Option<Taken> {
        let ports: Vec<(usize, Option<usize>)> = serde_json::from_value(v["ports"].clone()).ok()?;
        ports.iter().all(|p| p.0 < crate::core::PORTS && p.1.is_none_or(|t| t < 100)).then_some(())?;
        Some(Taken { ports, tap: v["tap"].as_u64()? as usize, ready: v["ready"].as_bool()? })
    }
}

pub struct Taking {
    link: Link,
    start: Start,
    all: BTreeMap<u8, Taken>,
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
    NOW.set(Some(Taking { link, start, all, go: None, saved: None, each_saved, early: Vec::new(), changed: true, shown: 0, left: Vec::new(), called_off: false }));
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

/// How it ended
pub struct Settled {
    pub start: Start,
    pub link: Link,
    /// Turns of those whose countdown was over a little earlier
    pub early: Vec<(u8, Message)>,
    /// The host's saved data
    pub saved: Option<Vec<u8>>,
    pub each_saved: BTreeMap<u8, Vec<u8>>,
    pub left: Vec<String>,
}

impl Taking {
    /// What this device's players have taken
    pub fn take(&mut self, taken: Taken) {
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
            (self.all, self.go, self.changed) = (all, Some(Instant::now()), true);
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
                    (self.all, self.go, self.changed) = (all, Some(Instant::now()), true);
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
        let mut types: BTreeMap<usize, usize> = BTreeMap::new();
        for (port, kind) in self.all.values().flat_map(|t| &t.ports) {
            if let Some(kind) = kind {
                types.entry(*port).or_insert(*kind);
            }
        }
        let tap = self.all.values().next().map_or(0, |t| t.tap);
        self.all.iter().map(|(id, t)| (*id, Taken { ports: t.ports.iter().map(|p| (p.0, types.get(&p.0).copied())).collect(), tap, ready: true })).collect()
    }

    /// Is there something new to show?
    pub fn news(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn others(&self) -> Vec<Other> {
        self.start.players.iter().filter(|p| p.id != self.start.me).filter_map(|p| Some(Other { name: p.name.clone(), colour: p.colour, taken: self.all.get(&p.id)?.clone() })).collect()
    }

    /// The ports are of one console for all, not of one for each.
    pub fn shares(&self) -> bool {
        !self.start.packets && !self.start.each
    }

    pub fn leads(&self) -> bool {
        self.start.is_host()
    }

    /// The host went away before the countdown: there will be no game.
    pub fn is_called_off(&self) -> bool {
        self.called_off
    }

    /// Which of the devices this is, so that each begins at a port of its own; 0 if each has its own console
    pub fn place(&self) -> usize {
        if self.shares() { self.start.players.iter().position(|p| p.id == self.start.me).unwrap_or(0) } else { 0 }
    }

    /// Who is not ready yet
    pub fn awaited(&self) -> Vec<String> {
        self.others().into_iter().filter(|o| !o.taken.ready).map(|o| o.name).collect()
    }

    /// Of the countdown: 3, 2, 1, and 0 when the game begins
    pub fn seconds(&self) -> Option<u32> {
        self.go.map(|g| COUNTDOWN.saturating_sub(g.elapsed()).as_secs_f64().ceil() as u32)
    }

    /// The multitap that all use
    pub fn tap(&self) -> usize {
        self.all.values().next().map_or(0, |t| t.tap)
    }

    /// Everything that is taken, once it is settled
    pub fn ports(&self) -> Vec<(usize, Option<usize>)> {
        self.all.values().flat_map(|t| t.ports.clone()).collect()
    }

    /// For the game that begins now
    pub fn done(mut self) -> Settled {
        self.link.wait_for(None);
        for player in &mut self.start.players {
            let taken = self.all.get(&player.id).cloned().unwrap_or_default();
            player.slots = if self.start.packets || self.start.each { 1 << player.id.min(63) } else { taken.ports.iter().fold(0, |all, p| all | 1 << p.0) };
        }
        Settled { start: self.start, link: self.link, early: self.early, saved: self.saved, each_saved: self.each_saved, left: self.left }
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
            Taking { link, all: players.iter().map(|p| (p.id, Taken::default())).collect(), start, go: None, saved: None, each_saved: BTreeMap::new(), early: Vec::new(), changed: true, shown: 0, left: Vec::new(), called_off: false }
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
            let taken = |port, kind, tap, ready| Taken { ports: vec![(port, kind)], tap, ready };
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
        host_waits.take(Taken { ports: vec![(1, None)], tap: 0, ready: true });
        let mut last = [host_waits];
        run(&mut last, &|l| l[0].seconds() == Some(0));
        let [last] = last;
        let start = last.done().start;
        assert_eq!((start.players.len(), start.players[0].slots, start.is_host()), (1, 2, true));
    }
}
