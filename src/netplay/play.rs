//! Netplay in a running game. The main screen's process agreed on everything with the others, and says how it is to be in a
//! file (`Start`), whose name this process gets with `START`. The connection comes with it.
use super::consoles::Consoles;
use super::device::{Emulated, Radio};
use super::rules::{abilities, delay_for, Auto, LOOKED};
use super::link::{is_turn, Incoming, Link};
use super::session::{Machine, Session, Tick, HOST, MOST_DELAY};
use super::wire::{Event, Message, Pad, Reader};
use crate::overrides::Overrides;
use crate::core::{state, Core, Input};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const START: &str = "RFE_NETPLAY";

/// From the host, in pieces: the machine as it is there, for all to go on with. Epoch (4), step (8), rollback (1), delay
/// (1), whether it is the last piece (1), data. All of the data is packed with zlib.
const STATE: u8 = 0x12;
/// While the core talks to the others by itself: this device waits (1) or goes on (0).
const HOLD: u8 = 0x13;
/// This device (1) leaves the game, though not the session.
pub const LEAVE: u8 = 0x14;
/// A message over TCP cannot be longer than 64 KiB.
const PIECE: usize = 60_000;
/// It is said whose turns are missing when it takes longer than this.
const LONG: Duration = Duration::from_millis(1500);
/// If this device was ahead of the others during most of so many steps, it rests for one.
const WATCHED: usize = 31;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Player {
    pub id: u8,
    pub name: String,
    pub colour: [u8; 3],
    /// Bits: which gamepads of the console are theirs
    pub slots: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Start {
    pub me: u8,
    /// Everybody, also this device; in the order in which they came
    pub players: Vec<Player>,
    /// The core talks to the others by itself: "DS Wireless Emulation".
    pub packets: bool,
    /// Each client has a console, and every device runs all of them: see `consoles`.
    pub each: bool,
    /// For that: the host's time, see `clock`, and a folder for this game
    pub time: i64,
    pub folder: Option<PathBuf>,
    pub rollback: u64,
    pub delay: u64,
    /// The host finds the delay again and again during the game.
    pub auto: bool,
    pub epoch: u32,
    /// See `Machine::settles`.
    pub settles: bool,
    /// The host's, for the core
    pub options: BTreeMap<String, String>,
    /// What is different from them in this game
    pub overrides: Overrides,
    /// For all but the host: a folder that is there for this session only, for what the game saves
    pub saves: Option<PathBuf>,
    /// See `Link::describe`.
    pub link: Value,
    pub system: String,
    /// The core to use. Empty: whichever this device would use
    pub core: String,
    /// Instead of what this device has: the host's BIOS files, and the hacks that are on
    pub bios: Option<PathBuf>,
    pub hacks: Option<Vec<(String, PathBuf)>>,
    /// The open file that the game is in, if it is only in memory
    pub memory: Option<i32>,
    /// All have the same version of the core: a state of one is good for the others.
    pub same: bool,
    /// Who has which gamepads is not known yet: see `seats`.
    pub sets_up: bool,
}

impl Start {
    /// None: this is no such game.
    pub fn from_env() -> Result<Option<Start>, String> {
        let Some(file) = std::env::var_os(START).filter(|f| !f.is_empty()) else { return Ok(None) };
        let text = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.to_string_lossy()))?;
        let start = serde_json::from_slice(&text).ok().and_then(|v| Start::read(&v));
        start.map(Some).ok_or(format!("{}: not understood", file.to_string_lossy()))
    }

    pub fn json(&self) -> Value {
        let players: Vec<Value> = self.players.iter().map(|p| json!({ "id": p.id, "name": p.name, "colour": p.colour, "slots": p.slots })).collect();
        json!({
            "me": self.me, "players": players, "packets": self.packets, "each": self.each, "time": self.time, "folder": self.folder.as_ref().map(|s| s.to_string_lossy()), "rollback": self.rollback, "delay": self.delay, "auto": self.auto, "epoch": self.epoch, "settles": self.settles,
            "options": self.options, "overrides": self.overrides.json(), "saves": self.saves.as_ref().map(|s| s.to_string_lossy()), "link": self.link, "system": self.system, "core": self.core,
            "bios": self.bios.as_ref().map(|s| s.to_string_lossy()), "hacks": self.hacks, "memory": self.memory, "same": self.same, "sets_up": self.sets_up,
        })
    }

    pub fn read(v: &Value) -> Option<Start> {
        let byte = |v: &Value| v.as_u64().and_then(|n| u8::try_from(n).ok());
        let player = |p: &Value| Some(Player { id: byte(&p["id"])?, name: p["name"].as_str()?.into(), colour: serde_json::from_value(p["colour"].clone()).ok()?, slots: p["slots"].as_u64()? });
        Some(Start {
            me: byte(&v["me"])?, players: v["players"].as_array()?.iter().map(player).collect::<Option<_>>()?, packets: v["packets"].as_bool()?, each: v["each"] == true, time: v["time"].as_i64().unwrap_or(0), folder: v["folder"].as_str().map(PathBuf::from), rollback: v["rollback"].as_u64()?,
            delay: v["delay"].as_u64()?, auto: v["auto"] == true, epoch: v["epoch"].as_u64()? as u32, settles: v["settles"].as_bool()?, options: serde_json::from_value(v["options"].clone()).ok()?, overrides: Overrides::read(&v["overrides"])?,
            saves: v["saves"].as_str().map(PathBuf::from), link: v["link"].clone(), system: v["system"].as_str().unwrap_or_default().into(), core: v["core"].as_str().unwrap_or_default().into(),
            bios: v["bios"].as_str().map(PathBuf::from), hacks: serde_json::from_value(v["hacks"].clone()).ok()?, memory: v["memory"].as_i64().map(|n| n as i32), same: v["same"] == true, sets_up: v["sets_up"] == true,
        })
    }

    pub fn is_host(&self) -> bool {
        self.me == HOST
    }
}

/// Whether the game runs at its speed, and if not, who holds it up
struct Speed {
    begun: Instant,
    ran: u32,
    /// How long each was waited for
    waited: BTreeMap<u8, Duration>,
    before: Option<Instant>,
    said: Option<Instant>,
}

#[derive(Debug, PartialEq)]
struct Slow {
    /// Steps a second
    speed: f64,
    /// None: this device itself
    who: Option<u8>,
}

impl Speed {
    /// So long it is watched before anything is said,
    const WATCHED: Duration = Duration::from_secs(8);
    /// and then not again for this long.
    const AGAIN: Duration = Duration::from_secs(120);

    fn new(now: Instant) -> Speed {
        Speed { begun: now, ran: 0, waited: BTreeMap::new(), before: None, said: None }
    }

    /// After a pause, or when nobody plays, it begins anew.
    fn rest(&mut self, now: Instant) {
        *self = Speed { said: self.said, ..Speed::new(now) };
    }

    /// After each attempt at a step. `missing`: whose turns it lacks; empty if it was run. `wanted`: steps a second
    fn note(&mut self, now: Instant, missing: &[u8], wanted: f64) -> Option<Slow> {
        let since = self.before.replace(now).map_or(Duration::ZERO, |b| now - b);
        self.ran += missing.is_empty() as u32;
        missing.iter().for_each(|id| *self.waited.entry(*id).or_default() += since);
        let watched = now - self.begun;
        if watched < Speed::WATCHED {
            return None;
        }
        let speed = self.ran as f64 / watched.as_secs_f64();
        let slowest = self.waited.iter().max_by_key(|w| w.1).filter(|w| w.1.as_secs_f64() > 0.03 * watched.as_secs_f64()).map(|w| *w.0);
        self.rest(now);
        if speed > 0.93 * wanted || self.said.is_some_and(|s| now - s < Speed::AGAIN) {
            return None;
        }
        self.said = Some(now);
        Some(Slow { speed, who: slowest })
    }
}

enum How {
    /// Every device does the same.
    Together { link: Link, session: Box<Session> },
    Apart { radio: Arc<Mutex<Radio>>, holding: BTreeSet<u8> },
}

/// See `Playing::tuning`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    pub rollback: u64,
    pub delay: u64,
    /// So many are possible.
    pub most: u64,
    pub most_delay: u64,
    /// Is the delay found by itself? None: that is not possible here, or only the host knows.
    pub auto: Option<bool>,
    /// Both, as the game began. A delay of None is "Auto".
    pub usual: (u64, Option<u64>),
    /// Each client has a console, so nothing is rolled back.
    pub each: bool,
    /// This device may change them.
    pub own: bool,
}

impl Tuning {
    /// As it was chosen: None for "Auto"
    pub fn chosen_delay(&self) -> Option<u64> {
        (self.auto != Some(true)).then_some(self.delay)
    }
}

/// What a frame came to
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Frame {
    Ran,
    /// The others are not that far yet.
    Waiting,
    /// Somebody paused the game.
    Paused,
    /// This device is to do nothing for the time of a frame: it is ahead of the others.
    Ahead,
}

pub struct Playing {
    /// The rollback and the delay that it began with
    first: (u64, Option<u64>),
    start: Start,
    /// Only used by the host, while `Start::auto`
    auto: Auto,
    looked: Instant,
    consoles: Option<Consoles>,
    how: How,
    /// What there is to say to the user
    news: VecDeque<String>,
    /// Which of `news` is over when the game goes on
    said_paused: String,
    since: Option<Instant>,
    said_so: bool,
    paused: bool,
    /// This device wants it so.
    pausing: bool,
    reset: bool,
    /// `Session::lead` after each of the last steps
    leads: Vec<f64>,
    drifts: u32,
    /// The state that comes from the host, as far as it is there
    coming: Vec<u8>,
    /// The others are all gone.
    alone: bool,
    ticked: Instant,
    speed: Speed,
    /// Somebody may still be opening their console: see `seats::Taking::done`.
    patient: bool,
    /// While something else has the thread the game goes on: when its next frame is due, and what the options were before it
    going: Option<(Instant, BTreeMap<String, Option<String>>)>,
}

/// No machine is larger than that, and what others send is not to fill the memory.
const MOST_STATE: u64 = 1 << 30;

fn pack(state: &[u8]) -> Vec<u8> {
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    packed.write_all(state).and_then(|_| packed.finish()).expect("memory takes everything")
}

fn unpack(packed: &[u8]) -> Result<Vec<u8>, String> {
    let mut state = Vec::new();
    flate2::read::ZlibDecoder::new(packed).take(MOST_STATE).read_to_end(&mut state).map_err(|e| format!("bad state: {e}"))?;
    Ok(state)
}

/// What the session before did not get to
fn say_again(session: &mut Session, pending: Vec<Event>, pausing: bool) {
    pending.into_iter().filter(|e| !matches!(e, Event::Pause(_))).for_each(|e| session.say(e));
    if pausing {
        session.say(Event::Pause(true));
    }
}

fn lock(radio: &Arc<Mutex<Radio>>) -> MutexGuard<'_, Radio> {
    radio.lock().unwrap_or_else(|e| e.into_inner())
}

impl Playing {
    /// Right after the game was loaded
    pub fn new(start: Start, core: &Core) -> Result<Playing, String> {
        let link = Link::take_over(&start.link).ok_or("the connection was not handed over")?;
        Playing::with(start, link, Vec::new(), core, None)
    }

    /// Once everyone has their gamepads
    pub fn begin(settled: super::seats::Settled, core: &Core, mut consoles: Option<Consoles>) -> Result<Playing, String> {
        if let Some(consoles) = &mut consoles {
            consoles.keep(&settled.used);
            consoles.connect(core, &settled.each_saved)?;
        }
        let mut playing = Playing::with(settled.start, settled.link, settled.early, core, consoles)?;
        playing.news.extend(settled.left.into_iter().map(|player| t!("{player} left.", player)));
        playing.patient = true;
        playing.alone = playing.start.players.len() == 1;
        Ok(playing)
    }

    /// `early`: what already came over this connection
    fn with(start: Start, link: Link, early: Vec<(u8, Message)>, core: &Core, consoles: Option<Consoles>) -> Result<Playing, String> {
        let others: Vec<u8> = start.players.iter().map(|p| p.id).filter(|id| *id != start.me).collect();
        let how = if start.packets {
            if !core.has_packets() {
                return Err(t!("{core} does not support wireless play.", core = core.name));
            }
            let radio = Arc::new(Mutex::new(Radio { early, ..Radio::new(link, start.me, others.clone()) }));
            let ids: Vec<u16> = others.iter().map(|o| *o as u16).collect();
            if !core.start_packets(start.me as u16, &ids, Box::new(radio.clone())) {
                return Err(t!("{core} does not take that many clients.", core = core.name));
            }
            How::Apart { radio, holding: BTreeSet::new() }
        } else {
            let clients: Vec<(u8, u64)> = start.players.iter().map(|p| (p.id, p.slots)).collect();
            let mut session = Session::new(start.me, &clients, (start.rollback, start.delay), link.is_stream(), (start.epoch, 0));
            for (from, m) in early.iter().filter(|(_, m)| is_turn(m)) {
                session.receive(*from, m)?;
            }
            // The others get this device's state before the first step.
            if start.is_host() && abilities(&start.core).random {
                session.drifted = others.first().map(|id| (*id, 0));
            }
            How::Together { link, session: Box::new(session) }
        };
        Ok(Playing {
            first: (start.rollback, Some(start.delay).filter(|_| !start.auto)), start, auto: Auto::default(), looked: Instant::now(), consoles, how, news: VecDeque::new(), said_paused: String::new(), since: None, said_so: false, paused: false, pausing: false, reset: false, leads: Vec::new(), drifts: 0, coming: Vec::new(), alone: false, ticked: Instant::now(), speed: Speed::new(Instant::now()), patient: false, going: None,
        })
    }

    fn name(&self, id: u8) -> String {
        self.start.players.iter().find(|p| p.id == id).map_or_else(|| format!("#{id}"), |p| p.name.clone())
    }

    fn say_paused(&mut self, what: String) {
        self.said_paused = what.clone();
        self.news.push_back(what);
    }

    pub fn news(&mut self) -> Option<String> {
        self.news.pop_front()
    }

    /// True once: nobody else is left.
    pub fn is_deserted(&mut self) -> bool {
        self.alone && !std::mem::replace(&mut self.said_so, true)
    }

    pub fn is_alone(&self) -> bool {
        self.alone
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// It has waited for the others for a while.
    pub fn is_stuck(&self) -> bool {
        self.since.is_some_and(|s| s.elapsed() > LONG)
    }

    /// Does the game stand still while this device has its menu open? Only the host pauses it for everybody.
    pub fn may_pause(&self) -> bool {
        self.start.is_host() || self.alone
    }

    /// For everybody
    pub fn pause(&mut self, on: bool) {
        let on = on && self.may_pause();
        if std::mem::replace(&mut self.pausing, on) == on {
            return;
        }
        match &mut self.how {
            How::Together { session, .. } => session.say(Event::Pause(on)),
            How::Apart { radio, holding } => {
                if on { holding.insert(self.start.me) } else { holding.remove(&self.start.me) };
                let mut radio = lock(radio);
                let to = if self.start.is_host() { radio.others.clone() } else { vec![HOST] };
                to.into_iter().for_each(|id| radio.link.send_sure(id, HOLD, vec![self.start.me, on as u8]));
            }
        }
    }

    /// Only the host may.
    pub fn reset(&mut self) {
        self.reset = true;
    }

    /// Rollback and delay, as they are or are about to be, and the most rollback that is possible. None: there is nothing
    /// that keeps the devices in step.
    pub fn tuning(&self) -> Option<Tuning> {
        // Without the host each goes on by itself, with neither.
        let How::Together { session, .. } = &self.how else { return None };
        if self.alone && !self.start.is_host() {
            return None;
        }
        let (rollback, delay) = session.pending().into_iter().filter_map(|e| if let Event::Tune(rollback, delay) = e { Some((rollback, delay)) } else { None }).last().unwrap_or(session.tuning());
        let most = if self.start.each { 0 } else { abilities(&self.start.core).most_rollback };
        Some(Tuning { rollback, delay, most, most_delay: MOST_DELAY, auto: self.start.is_host().then_some(self.start.auto), usual: self.first, each: self.start.each, own: self.start.is_host() })
    }

    /// The delay, and how many frames were run again so far, if there is rollback. None: not in lockstep
    pub fn lockstep(&self) -> Option<(u64, Option<u64>)> {
        let How::Together { session, .. } = &self.how else { return None };
        let (rollback, delay) = session.tuning();
        (!self.alone).then_some((delay, (rollback > 0).then_some(session.again)))
    }

    /// For everybody. Only the host may. `delay`: None for "Auto"
    pub fn tune(&mut self, rollback: u64, delay: Option<u64>) {
        let Some(now) = self.tuning().filter(|n| n.own) else { return };
        self.start.auto = delay.is_none();
        if rollback != now.rollback || self.start.auto != (now.auto == Some(true)) {
            self.auto.forget();
        }
        let same = self.start.auto && rollback == now.rollback && now.auto == Some(true);
        let delay = delay.or_else(|| self.suits(rollback).filter(|_| !same)).unwrap_or(now.delay);
        self.say_tune(now, rollback, delay);
    }

    /// The delay that suits the connections as they are now
    fn suits(&self, rollback: u64) -> Option<u64> {
        let How::Together { link, .. } = &self.how else { return None };
        let pings: Vec<(f64, f64)> = self.start.players.iter().filter_map(|p| link.recent_ping(p.id)).collect();
        (!pings.is_empty()).then(|| delay_for(&pings, rollback))
    }

    /// Every now and then, while the delay is "Auto": does it still suit the connections?
    fn look(&mut self) {
        if !self.start.auto || !self.start.is_host() || self.alone || self.looked.elapsed() < LOOKED {
            return;
        }
        self.looked = Instant::now();
        let Some(now) = self.tuning() else { return };
        if let Some(delay) = self.suits(now.rollback).and_then(|wanted| self.auto.look(wanted, now.delay)) {
            eprintln!("rfe: netplay: delay {} instead of {}", delay, now.delay);
            self.say_tune(now, now.rollback, delay);
        }
    }

    fn say_tune(&mut self, now: Tuning, rollback: u64, delay: u64) {
        if let How::Together { session, .. } = &mut self.how {
            if (now.rollback, now.delay) != (rollback, delay) {
                session.say(Event::Tune(rollback.min(now.most), delay.min(MOST_DELAY)));
            }
        }
    }

    /// Runs one frame, if it is time for it.
    pub fn frame(&mut self, core: &Core, input: Input) -> Result<Frame, String> {
        self.ticked = Instant::now();
        let reset = std::mem::take(&mut self.reset) && (self.alone || self.start.is_host());
        let frame = if matches!(self.how, How::Together { .. }) { self.together(core, input, reset)? } else { self.apart(core, input, reset) };
        // It may also have to wait between two steps of a pause.
        if !matches!(frame, Frame::Waiting | Frame::Ahead) {
            self.paused = frame == Frame::Paused;
        }
        Ok(frame)
    }

    fn together(&mut self, core: &Core, input: Input, reset: bool) -> Result<Frame, String> {
        self.exchange(core)?;
        self.look();
        let How::Together { link, session } = &mut self.how else { return Ok(Frame::Waiting) };
        if reset {
            session.say(Event::Reset);
        }
        // Otherwise it would always wait for turns that have only just been sent, however long the delay is, and guess more than
        // it has to. A single value says little: what comes over a wireless network may be late now and then.
        if self.leads.len() >= WATCHED {
            let mut leads = std::mem::take(&mut self.leads);
            leads.sort_by(f64::total_cmp);
            if leads[WATCHED / 2] > 1.5 {
                return Ok(Frame::Ahead);
            }
        }
        let own = session.slots();
        let (sets_up, each) = (self.start.sets_up, self.start.each);
        let pad = |slot: u8| {
            // Who took their gamepads in the setup has them where they are in the console. Otherwise this device's first
            // player has the first of its slots, and so on.
            let port = if each { 0 } else if sets_up { slot as usize } else { (own & ((1 << slot) - 1)).count_ones() as usize };
            input.buttons.get(port).map_or(Pad::default(), |b| Pad { buttons: *b, sticks: input.sticks[port], triggers: input.triggers[port], point: input.points[port] })
        };
        let tick = session.tick(&mut Emulated { core, settles: self.start.settles, consoles: self.consoles.as_ref() }, pad)?;
        for (to, m) in session.send() {
            link.send(to, &m);
        }
        // The host may have changed them.
        (self.start.rollback, self.start.delay) = session.tuning();
        let missing: &[u8] = if let Tick::Waiting(missing) = &tick { missing } else { &[] };
        if tick == Tick::Paused || self.alone || self.since.is_some_and(|s| s.elapsed() > LONG) {
            self.speed.rest(Instant::now());
        } else if let Some(slow) = self.speed.note(Instant::now(), missing, state().av.timing.fps) {
            let speed = format!("{:.0}", slow.speed);
            self.news.push_back(match (slow.who, self.start.rollback) {
                (Some(id), _) => {
                    let name = self.start.players.iter().find(|p| p.id == id).map_or_else(|| format!("#{id}"), |p| p.name.clone());
                    t!("Only {speed} frames a second: {player}'s device or connection is too slow.", speed, player = name)
                }
                (None, 0) => t!("Only {speed} frames a second: this device is too slow.", speed),
                (None, rollback) => t!("Only {speed} frames a second: this device is too slow for {n} rollback frames.", speed, n = rollback),
            });
        }
        let missing = match tick {
            Tick::Waiting(missing) => missing,
            other => {
                self.since = None;
                if std::mem::take(&mut self.patient) {
                    link.wait_for(None);
                }
                self.leads.push(session.lead());
                if other != Tick::Paused {
                    return Ok(Frame::Ran);
                }
                let by = session.paused_by().filter(|by| !self.paused && *by != self.start.me);
                if let Some(name) = by.map(|by| self.name(by)) {
                    self.say_paused(t!("{player} paused the game.", player = name));
                }
                return Ok(Frame::Paused);
            }
        };
        let since = *self.since.get_or_insert_with(Instant::now);
        if since.elapsed() > LONG && since.elapsed() < Duration::from_secs(3600) {
            let names: Vec<String> = missing.iter().map(|id| self.name(*id)).collect();
            self.news.push_back(t!("Waiting for {players}…", players = names.join(", ")));
            // Once
            self.since = Instant::now().checked_sub(Duration::from_secs(3600));
        }
        Ok(Frame::Waiting)
    }

    /// Takes in what came, and sees to what does not belong to a single step.
    fn exchange(&mut self, core: &Core) -> Result<(), String> {
        let How::Together { link, .. } = &mut self.how else { return Ok(()) };
        let mut gone = Vec::new();
        let all = link.receive();
        for incoming in all {
            // At once: the turns right behind a state are those after it, and over a stream they come only once.
            if let Incoming::Message(HOST, m) = &incoming {
                for part in m.parts.iter().filter(|p| p.kind == STATE) {
                    self.take_state(core, &part.data)?;
                }
            }
            let How::Together { link, session } = &mut self.how else { return Ok(()) };
            match incoming {
                Incoming::Message(from, m) => {
                    if m.parts.iter().any(|p| p.kind == LEAVE) {
                        gone.push(from);
                        continue;
                    }
                    // Of the main screen's, which may be there already
                    if !is_turn(&m) {
                        continue;
                    }
                    if let Err(e) = session.receive(from, &m) {
                        // It cannot be trusted any more.
                        eprintln!("rfe: netplay: {e}");
                        link.remove(from);
                        gone.push(from);
                    }
                }
                Incoming::Gone(id) => gone.push(id),
                Incoming::Knock(from, _) => link.refuse(from, "playing"),
                _ => {}
            }
        }
        let How::Together { session, .. } = &mut self.how else { return Ok(()) };
        for id in gone {
            if self.start.is_host() {
                session.drop_client(id)?;
            } else if !self.alone {
                // Without the host nobody passes anything on. This device goes on by itself.
                let mine = session.seats().into_iter().filter(|s| s.0 == self.start.me).collect::<Vec<_>>();
                let next = (session.epoch.wrapping_add(1), session.now());
                **session = Session::new(self.start.me, &mine, (0, 0), true, next);
                if self.pausing {
                    session.say(Event::Pause(true));
                }
            }
        }
        let present = session.present();
        let left: Vec<u8> = self.start.players.iter().map(|p| p.id).filter(|id| !present.contains(id)).collect();
        self.left(&left);
        self.mend(core)
    }

    /// These are not there any more.
    fn left(&mut self, ids: &[u8]) {
        for id in ids {
            let name = self.name(*id);
            self.news.push_back(t!("{player} left.", player = name));
            self.start.players.retain(|p| p.id != *id);
        }
        if !self.alone && self.start.players.len() == 1 {
            (self.alone, self.said_so) = (true, false);
        }
    }

    /// If the devices are not the same any more, all go on with the host's state.
    fn mend(&mut self, core: &Core) -> Result<(), String> {
        let How::Together { link, session } = &mut self.how else { return Ok(()) };
        if !self.start.is_host() {
            return Ok(());
        }
        let Some((id, step)) = session.drifted.take() else { return Ok(()) };
        // Not one that the others may be in already, see `Session::tune`
        let next = ((session.epoch | 0xff).wrapping_add(1), session.now());
        // At first that is as it should be, see `Abilities::random`.
        if next.1 > 0 {
            eprintln!("rfe: netplay: client {id} differs since step {step}");
            self.drifts += 1;
        }
        let fits = self.start.same || !self.start.sets_up;
        let state = match (Emulated { core, settles: false, consoles: self.consoles.as_ref() }).save().and_then(|s| if fits { Ok(s) } else { Err(t!("different versions of the core").into()) }) {
            Ok(state) => state,
            Err(e) => {
                if self.drifts == 1 {
                    self.news.push_back(t!("The emulators have drifted apart: {e}", e));
                }
                return Ok(());
            }
        };
        // This device as well: some cores do not go on in quite the same way as one that was given its state.
        Emulated { core, settles: false, consoles: self.consoles.as_ref() }.load(&state)?;
        let state = pack(&state);
        let seats = session.seats();
        let pieces = state.chunks(PIECE).count();
        for (id, _) in seats.iter().filter(|s| s.0 != HOST) {
            for (i, piece) in state.chunks(PIECE).enumerate() {
                let head = [&next.0.to_le_bytes()[..], &next.1.to_le_bytes(), &[self.start.rollback as u8, self.start.delay as u8, (i + 1 == pieces) as u8]].concat();
                link.send_sure(*id, STATE, [&head[..], piece].concat());
            }
        }
        let pending = session.pending();
        **session = Session::new(HOST, &seats, (self.start.rollback, self.start.delay), link.is_stream(), next);
        say_again(session, pending, self.pausing);
        if next.1 > 0 && (self.drifts == 1 || self.drifts == 5) {
            self.news.push_back(t!("Resync").into());
        }
        Ok(())
    }

    fn take_state(&mut self, core: &Core, data: &[u8]) -> Result<(), String> {
        let mut r = Reader(data);
        let (Some(epoch), Some(step), Some(rollback), Some(delay), Some(last)) = (r.u32(), r.u64(), r.u8(), r.u8(), r.u8()) else { return Err("bad state".into()) };
        self.coming.extend_from_slice(r.0);
        if last == 0 {
            return Ok(());
        }
        let state = unpack(&std::mem::take(&mut self.coming))?;
        let How::Together { link, session } = &mut self.how else { return Ok(()) };
        Emulated { core, settles: false, consoles: self.consoles.as_ref() }.load(&state)?;
        let pending = session.pending();
        (self.start.rollback, self.start.delay) = (rollback as u64, delay as u64);
        crate::core::state().rolls_back = rollback > 0;
        **session = Session::new(self.start.me, &session.seats(), (self.start.rollback, self.start.delay), link.is_stream(), (epoch, step));
        say_again(session, pending, self.pausing);
        self.drifts += (step > 0) as u32;
        if step > 0 && self.drifts == 1 {
            self.news.push_back(t!("Resync").into());
        }
        Ok(())
    }

    fn apart(&mut self, core: &Core, input: Input, reset: bool) -> Frame {
        if reset {
            core.reset();
        }
        self.tend(core, false);
        let How::Apart { holding, .. } = &self.how else { return Frame::Waiting };
        if !holding.is_empty() {
            return Frame::Paused;
        }
        state().input = input;
        core.poll_packets();
        core.run();
        Frame::Ran
    }

    /// What else there is to do while the core talks by itself. `idle`: it is not run now.
    fn tend(&mut self, core: &Core, idle: bool) {
        let How::Apart { radio, holding } = &mut self.how else { return };
        if idle || !holding.is_empty() {
            // Nobody else looks for what comes. The core gets its own later than usual, which is as if it was lost.
            let _ = crate::core::Carrier::receive(&mut *lock(radio));
        }
        let (mut gone, besides, others) = {
            let mut r = lock(radio);
            (std::mem::take(&mut r.gone), std::mem::take(&mut r.besides), r.others.clone())
        };
        let mut paused_by = Vec::new();
        for (from, m) in besides {
            for part in m.parts.iter().filter(|p| p.kind == LEAVE) {
                gone.push(if self.start.is_host() { from } else { part.data.first().copied().unwrap_or(HOST) });
            }
            for part in m.parts.iter().filter(|p| p.kind == HOLD) {
                let [who, on] = part.data[..] else { continue };
                if self.start.is_host() {
                    if who != from {
                        continue;
                    }
                    others.iter().filter(|o| **o != from).for_each(|o| lock(radio).link.send_sure(*o, HOLD, vec![who, on]));
                }
                if on == 0 { holding.remove(&who) } else { holding.insert(who) };
                if on != 0 {
                    paused_by.push(who);
                }
            }
        }
        let left = if gone.contains(&HOST) { self.start.players.iter().map(|p| p.id).filter(|id| *id != self.start.me).collect() } else { gone };
        for id in &left {
            holding.remove(id);
            if self.start.is_host() {
                core.lost_player(*id as u16);
                // The others do not notice by themselves.
                let mut radio = lock(radio);
                radio.others.retain(|o| o != id);
                others.iter().filter(|o| *o != id).for_each(|o| radio.link.send_sure(*o, LEAVE, vec![*id]));
            }
        }
        for who in paused_by {
            let name = self.name(who);
            self.say_paused(t!("{player} paused the game.", player = name));
        }
        self.left(&left);
    }

    /// Could it run a step more than usual, to make up for one that took too long? Not if it would only wait for the others then.
    pub fn may_catch_up(&self) -> bool {
        match &self.how {
            How::Together { session, .. } => session.ready() >= 2 && (self.alone || session.lead() < 1.0),
            How::Apart { .. } => false,
        }
    }

    /// Goes on with what does not wait while `what` has the thread, such as the pause menu. It has to call `meanwhile` often.
    /// `ran`: called after each frame, if the game goes on
    pub fn during<T>(&mut self, core: &Core, ran: Option<&mut dyn FnMut()>, what: impl FnOnce() -> T) -> T {
        struct End;
        impl Drop for End {
            fn drop(&mut self) {
                NOW.set(None);
            }
        }
        let _end = End;
        self.going = ran.is_some().then(|| (Instant::now(), options()));
        // SAFETY: only the lifetime is changed, and `End` forgets it before this function is over.
        let ran = ran.map(|r| unsafe { std::mem::transmute::<*mut dyn FnMut(), *mut (dyn FnMut() + 'static)>(r) });
        NOW.set(Some(Now { playing: self, core, ran }));
        what()
    }

    /// The frames that are due, while the menu is open and the game goes on: this device's players press nothing.
    fn go_on(&mut self, core: &Core, ran: &mut dyn FnMut()) -> Result<(), String> {
        /// So many at once to catch up, and what is later than that is given up.
        const MOST: u32 = 4;
        if self.alone {
            // Nobody else needs it to.
            self.pause(true);
        }
        let step = Duration::from_secs_f64(1.0 / state().av.timing.fps.max(1.0));
        for _ in 0..MOST {
            let Some((due, before)) = self.going.take() else { return Ok(()) };
            if Instant::now() < due {
                self.going = Some((due, before));
                return Ok(());
            }
            // What was changed in the menu is for all, in the same step.
            self.share_options(&before);
            let frame = self.frame(core, Input::default());
            self.going = Some((if matches!(frame, Ok(Frame::Ran | Frame::Ahead)) { due + step } else { due }, options()));
            if frame? != Frame::Ran {
                break;
            }
            self.news.retain(|n| *n != self.said_paused);
            ran();
        }
        if let Some((due, _)) = &mut self.going {
            *due = (*due).max(Instant::now().checked_sub(step).unwrap_or(*due));
        }
        Ok(())
    }

    /// Changes that were made to the core's options since `before`: everybody gets them, in the same step.
    pub fn share_options(&mut self, before: &BTreeMap<String, Option<String>>) {
        // If the game went on, most of it was said already.
        let going = self.going.take();
        let before = going.as_ref().map_or(before, |g| &g.1);
        let How::Together { session, .. } = &mut self.how else { return };
        for (key, new) in options().into_iter().filter(|(k, v)| before.get(k).is_some_and(|b| b != v)) {
            let mut s = state();
            let value = new.or_else(|| s.option_list.iter().find(|o| o.key == key).map(|o| o.usual.clone())).unwrap_or_default();
            s.choose_option(&key, before[&key].as_deref());
            session.say(Event::Option(key, value));
        }
    }

    /// For the main screen, which goes on with the connection
    pub fn describe(&self) -> Value {
        match &self.how {
            How::Together { link, .. } => link.describe(),
            How::Apart { radio, .. } => lock(radio).link.describe(),
        }
    }

    /// At the end. Says how the connection is, for the main screen.
    pub fn stop(&mut self, core: &Core) {
        // The connection stays, so that they would not notice by themselves.
        let to: Vec<u8> = self.start.players.iter().map(|p| p.id).filter(|id| *id != self.start.me && (self.start.is_host() || *id == HOST)).collect();
        for id in to {
            match &mut self.how {
                How::Together { link, .. } => link.send_sure(id, LEAVE, vec![self.start.me]),
                How::Apart { radio, .. } => lock(radio).link.send_sure(id, LEAVE, vec![self.start.me]),
            }
        }
        *LEFT.lock().unwrap_or_else(|e| e.into_inner()) = Some(self.describe());
        if matches!(self.how, How::Apart { .. }) || self.consoles.take().is_some() {
            core.stop_packets();
        }
    }
}

/// See `Playing::stop`.
pub static LEFT: Mutex<Option<Value>> = Mutex::new(None);

/// What the user chose for each of the core's options
pub fn options() -> BTreeMap<String, Option<String>> {
    let s = state();
    s.option_list.iter().map(|o| (o.key.clone(), s.chosen_option(&o.key))).collect()
}

#[derive(Clone, Copy)]
struct Now {
    playing: *mut Playing,
    core: *const Core,
    /// The game goes on.
    ran: Option<*mut dyn FnMut()>,
}

thread_local!(static NOW: Cell<Option<Now>> = const { Cell::new(None) });

/// Is it a netplay game whose menu is open?
pub fn is_on() -> bool {
    NOW.get().is_some()
}

/// Does the game go on during `Playing::during`? The core's OpenGL context has to be current for `meanwhile` then.
pub fn goes_on() -> bool {
    NOW.get().is_some_and(|n| n.ran.is_some())
}

/// The game whose menu is open. None: there is none, or it is no netplay
fn with_playing<T>(what: impl FnOnce(&mut Playing) -> T) -> Option<T> {
    // Taken out, so that it is not used twice at a time.
    let now = NOW.take()?;
    // SAFETY: as in `meanwhile`
    let result = what(unsafe { &mut *now.playing });
    NOW.set(Some(now));
    Some(result)
}

/// See `Playing::tuning`. For the pause menu
pub fn tuning() -> Option<Tuning> {
    with_playing(|p| p.tuning())?
}

/// See `Playing::tune`. For the pause menu
pub fn tune(rollback: u64, delay: Option<u64>) {
    with_playing(|p| p.tune(rollback, delay));
}

/// See `Playing::during`. If the game is paused its steps pass. Otherwise it goes on, or it stands still, but the others
/// hear that this device is there.
pub fn meanwhile() {
    // Taken out, so that it is not used twice at a time.
    let Some(now) = NOW.take() else { return };
    // SAFETY: `during` holds all of it for as long as it is here, and nobody else uses it meanwhile.
    let (p, c, ran) = unsafe { (&mut *now.playing, &*now.core, now.ran.map(|r| &mut *r)) };
    if let Some(ran) = ran.filter(|_| !p.paused) {
        if let Err(e) = p.go_on(c, ran) {
            eprintln!("rfe: netplay: {e}");
        }
    } else if p.ticked.elapsed() >= Duration::from_millis(16) {
        p.ticked = Instant::now();
        let result = if p.paused {
            p.frame(c, Input::default()).map(|_| ())
        } else {
            p.tend(c, true);
            p.exchange(c)
        };
        if let Err(e) = result {
            eprintln!("rfe: netplay: {e}");
        }
    }
    NOW.set(Some(now));
}

#[cfg(test)]
mod tests {
    use super::{Slow, Speed};
    use std::time::{Duration, Instant};

    #[test]
    fn who_is_too_slow() {
        let run = |every: u64, waits: bool| {
            let mut now = Instant::now();
            let mut speed = Speed::new(now);
            (0..3000).filter_map(|_| {
                if waits {
                    now += Duration::from_millis(every - 16);
                    assert_eq!(speed.note(now, &[2], 60.0), None);
                }
                now += Duration::from_millis(if waits { 16 } else { every });
                speed.note(now, &[], 60.0)
            }).collect::<Vec<_>>()
        };
        assert!(run(16, false).is_empty());
        let [Slow { who: Some(2), speed }] = run(21, true)[..] else { panic!("only one is said") };
        assert!((46.0..49.0).contains(&speed), "{speed}");
        assert!(matches!(run(25, false)[..], [Slow { who: None, .. }]));
    }

    use super::*;

    #[test]
    fn states_are_packed() {
        let state: Vec<u8> = (0..500_000u32).map(|n| (n / 1000) as u8).collect();
        let packed = pack(&state);
        assert!(packed.len() < state.len() / 20 && unpack(&packed).unwrap() == state && unpack(&packed[..packed.len() / 2]).is_err());
    }

    #[test]
    fn a_start_is_read_as_it_was_written() {
        let players = vec![Player { id: 0, name: "Ä".into(), colour: [1, 2, 255], slots: 1 }, Player { id: 1, name: "b".into(), colour: [0; 3], slots: 1 << 63 }];
        let start = Start { me: 1, players, rollback: 5, delay: 2, auto: true, epoch: 7, memory: Some(9), settles: true, options: [("k".into(), "v".into())].into(), overrides: Overrides::of("melondsds", &[crate::overrides::Circumstance::PerClient]), saves: Some("/tmp/x".into()), link: json!({ "medium": "tcp" }), packets: false, each: true, time: 1_798_000_000, folder: Some("/tmp/y".into()), system: "nes".into(), core: "c".into(), bios: Some("/b".into()), hacks: Some(vec![("h".into(), "/h".into())]), same: true, sets_up: true };
        let read = Start::read(&serde_json::from_str(&start.json().to_string()).unwrap()).unwrap();
        assert_eq!(format!("{read:?}"), format!("{start:?}"));
        assert!(Start::read(&json!({ "me": 300 })).is_none());
    }
}
