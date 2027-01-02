//! Who plays together, and what: kept by the main screen's process, from hosting or joining until somebody leaves. The host
//! chooses the game and how it is played; the others are told how all of it stands whenever something changes, find the
//! game among their own or get it from the host, and say how far they are. Once all are ready the host starts, and each
//! device's game goes on with the connection (`Launch`, `Lobby::back`).
//!
//! Nothing here waits: `tick` is to be called often, and what takes long is done beside.
use super::find::{Notice, PROTOCOL};
use super::identity::{cleaned, Identity};
use super::link::{random, Incoming, Link, Way, FREE, PORT};
use super::parcel::{self, Parcel, Ready, Role};
use super::play::{Player, Start};
use super::rules::{abilities, delay_for, Rules};
use super::session::HOST;
use super::versions::{self, Facts};
use super::wire::Reader;
use crate::overrides::Overrides;
use crate::content::Memory;
use crate::cores::{by_id, Dirs, Progress};
use crate::settings::{game_key, Settings};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Host to all: how all of it stands
const LOBBY: u8 = FREE + 0x0F;
/// Client to host: how far it is
const STATUS: u8 = FREE + 0x10;
/// Client to host: the number of the game (4), and of the part it wants (2)
const WANT: u8 = FREE + 0x11;
/// Host to client: the same (6), where in that part this is (8), data
const DATA: u8 = FREE + 0x12;
/// Host to all: the game begins.
const LAUNCH: u8 = FREE + 0x13;
/// Whoever sends this leaves, or if it is the host, it ends the session (0) or does not want the client (1).
const BYE: u8 = FREE + 0x14;

/// With the host
pub const MOST: usize = 16;
/// How much of a file is on its way to a client at most
const AHEAD: usize = 1 << 19;
const PIECE: usize = 48 << 10;

/// What is done beside the window
struct Job<T> {
    progress: Arc<Progress>,
    result: Receiver<T>,
}

impl<T: Send + 'static> Job<T> {
    fn start(work: impl FnOnce(&Progress) -> T + Send + 'static) -> Job<T> {
        let (progress, (out, result)) = (Arc::new(Progress::default()), channel());
        let shared = progress.clone();
        std::thread::spawn(move || out.send(work(&shared)));
        Job { progress, result }
    }

    /// Some(None): it failed in a way that nobody expected.
    fn done(&self) -> Option<Option<T>> {
        match self.result.try_recv() {
            Ok(result) => Some(Some(result)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }

    fn part(&self) -> f64 {
        self.progress.done.load(Relaxed) as f64 / self.progress.total.load(Relaxed).max(1) as f64
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

/// How far somebody is with the game that the host has chosen
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Stage {
    #[default]
    Checking,
    Copying,
    /// The emulator is not there.
    NoCore,
    Ready,
    Failed,
    /// Still in the last game
    Away,
}

const STAGES: [(Stage, &str); 6] = [(Stage::Checking, "checking"), (Stage::Copying, "copying"), (Stage::NoCore, "no core"), (Stage::Ready, "ready"), (Stage::Failed, "failed"), (Stage::Away, "away")];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Which game this is about, see `Offer`
    pub game: u32,
    pub stage: Stage,
    /// Percent of what it is doing
    pub part: u32,
    pub problem: String,
    pub facts: Option<Facts>,
}

impl Status {
    fn json(&self) -> Value {
        json!({ "game": self.game, "stage": STAGES[self.stage as usize].1, "part": self.part, "problem": self.problem, "facts": self.facts.as_ref().map(Facts::json) })
    }

    fn read(v: &Value) -> Option<Status> {
        Some(Status {
            game: v["game"].as_u64()? as u32, stage: STAGES.iter().find(|s| v["stage"] == s.1)?.0, part: (v["part"].as_u64()? as u32).min(100), problem: v["problem"].as_str()?.chars().take(300).collect(),
            facts: if v["facts"].is_null() { None } else { Some(Facts::read(&v["facts"])?) },
        })
    }

    /// For the user
    pub fn text(&self) -> String {
        match self.stage {
            Stage::Checking => t!("Checking files: {part}%", part = self.part),
            Stage::Copying => t!("Receiving files: {part}%", part = self.part),
            Stage::NoCore => t!("Emulator core missing").into(),
            Stage::Ready => t!("Ready").into(),
            Stage::Failed => self.problem.clone(),
            Stage::Away => t!("Still in the last game").into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub id: u8,
    pub name: String,
    pub colour: [u8; 3],
    pub status: Status,
    /// To the host, in milliseconds
    pub ping: Option<u32>,
}

/// The game that the host has chosen
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    /// It is the so-manieth.
    pub number: u32,
    pub title: String,
    /// Its console's name, publisher, year
    pub about: String,
    pub system: String,
    pub core: String,
    /// None: the host still checks its files.
    pub parcel: Option<Parcel>,
    options: BTreeMap<String, String>,
}

impl Offer {
    fn json(&self) -> Value {
        json!({ "number": self.number, "title": self.title, "about": self.about, "system": self.system, "core": self.core, "parcel": self.parcel.as_ref().map(Parcel::json), "options": self.options })
    }

    fn read(v: &Value) -> Option<Offer> {
        let text = |key: &str| v[key].as_str().map(String::from);
        Some(Offer {
            number: v["number"].as_u64()? as u32, title: text("title")?, about: text("about")?, system: text("system")?, core: text("core")?,
            parcel: if v["parcel"].is_null() { None } else { Some(Parcel::read(&v["parcel"])?) }, options: serde_json::from_value(v["options"].clone()).ok()?,
        })
    }

    pub fn core_name(&self) -> &str {
        by_id(&self.core).map_or(&self.core, |c| c.name)
    }
}

/// What the host wants to play
#[derive(Clone, Debug)]
pub struct Choice {
    pub title: String,
    pub about: String,
    pub system: String,
    pub core: String,
    /// As the library knows it, and where it is on this device
    pub game: PathBuf,
    pub rom: PathBuf,
    /// The game itself, if it is in no file: then `rom` is only its name.
    pub memory: Option<Memory>,
    pub cover: Option<PathBuf>,
}

/// A part that comes from the host
struct Copying {
    parts: VecDeque<usize>,
    /// The one that comes now, and what there is of it
    file: Option<(File, Sha1, u64)>,
    done: u64,
    total: u64,
}

/// So long the search of the library is waited for if the game is not among those that it has found.
const SEARCHED: Duration = Duration::from_secs(20);

/// What this device has of the game so far
enum Own {
    Nothing,
    Packing(Job<Result<(Parcel, Vec<PathBuf>), String>>),
    Finding(Job<Vec<Option<PathBuf>>>),
    Copying(Vec<Option<PathBuf>>, Copying),
    Ready(Ready),
    Failed(String),
}

/// For another process of rfe, which plays the game
pub struct Launch {
    pub rom: PathBuf,
    /// A `play::Start`
    pub start: PathBuf,
    /// The connection's, which it needs as well
    pub files: Vec<i32>,
}

enum Phase {
    Joining(Option<Receiver<Result<Link, String>>>),
    Open,
    /// The game has the connection. Not touched until `back`
    Playing,
}

pub struct Lobby {
    dirs: Dirs,
    pub is_host: bool,
    pub way: Way,
    /// Whom this device joined
    pub host: String,
    port: u16,
    /// A random number, by which it is known at each of its addresses
    number: u64,
    me: u8,
    own: Identity,
    phase: Phase,
    link: Option<Link>,
    /// In the order in which they came, the host first
    pub members: Vec<Member>,
    pub offer: Option<Offer>,
    pub rules: Rules,
    /// The host has set it in this session: another game does not change it.
    rollback_set: bool,
    pub locked: bool,
    pub is_found: bool,
    /// The host does not want them any more.
    kicked: Vec<IpAddr>,
    here: Own,
    /// Of the core: which one that is about, and what came of it
    facts: Option<(u32, Result<Option<Facts>, Job<Option<Facts>>>)>,
    /// The game, if it is only in memory, and what it is called on this device
    memory: Option<(PathBuf, Memory)>,
    /// Where the host's parts are
    places: Vec<PathBuf>,
    /// What the clients still want: the part, and how much of it they were sent
    wanted: BTreeMap<u8, VecDeque<(usize, u64)>>,
    open: BTreeMap<u8, (usize, File)>,
    /// The box of the game, once it is there
    pub cover: Option<PathBuf>,
    folder: Option<PathBuf>,
    /// The library's games: their consoles, and their files on this device
    games: Arc<Vec<(String, PathBuf)>>,
    launch: Option<Start>,
    epoch: u32,
    dirty: bool,
    told: Option<Instant>,
    said: Status,
    /// To be shown for a moment
    pub news: VecDeque<String>,
    /// It is over, and why; empty: the user knows.
    pub over: Option<String>,
}

/// Before each other number that a message begins with
fn numbers(data: &[u8]) -> Option<(u32, usize, &[u8])> {
    let mut r = Reader(data);
    Some((r.u32()?, r.u16()? as usize, r.0))
}

impl Lobby {
    fn new(dirs: &Dirs, own: Identity, is_host: bool, way: Way) -> Lobby {
        Lobby {
            dirs: dirs.clone(), is_host, way, host: String::new(), port: 0, number: random() >> 1, me: HOST, own, phase: Phase::Open, link: None, members: Vec::new(), offer: None, rules: Rules::default(),
            rollback_set: false, locked: false, is_found: true, kicked: Vec::new(), here: Own::Nothing, facts: None, memory: None, places: Vec::new(), wanted: BTreeMap::new(), open: BTreeMap::new(), cover: None,
            folder: None, games: Default::default(), launch: None, epoch: 0, dirty: true, told: None, said: Status::default(), news: VecDeque::new(), over: None,
        }
    }

    pub fn host(dirs: &Dirs, own: Identity, tcp: bool, port: u16) -> Result<Lobby, String> {
        let link = Link::host(tcp, port).map_err(|e| t!("Port {port}: {e}", port, e))?;
        Ok(Lobby::host_by(dirs, own, if tcp { Way::Tcp } else { Way::Udp }, link))
    }

    /// `link`: waits for others already
    pub fn host_by(dirs: &Dirs, own: Identity, way: Way, link: Link) -> Lobby {
        let mut lobby = Lobby::new(dirs, own.clone(), true, way);
        lobby.port = link.port().unwrap_or(PORT);
        lobby.link = Some(link);
        lobby.members.push(Member { id: HOST, name: own.name, colour: own.colour, status: Status::default(), ping: None });
        lobby
    }

    /// `name`: what to call the host until it has said it. `at`: where it is, which may take a while to find out
    pub fn join(dirs: &Dirs, own: Identity, tcp: bool, name: &str, at: impl FnOnce() -> Result<SocketAddr, String> + Send + 'static) -> Lobby {
        Lobby::join_by(dirs, own, if tcp { Way::Tcp } else { Way::Udp }, name, move |hello| at().and_then(|at| Link::join(tcp, at, hello).map_err(|e| format!("{at}: {e}"))))
    }

    /// `connect`: knocks at the host's with these words
    pub fn join_by(dirs: &Dirs, own: Identity, way: Way, name: &str, connect: impl FnOnce(Vec<u8>) -> Result<Link, String> + Send + 'static) -> Lobby {
        let mut lobby = Lobby::new(dirs, own, false, way);
        let hello = json!({ "protocol": PROTOCOL, "name": lobby.own.name, "colour": lobby.own.colour }).to_string().into_bytes();
        let (out, joining) = channel();
        std::thread::spawn(move || out.send(connect(hello)));
        (lobby.phase, lobby.host) = (Phase::Joining(Some(joining)), name.into());
        lobby
    }

    fn cannot_join(&self, why: &str) -> String {
        if self.host.is_empty() { t!("Cannot join: {e}", e = why) } else { t!("Cannot join {host}: {e}", host = self.host, e = why) }
    }

    pub fn is_joining(&self) -> bool {
        matches!(self.phase, Phase::Joining(_))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn me(&self) -> u8 {
        self.me
    }

    /// The games that this device may have
    pub fn set_games(&mut self, games: Vec<(String, PathBuf)>) {
        self.games = Arc::new(games);
    }

    /// Something else is played from now on. For the host
    pub fn choose(&mut self, choice: Choice) {
        let number = self.offer.as_ref().map_or(0, |o| o.number) + 1;
        let usual = Rules::usual(&choice.system, &choice.core, self.way == Way::Usb);
        let rollback = if self.rollback_set { self.rules.rollback.min(abilities(&choice.core).most_rollback) } else { usual.rollback };
        self.rules = Rules { rollback, delay: self.rules.delay, ..usual };
        let settings = Settings { path: self.dirs.settings.clone(), game: Some(game_key(&choice.system, &choice.game)) };
        let options = settings.options(&choice.core).into_iter().collect();
        self.offer = Some(Offer { number, title: choice.title.clone(), about: choice.about.clone(), system: choice.system.clone(), core: choice.core.clone(), parcel: None, options });
        (self.places, self.wanted, self.open, self.cover) = (Vec::new(), BTreeMap::new(), BTreeMap::new(), choice.cover.clone());
        self.memory = choice.memory.clone().map(|m| (choice.rom.clone(), m));
        let dirs = self.dirs.clone();
        self.here = Own::Packing(Job::start(move |progress| {
            let Choice { rom, game, memory, system, core, cover, .. } = choice;
            parcel::pack(&dirs, &Settings::new(dirs.settings.clone()), [&rom, &game], memory.as_ref(), &system, &core, cover, progress)
        }));
        self.look_at_core();
        self.dirty = true;
    }

    pub fn set_rollback(&mut self, frames: u64) {
        (self.rules.rollback, self.rollback_set, self.dirty) = (frames, true, true);
    }

    /// The rules that the game would begin with if nobody had changed them
    pub fn usual(&self) -> Rules {
        self.offer.as_ref().map_or_else(Rules::default, |o| Rules::usual(&o.system, &o.core, self.way == Way::Usb))
    }

    pub fn reset_rollback(&mut self) {
        (self.rules.rollback, self.rollback_set, self.dirty) = (self.usual().rollback, false, true);
    }

    pub fn set_rules(&mut self, rules: Rules) {
        (self.rules, self.dirty) = (rules, true);
    }

    pub fn set_locked(&mut self, locked: bool) {
        (self.locked, self.dirty) = (locked, true);
    }

    /// The delay that the game would begin with now
    pub fn delay(&self) -> u64 {
        let pings: Vec<(f64, f64)> = self.members.iter().filter_map(|m| self.link.as_ref()?.ping(m.id)).collect();
        self.rules.delay.unwrap_or_else(|| delay_for(&pings, self.rules.rollback))
    }

    /// The core was installed, or another version of it.
    pub fn look_at_core(&mut self) {
        let Some(offer) = &self.offer else { return };
        let (dirs, id) = (self.dirs.clone(), offer.core.clone());
        self.facts = Some((offer.number, Err(Job::start(move |_| versions::facts(&dirs, &id)))));
    }

    /// See `versions::advice`.
    pub fn advice(&self) -> Option<versions::Advice> {
        let offer = self.offer.as_ref()?;
        let all: Vec<(String, Facts)> = self.members.iter().filter(|m| m.status.game == offer.number).filter_map(|m| Some((m.name.clone(), m.status.facts.clone()?))).collect();
        versions::advice(&all)
    }

    fn name(&self, id: u8) -> String {
        self.members.iter().find(|m| m.id == id).map_or_else(|| format!("#{id}"), |m| m.name.clone())
    }

    /// How this device stands
    fn status(&self) -> Status {
        let Some(offer) = &self.offer else { return Status::default() };
        let facts = self.facts.as_ref().filter(|f| f.0 == offer.number).and_then(|f| f.1.as_ref().ok());
        let (stage, part, problem) = match &self.here {
            Own::Failed(e) => (Stage::Failed, 0.0, e.clone()),
            Own::Copying(_, c) => (Stage::Copying, c.done as f64 / c.total.max(1) as f64, String::new()),
            Own::Packing(job) => (Stage::Checking, job.part(), String::new()),
            Own::Finding(job) => (Stage::Checking, job.part(), String::new()),
            Own::Nothing => (Stage::Checking, 0.0, String::new()),
            Own::Ready(_) => match facts {
                None => (Stage::Checking, 1.0, String::new()),
                Some(None) => (Stage::NoCore, 1.0, String::new()),
                Some(Some(_)) => (Stage::Ready, 1.0, String::new()),
            },
        };
        // That is known at once.
        let lacks = by_id(&offer.core).is_none_or(|c| !self.dirs.core_path(c).exists());
        let stage = if lacks && matches!(stage, Stage::Checking | Stage::Copying) && matches!(facts, Some(None)) { Stage::NoCore } else { stage };
        Status { game: offer.number, stage, part: (part.clamp(0.0, 1.0) * 100.0) as u32, problem, facts: facts.cloned().flatten() }
    }

    /// Does what is due. False: there is nothing new to see.
    pub fn tick(&mut self) -> bool {
        if self.over.is_some() || matches!(self.phase, Phase::Playing) {
            return false;
        }
        if let Phase::Joining(joining) = &mut self.phase {
            match joining.as_ref().map(|j| j.try_recv()) {
                Some(Ok(Ok(link))) => (self.link, *joining) = (Some(link), None),
                Some(Ok(Err(e))) => self.over = Some(self.cannot_join(&e)),
                Some(Err(TryRecvError::Disconnected)) => self.over = Some(self.cannot_join("?")),
                _ => {}
            }
        }
        if let Some(e) = self.link.as_mut().and_then(Link::problem) {
            self.over = Some(e);
            return true;
        }
        let before = (self.members.clone(), self.offer.clone(), self.rules, self.news.len());
        let incoming = self.link.as_mut().map(Link::receive).unwrap_or_default();
        for one in incoming {
            self.take(one);
            if self.over.is_some() || self.launch.is_some() {
                self.go();
                return true;
            }
        }
        self.work();
        self.send();
        before != (self.members.clone(), self.offer.clone(), self.rules, self.news.len())
    }

    fn take(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Asked(from, question) if self.is_host && self.is_found && !self.locked && self.members.len() < MOST => {
                let game = self.offer.as_ref().map(|o| o.title.clone()).unwrap_or_default();
                let notice = Notice { lobby: self.number, host: self.own.name.clone(), game, players: self.members.len(), tcp: self.way == Way::Tcp, port: self.port, protocol: PROTOCOL };
                self.link.iter().for_each(|l| l.reply(from, notice.answer(&question)));
            }
            Incoming::Asked(..) => {}
            Incoming::Knock(from, says) => self.knocked(from, &says),
            Incoming::Welcome(id, _) => (self.me, self.phase) = (id, Phase::Open),
            Incoming::Refused(why) => {
                let why = match why.as_str() {
                    "locked" => t!("The lobby is locked."),
                    "full" => t!("The lobby is full."),
                    "version" if cfg!(target_os = "android") => t!("The host has another version of ReallyFriendlyEmulator. See Settings > Updates."),
                    "version" => t!("The host has another version of ReallyFriendlyEmulator."),
                    "playing" => t!("The game has already started."),
                    _ => t!("The host refused."),
                };
                self.over = Some(self.cannot_join(why));
            }
            Incoming::Gone(id) if self.is_host => self.gone(id),
            Incoming::Gone(_) if self.is_joining() => self.over = Some(self.cannot_join(t!("no answer"))),
            Incoming::Gone(_) => self.over = Some(t!("The connection to {host} was lost.", host = self.host)),
            Incoming::Message(from, m) => m.parts.into_iter().for_each(|p| if self.is_host { self.from_client(from, p.kind, &p.data) } else { self.from_host(p.kind, &p.data) }),
        }
    }

    fn knocked(&mut self, from: SocketAddr, says: &[u8]) {
        let says: Value = serde_json::from_slice(says).unwrap_or_default();
        let Some(link) = &mut self.link else { return };
        let refusal = if says["protocol"].as_u64() != Some(PROTOCOL) {
            "version"
        } else if self.kicked.contains(&from.ip()) {
            "kicked"
        } else if self.locked {
            "locked"
        } else if self.members.len() >= MOST {
            "full"
        } else {
            ""
        };
        if !refusal.is_empty() {
            return link.refuse(from, refusal);
        }
        let wanted = says["name"].as_str().and_then(cleaned).unwrap_or_else(|| t!("Player").into());
        // The game, too, knows them by their names.
        let name = (1..).map(|n| if n == 1 { wanted.clone() } else { format!("{wanted} {n}") }).find(|n| !self.members.iter().any(|m| m.name == *n)).unwrap_or_default();
        let id = (1..=u8::MAX).find(|i| !self.members.iter().any(|m| m.id == *i)).unwrap_or(u8::MAX);
        link.accept(from, id, b"");
        self.news.push_back(t!("{player} joined.", player = name));
        self.members.push(Member { id, name, colour: serde_json::from_value(says["colour"].clone()).unwrap_or([200; 3]), status: Status::default(), ping: None });
        self.dirty = true;
    }

    /// A client is not there any more.
    fn gone(&mut self, id: u8) {
        if self.members.iter().any(|m| m.id == id) {
            self.news.push_back(t!("{player} left.", player = self.name(id)));
        }
        self.members.retain(|m| m.id != id);
        self.wanted.remove(&id);
        self.open.remove(&id);
        self.dirty = true;
    }

    fn from_client(&mut self, id: u8, kind: u8, data: &[u8]) {
        match kind {
            STATUS => {
                let status = serde_json::from_slice(data).ok().and_then(|v| Status::read(&v));
                if let (Some(status), Some(member)) = (status, self.members.iter_mut().find(|m| m.id == id)) {
                    self.dirty |= member.status != status;
                    member.status = status;
                }
            }
            WANT => {
                let number = self.offer.as_ref().map(|o| o.number);
                if let Some((_, part, _)) = numbers(data).filter(|n| Some(n.0) == number && n.1 < self.places.len()) {
                    self.wanted.entry(id).or_default().push_back((part, 0));
                }
            }
            BYE => {
                self.link.iter_mut().for_each(|l| l.remove(id));
                self.gone(id);
            }
            _ => {}
        }
    }

    fn from_host(&mut self, kind: u8, data: &[u8]) {
        match kind {
            LOBBY => {
                let v: Value = serde_json::from_slice(data).unwrap_or_default();
                if self.know(&v).is_none() {
                    self.over = Some(t!("The connection to {host} was lost.", host = self.host));
                }
            }
            DATA => self.copy(data),
            LAUNCH => {
                let v: Value = serde_json::from_slice(data).unwrap_or_default();
                let start = Start::read(&v).filter(|_| self.status().stage == Stage::Ready && v["game"].as_u64() == self.offer.as_ref().map(|o| o.number as u64));
                self.launch = start.map(|s| Start { me: self.me, ..s });
            }
            BYE => self.over = Some(if data.first() == Some(&1) { t!("The host removed you from the lobby.").into() } else { t!("{host} closed the lobby.", host = self.host) }),
            _ => {}
        }
    }

    /// How the host says that all of it stands. None: that makes no sense.
    fn know(&mut self, v: &Value) -> Option<()> {
        let member = |m: &Value| Some(Member {
            id: u8::try_from(m["id"].as_u64()?).ok()?, name: cleaned(m["name"].as_str()?)?, colour: serde_json::from_value(m["colour"].clone()).ok()?, status: Status::read(&m["status"])?,
            ping: m["ping"].as_u64().map(|p| p as u32),
        });
        let members: Vec<Member> = v["members"].as_array()?.iter().map(member).collect::<Option<_>>()?;
        let offer = if v["offer"].is_null() { None } else { Some(Offer::read(&v["offer"])?) };
        for new in members.iter().filter(|m| m.id != self.me && !self.members.is_empty() && !self.members.iter().any(|o| o.id == m.id)) {
            self.news.push_back(t!("{player} joined.", player = new.name));
        }
        for old in self.members.iter().filter(|m| m.id != self.me && !members.iter().any(|n| n.id == m.id)) {
            self.news.push_back(t!("{player} left.", player = old.name));
        }
        self.host = members.iter().find(|m| m.id == HOST)?.name.clone();
        (self.members, self.rules, self.locked) = (members, Rules::read(&v["rules"])?, v["locked"] == true);
        let is_new = offer.as_ref().map(|o| (o.number, o.parcel.is_some())) != self.offer.as_ref().map(|o| (o.number, o.parcel.is_some()));
        let is_other = offer.as_ref().map(|o| o.number) != self.offer.as_ref().map(|o| o.number);
        self.offer = offer;
        if is_other {
            (self.here, self.cover, self.memory) = (Own::Nothing, None, None);
            self.look_at_core();
        }
        if let Some(parcel) = self.offer.as_ref().filter(|_| is_new).and_then(|o| o.parcel.clone()) {
            let (dirs, games, system) = (self.dirs.clone(), self.games.clone(), self.offer.as_ref()?.system.clone());
            self.here = Own::Finding(Job::start(move |progress| {
                progress.total.store(parcel.parts.iter().map(|p| p.size).sum(), Relaxed);
                let warm = crate::warm::Warm::new(&dirs, 0);
                let here = |g: &PathBuf| if crate::remote::is_remote(g) { warm.as_it_is(g) } else { Some(g.clone()) };
                let mut games: Vec<PathBuf> = games.iter().filter(|g| g.0 == system && !parcel.parts[0].memory).filter_map(|g| here(&g.1)).collect();
                let mut found = parcel::find(&parcel, &games, &dirs, progress);
                // The library may still be searched, and it is better to wait for that than to copy what is here.
                let since = Instant::now();
                // Nobody has that in a file.
                let mut goes_on = !parcel.parts[0].memory;
                while goes_on && found[0].is_none() && since.elapsed() < SEARCHED && !progress.cancel.load(Relaxed) {
                    let all;
                    (all, goes_on) = crate::library::so_far();
                    let new: Vec<PathBuf> = all.iter().filter(|g| g.system == system).filter_map(|g| here(&g.path)).filter(|g| !games.contains(g)).collect();
                    if !new.is_empty() {
                        found = parcel::find(&parcel, &new, &dirs, progress);
                        games.extend(new);
                    } else if goes_on {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
                found
            }));
        }
        if v["asks"] == true {
            self.said = Status::default();
        }
        Some(())
    }

    /// Goes on with what this device has to do for the game.
    fn work(&mut self) {
        if let Some((_, facts)) = &mut self.facts {
            if let Some(done) = facts.as_ref().err().and_then(Job::done) {
                *facts = Ok(done.flatten());
            }
        }
        let Some(offer) = &mut self.offer else { return };
        let done = match &self.here {
            Own::Packing(job) => match job.done() {
                Some(Some(Ok((parcel, places)))) => {
                    // The host has all of it where it belongs.
                    let game = self.memory.as_ref().map_or_else(|| places[0].clone(), |m| m.0.clone());
                    (offer.parcel, self.places, self.dirty) = (Some(parcel), places, true);
                    Own::Ready(Ready { game, hacks: Vec::new(), system: None })
                }
                Some(Some(Err(e))) => Own::Failed(e),
                Some(None) => Own::Failed("?".into()),
                None => return,
            },
            Own::Finding(job) => match (job.done(), &offer.parcel) {
                (Some(Some(found)), Some(parcel)) => {
                    let parts: VecDeque<usize> = {
                        let mut all: Vec<usize> = (0..found.len()).filter(|i| found[*i].is_none()).collect();
                        all.sort_by_key(|i| parcel.parts[*i].role != Role::Cover);
                        all.into()
                    };
                    let total = parts.iter().map(|i| parcel.parts[*i].size).sum();
                    match self.begin_copying(&parts, total) {
                        Ok(()) => Own::Copying(found, Copying { parts, file: None, done: 0, total }),
                        Err(e) => Own::Failed(e),
                    }
                }
                (None, _) => return,
                _ => Own::Failed("?".into()),
            },
            _ => return,
        };
        self.here = done;
        self.settle();
    }

    fn begin_copying(&mut self, parts: &VecDeque<usize>, total: u64) -> Result<(), String> {
        let number = self.offer.as_ref().map_or(0, |o| o.number);
        if self.folder.as_ref().is_none_or(|f| crate::remote::free_space(f).is_some_and(|free| free < total)) {
            self.forget_folder();
            self.folder = Some(parcel::session_folder(&self.dirs, total)?);
        }
        for part in parts {
            let ask = [&number.to_le_bytes()[..], &(*part as u16).to_le_bytes()].concat();
            self.link.iter_mut().for_each(|l| l.send_sure(HOST, WANT, ask.clone()));
        }
        Ok(())
    }

    /// If all parts are there: this device can play.
    fn settle(&mut self) {
        let Own::Copying(found, copying) = &self.here else { return };
        let (Some(parcel), Some(folder)) = (self.offer.as_ref().and_then(|o| o.parcel.as_ref()), &self.folder) else { return };
        if !copying.parts.is_empty() {
            return;
        }
        let places: Vec<PathBuf> = found.iter().zip(&parcel.parts).map(|(f, part)| f.clone().unwrap_or_else(|| parcel::place(folder, part))).collect();
        self.here = match parcel::assemble(folder, parcel, &places, &self.dirs) {
            Ok(ready) => Own::Ready(ready),
            Err(e) => Own::Failed(e),
        };
    }

    /// A piece of a file from the host
    fn copy(&mut self, data: &[u8]) {
        let Some((number, part, rest)) = numbers(data) else { return };
        let (Some(offer), Some(folder), Own::Copying(_, copying)) = (&self.offer, &self.folder, &mut self.here) else { return };
        let Some(about) = offer.parcel.as_ref().and_then(|p| p.parts.get(part)) else { return };
        // Of the game before, or not the one that is next
        if number != offer.number || copying.parts.front() != Some(&part) {
            return;
        }
        let place = parcel::place(folder, about);
        let mut write = || -> std::io::Result<bool> {
            if copying.file.is_none() {
                let file = if about.memory {
                    let memory = Memory::new().map_err(std::io::Error::other)?;
                    self.memory.insert((place.clone(), memory)).1.file()?
                } else {
                    std::fs::create_dir_all(place.parent().unwrap_or(folder))?;
                    let _ = std::fs::remove_file(&place);
                    File::create_new(&place)?
                };
                copying.file = Some((file, Sha1::new(), 0));
            }
            let (file, sum, size) = copying.file.as_mut().expect("just made");
            if about.memory && *size + rest.len() as u64 > about.size {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            file.write_all(rest)?;
            sum.update(rest);
            *size += rest.len() as u64;
            copying.done += rest.len() as u64;
            Ok(*size >= about.size || rest.is_empty())
        };
        match write() {
            Ok(false) => return,
            Ok(true) => {
                let (_, sum, _) = copying.file.take().expect("it is written to");
                if parcel::hex(&sum.finalize()) != about.sha1 {
                    self.here = Own::Failed(t!("{file} arrived damaged", file = about.name));
                    return;
                }
                copying.parts.pop_front();
                if about.role == Role::Cover {
                    self.cover = Some(place);
                }
            }
            Err(e) => {
                self.here = Own::Failed(format!("{}: {e}", place.display()));
                return;
            }
        }
        self.settle();
    }

    fn send(&mut self) {
        let status = self.status();
        // Not each percent at once
        let due = self.told.is_none_or(|t| t.elapsed() > Duration::from_millis(if self.dirty { 60 } else { 300 }));
        if self.is_host {
            self.serve();
            let pings: Vec<Option<u32>> = self.members.iter().map(|m| Some(self.link.as_ref()?.ping(m.id)?.0.round() as u32)).collect();
            if let Some(me) = self.members.iter_mut().find(|m| m.id == HOST) {
                self.dirty |= me.status != status;
                me.status = status;
            }
            let slow = self.told.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) && self.members.iter().zip(&pings).any(|(m, p)| m.ping != *p);
            if due && (self.dirty || slow) {
                self.members.iter_mut().zip(pings).for_each(|(m, p)| m.ping = p);
                self.tell(false);
            }
        } else if due && status != self.said && !self.is_joining() {
            (self.told, self.said) = (Some(Instant::now()), status.clone());
            self.link.iter_mut().for_each(|l| l.send_sure(HOST, STATUS, status.json().to_string().into_bytes()));
        }
    }

    /// `asks`: the others are to say how they stand.
    fn tell(&mut self, asks: bool) {
        (self.dirty, self.told) = (false, Some(Instant::now()));
        let members: Vec<Value> = self.members.iter().map(|m| json!({ "id": m.id, "name": m.name, "colour": m.colour, "status": m.status.json(), "ping": m.ping })).collect();
        let words = json!({ "members": members, "offer": self.offer.as_ref().map(Offer::json), "rules": self.rules.json(), "locked": self.locked, "asks": asks }).to_string().into_bytes();
        self.to_all(LOBBY, &words);
    }

    fn to_all(&mut self, kind: u8, data: &[u8]) {
        let Some(link) = &mut self.link else { return };
        self.members.iter().filter(|m| m.id != HOST).for_each(|m| link.send_sure(m.id, kind, data.to_vec()));
    }

    /// Sends on the files that the clients want, as fast as they come through.
    fn serve(&mut self) {
        let (Some(link), Some(number)) = (&mut self.link, self.offer.as_ref().map(|o| o.number)) else { return };
        for (id, parts) in &mut self.wanted {
            while link.behind(*id) < AHEAD {
                let Some((part, at)) = parts.front_mut() else { break };
                let read = |open: &mut BTreeMap<u8, (usize, File)>| -> std::io::Result<Vec<u8>> {
                    if open.get(id).is_none_or(|o| o.0 != *part) {
                        open.insert(*id, (*part, File::open(&self.places[*part])?));
                    }
                    let file = &mut open.get_mut(id).expect("just opened").1;
                    file.seek(SeekFrom::Start(*at))?;
                    let mut data = Vec::new();
                    file.take(PIECE as u64).read_to_end(&mut data)?;
                    Ok(data)
                };
                // If it cannot be read, the client notices by what it got.
                let data = read(&mut self.open).map_err(|e| eprintln!("rfe: netplay: {}: {e}", self.places[*part].display())).unwrap_or_default();
                link.send_sure(*id, DATA, [&number.to_le_bytes()[..], &(*part as u16).to_le_bytes(), &data].concat());
                *at += data.len() as u64;
                let size = self.offer.as_ref().and_then(|o| o.parcel.as_ref()).map_or(0, |p| p.parts[*part].size);
                if data.is_empty() || *at >= size {
                    parts.pop_front();
                }
            }
        }
    }

    /// Can the host start? Err: why not
    pub fn may_start(&self) -> Result<(), String> {
        let Some(offer) = &self.offer else { return Err(t!("No game is selected.").into()) };
        if self.members.len() < 2 {
            return Err(t!("Nobody has joined yet.").into());
        }
        let late: Vec<&str> = self.members.iter().filter(|m| m.status.game != offer.number || m.status.stage != Stage::Ready).map(|m| m.name.as_str()).collect();
        if self.rules.runs_all() && self.members.len() > super::consoles::MOST {
            return Err(t!("At most {n} consoles", n = super::consoles::MOST));
        }
        if late.is_empty() { Ok(()) } else { Err(t!("Not ready: {players}", players = late.join(", "))) }
    }

    /// The host starts the game for all.
    fn all_facts(&self) -> Vec<Facts> {
        self.members.iter().filter_map(|m| m.status.facts.clone()).collect()
    }

    /// Do the devices here have different kinds of processors?
    pub fn is_mixed(&self) -> bool {
        versions::are_mixed(&self.all_facts())
    }

    /// What will be different from the host's options in this game
    pub fn overrides(&self) -> Overrides {
        Overrides::of(self.offer.as_ref().map_or("", |o| &o.core), &self.rules.circumstances(self.is_mixed()))
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.may_start()?;
        let (delay, Some(offer)) = (self.delay(), &self.offer) else { return Ok(()) };
        let can = abilities(&offer.core);
        // Each game's numbers are apart from those of the one before, also if that was put right many times.
        self.epoch = (self.epoch & 0xffff_0000).wrapping_add(0x1_0000);
        let players = self.members.iter().map(|m| Player { id: m.id, name: m.name.clone(), colour: m.colour, slots: 0 }).collect();
        let facts = self.all_facts();
        let start = Start {
            me: HOST, players, packets: self.rules.packets, each: self.rules.runs_all(), time: super::clock::now(), rollback: if self.rules.packets || self.rules.runs_all() { 0 } else { self.rules.rollback }, delay, auto: self.rules.delay.is_none(), epoch: self.epoch, settles: can.settles, options: offer.options.clone(),
            overrides: self.overrides(),
            core: offer.core.clone(), system: offer.system.clone(), same: facts.windows(2).all(|f| f[0].is_same(&f[1])), sets_up: true, ..Default::default()
        };
        let mut words = start.json();
        words["game"] = offer.number.into();
        self.to_all(LAUNCH, words.to_string().as_bytes());
        self.launch = Some(start);
        self.go();
        Ok(())
    }

    fn go(&mut self) {
        if self.launch.is_some() {
            if let Some(link) = &mut self.link {
                link.close_door();
            }
            self.phase = Phase::Playing;
        }
    }

    /// Is a game about to begin? Then this process leaves the connection alone.
    pub fn is_starting(&self) -> bool {
        self.launch.is_some()
    }

    /// What the game's process needs. Once for each game
    pub fn take_launch(&mut self) -> Result<Option<Launch>, String> {
        let Some(mut start) = self.launch.take() else { return Ok(None) };
        let (Own::Ready(ready), Some(link)) = (&self.here, &self.link) else { return Err("not ready".into()) };
        let folder = match &self.folder {
            Some(folder) => folder.clone(),
            None => self.folder.insert(parcel::session_folder(&self.dirs, 0)?).clone(),
        };
        start.link = link.describe();
        start.memory = self.memory.as_ref().map(|m| m.1.fd());
        start.folder = None;
        if start.each {
            let own = folder.join(format!("consoles-{}", start.epoch >> 16));
            std::fs::create_dir_all(&own).map_err(|e| format!("{}: {e}", own.display()))?;
            start.folder = Some(own);
        }
        if !self.is_host {
            (start.hacks, start.bios) = (Some(ready.hacks.clone()), ready.system.clone());
            if start.packets {
                // It is this player's own console.
                let own = Settings { path: self.dirs.settings.clone(), game: Some(game_key(&start.system, &ready.game)) };
                start.options = own.options(&start.core).into_iter().collect();
            } else if !start.each {
                // What is saved is the host's.
                let saves = folder.join(format!("saves-{}", start.epoch >> 16));
                std::fs::create_dir_all(&saves).map_err(|e| format!("{}: {e}", saves.display()))?;
                start.saves = Some(saves);
            }
        }
        let file = folder.join("start.json");
        crate::cores::write_atomic(&file, start.json().to_string().as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
        let files = Link::files(&start.link).into_iter().chain(start.memory).collect();
        Ok(Some(Launch { rom: ready.game.clone(), start: file, files }))
    }

    /// The game is over. `link`: how its process left the connection; None: it did not get to say so.
    pub fn back(&mut self, link: Option<&Value>) {
        self.launch = None;
        let there = match (link, &mut self.link) {
            // It never used it. The others may wait for this device.
            (Some(Value::Null), Some(link)) => {
                for to in self.members.iter().map(|m| m.id).filter(|id| if self.is_host { *id != HOST } else { *id == HOST }) {
                    link.send_sure(to, super::play::LEAVE, vec![self.me]);
                }
                true
            }
            (Some(how), Some(link)) => link.resume(how).is_some(),
            _ => false,
        };
        if !there {
            self.over = Some(t!("The game ended unexpectedly, and with it the connection.").into());
            return;
        }
        self.phase = Phase::Open;
        let Some(link) = &mut self.link else { return };
        link.wait_for(None);
        if self.is_host {
            if let Err(e) = link.open_door(self.port) {
                self.news.push_back(t!("Port {port}: {e}", port = self.port, e));
            }
            let gone: Vec<u8> = self.members.iter().map(|m| m.id).filter(|id| *id != HOST && !link.has(*id)).collect();
            gone.into_iter().for_each(|id| self.gone(id));
            self.members.iter_mut().filter(|m| m.id != HOST).for_each(|m| m.status = Status { stage: Stage::Away, ..Default::default() });
            self.tell(true);
        } else if !link.has(HOST) {
            self.over = Some(t!("The connection to {host} was lost.", host = self.host));
        } else {
            // It is told anew.
            self.said = Status::default();
        }
    }

    /// The host does not want this one here.
    pub fn kick(&mut self, id: u8) {
        let Some(link) = self.link.as_mut().filter(|_| self.is_host && id != HOST) else { return };
        self.kicked.extend(link.address(id).map(|a| a.ip()));
        link.say_goodbye(id, BYE, &[1]);
        self.gone(id);
    }

    /// Ends it for this device, and if it is the host for all.
    pub fn leave(&mut self) {
        let Some(link) = &mut self.link else { return };
        for to in self.members.iter().map(|m| m.id).filter(|id| if self.is_host { *id != HOST } else { *id == HOST }) {
            link.say_goodbye(to, BYE, &[0]);
        }
        self.link = None;
        self.over.get_or_insert_default();
    }

    fn forget_folder(&mut self) {
        if let Some(folder) = self.folder.take() {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

impl Drop for Lobby {
    fn drop(&mut self) {
        self.leave();
        self.forget_folder();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str) -> (PathBuf, Dirs, Identity) {
        let (root, dirs) = crate::warm::tests::dirs(&format!("lobby-{name}"));
        dirs.create().unwrap();
        // See `versions::facts`: here it only looks at the file.
        std::fs::write(dirs.core_path(by_id("fceumm").unwrap()), b"core").unwrap();
        (root, dirs, Identity { name: name.into(), colour: [9, 8, 7] })
    }

    fn run(all: &mut [&mut Lobby], until: &dyn Fn(&[&mut Lobby]) -> bool) {
        let start = Instant::now();
        while !until(all) {
            assert!(start.elapsed() < Duration::from_secs(20), "{:?}", all.iter().map(|l| (&l.members, &l.over)).collect::<Vec<_>>());
            all.iter_mut().for_each(|l| { l.tick(); });
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn joined(tcp: bool, dirs: &Dirs, own: &Identity, host: &Lobby) -> Lobby {
        let at = SocketAddr::new("127.0.0.1".parse().unwrap(), host.port());
        Lobby::join(dirs, own.clone(), tcp, "?", move || Ok(at))
    }

    #[test]
    fn from_joining_to_the_next_game() {
        for tcp in [true, false] {
            let (roots, devices): (Vec<_>, Vec<_>) = ["Ann", "Bob", "Cid"].map(|n| device(&format!("{n}{}", tcp as u8))).into_iter().map(|(r, d, i)| (r, (d, i))).unzip();
            let rom = roots[0].join("game.nes");
            let data: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(i) >> 7) as u8).collect();
            std::fs::write(&rom, &data).unwrap();
            let own = roots[1].join("mine.nes");
            std::fs::write(&own, &data).unwrap();
            let mut a = Lobby::host(&devices[0].0, devices[0].1.clone(), tcp, 0).unwrap();
            let mut b = joined(tcp, &devices[1].0, &devices[1].1, &a);
            b.set_games(vec![("nes".into(), own.clone())]);
            let mut c = joined(tcp, &devices[2].0, &devices[1].1, &a);
            run(&mut [&mut a, &mut b, &mut c], &|l| l.iter().all(|l| l.members.len() == 3));
            // They have the same name, and one had to get another.
            let names: std::collections::BTreeSet<&str> = c.members.iter().map(|m| m.name.as_str()).collect();
            assert_eq!((names.len(), c.members[0].id, c.may_start().is_err()), (3, HOST, true));
            a.choose(Choice { title: "Game".into(), about: "NES".into(), system: "nes".into(), core: "fceumm".into(), game: rom.clone(), rom: rom.clone(), memory: None, cover: None });
            assert!(a.may_start().is_err());
            run(&mut [&mut a, &mut b, &mut c], &|l| l[0].may_start().is_ok());
            assert_eq!((b.offer.as_ref().unwrap().title.as_str(), b.rules.rollback, b.advice()), ("Game", 5, None));
            a.start().unwrap();
            run(&mut [&mut b, &mut c], &|l| l.iter().all(|l| l.is_starting()));
            let launches: Vec<Launch> = [&mut a, &mut b, &mut c].into_iter().map(|l| l.take_launch().unwrap().unwrap()).collect();
            assert_eq!((&launches[0].rom, &launches[1].rom), (&rom, &own));
            assert_eq!(std::fs::read(&launches[2].rom).unwrap(), data);
            let copy = launches[2].rom.clone();
            let starts: Vec<Start> = launches.iter().map(|l| Start::read(&serde_json::from_slice(&std::fs::read(&l.start).unwrap()).unwrap()).unwrap()).collect();
            assert!(starts[0].same && starts[2].me == c.me() && starts[2].saves.is_some() && starts[0].saves.is_none() && starts.iter().all(|s| s.players.len() == 3 && s.epoch == 0x1_0000));
            // While they play nobody touches the connection. Then all come back, though the host only later.
            assert!(!a.tick() && !b.tick());
            for l in [&mut b, &mut c, &mut a] {
                l.back(Some(&Value::Null));
            }
            run(&mut [&mut a, &mut b, &mut c], &|l| l[0].may_start().is_ok());
            // Another game, which nobody else has
            std::fs::write(&rom, b"another").unwrap();
            a.set_rollback(2);
            a.choose(Choice { title: "Two".into(), about: String::new(), system: "nes".into(), core: "fceumm".into(), game: rom.clone(), rom: rom.clone(), memory: None, cover: Some(own.clone()) });
            run(&mut [&mut a, &mut b, &mut c], &|l| l[0].may_start().is_ok() && l[1].offer.as_ref().is_some_and(|o| o.title == "Two"));
            assert_eq!((a.rules.rollback, std::fs::read(b.cover.as_ref().unwrap()).unwrap().len()), (2, data.len()));
            a.kick(c.me());
            run(&mut [&mut a, &mut b, &mut c], &|l| l[2].over.is_some() && l[1].members.len() == 2);
            let mut again = joined(tcp, &devices[2].0, &devices[2].1, &a);
            run(&mut [&mut a, &mut b, &mut again], &|l| l[2].over.is_some());
            drop(a);
            run(&mut [&mut b], &|l| l[0].over.is_some());
            drop((b, c));
            assert!(!copy.exists(), "what was copied is only there for the session");
            roots.iter().for_each(|r| std::fs::remove_dir_all(r).unwrap());
        }
    }

    /// Two cartridges as one are in no file at the host's, and in none at the others'.
    #[test]
    fn from_memory_to_memory() {
        let ((root, dirs, own), (other, guest, name)) = (device("Flo"), device("Gus"));
        let data: Vec<u8> = (0..4_456_448u32).map(|i| (i.wrapping_mul(i) >> 9) as u8).collect();
        let rom = root.join("Sonic 3 LOCKON Sonic & Knuckles.md");
        let mut a = Lobby::host(&dirs, own, true, 0).unwrap();
        let mut b = joined(true, &guest, &name, &a);
        run(&mut [&mut a, &mut b], &|l| l.iter().all(|l| l.members.len() == 2));
        a.choose(Choice { title: "Both".into(), about: String::new(), system: "megadrive".into(), core: "fceumm".into(), game: rom.clone(), rom: rom.clone(), memory: Some(Memory::of(&data).unwrap()), cover: None });
        run(&mut [&mut a, &mut b], &|l| l[0].may_start().is_ok());
        a.start().unwrap();
        run(&mut [&mut b], &|l| l[0].is_starting());
        for (lobby, is_host) in [(&mut a, true), (&mut b, false)] {
            let launch = lobby.take_launch().unwrap().unwrap();
            let start = Start::read(&serde_json::from_slice(&std::fs::read(&launch.start).unwrap()).unwrap()).unwrap();
            let fd = start.memory.unwrap();
            assert!(launch.files.contains(&fd) && std::fs::read(format!("/proc/self/fd/{fd}")).unwrap() == data);
            assert!(launch.rom.file_name() == rom.file_name() && !launch.rom.exists() && (launch.rom == rom) == is_host);
            lobby.back(Some(&Value::Null));
        }
        // Another game: that is gone.
        let plain = root.join("g.nes");
        std::fs::write(&plain, b"a game").unwrap();
        a.choose(Choice { title: "Two".into(), about: String::new(), system: "nes".into(), core: "fceumm".into(), game: plain.clone(), rom: plain, memory: None, cover: None });
        run(&mut [&mut a, &mut b], &|l| l[0].may_start().is_ok() && l[1].offer.as_ref().is_some_and(|o| o.title == "Two"));
        assert!(a.memory.is_none() && b.memory.is_none());
        drop((a, b));
        [root, other].iter().for_each(|r| std::fs::remove_dir_all(r).unwrap());
    }

    #[test]
    fn who_does_not_get_in() {
        let ((root, dirs, own), (other, guest, name)) = (device("Dan"), device("Eve"));
        let mut a = Lobby::host(&dirs, own, true, 0).unwrap();
        a.set_locked(true);
        let mut b = joined(true, &guest, &name, &a);
        run(&mut [&mut a, &mut b], &|l| l[1].over.is_some());
        let mut c = Lobby::join(&guest, name, true, "?", || Err("nowhere".into()));
        run(&mut [&mut c], &|l| l[0].over.is_some());
        assert!(c.over.as_ref().unwrap().contains("nowhere") && a.members.len() == 1);
        [root, other].iter().for_each(|r| std::fs::remove_dir_all(r).unwrap());
    }
}
