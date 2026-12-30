//! RetroAchievements: the account, a game's achievements and leaderboards, and what is unlocked while
//! playing. rcheevos (vendor/rcheevos) decides all of that; here are its connection to the server, the
//! core's memory, and what is told to the player (`overlay`).
//!
//! rcheevos is only used by the thread that made its client. Requests are made in other threads, and
//! their answers wait until `Client::go_on`.
use crate::core::{state, Core};
use crate::secrets::Secrets;
use crate::settings::Settings;
use crate::video::Layer;
use ffi::*;
pub use overlay::{Lockstep, Overlay, Popup, Speed};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[allow(dead_code)]
mod ffi;
mod hash;
mod overlay;
#[cfg(test)]
mod tests;

/// The name that RetroAchievements knows clients by. Unlocks from one that they have not approved do not
/// count as hardcore. It must stay our own: posing as another emulator is against their rules.
const USER_AGENT: &str = concat!("libretro-frontend/", env!("CARGO_PKG_VERSION"), " (Linux) rcheevos/12.5");

const USER: &str = "retroachievements_username";
/// What the server gives for a password, which is not kept
const TOKEN: &str = "retroachievements_token";

/// Without a connection it is tried again after this long.
const RETRY: Duration = Duration::from_secs(30);
/// Leaving a game waits no longer than this for unlocks to arrive.
const LAST_WORDS: Duration = Duration::from_secs(8);

static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
        .user_agent(USER_AGENT)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build().into()
});

#[derive(Clone, PartialEq)]
pub struct Account {
    pub user: String,
    token: String,
}

impl Account {
    pub fn load(secrets: &Secrets) -> Option<Account> {
        let account = Account { user: secrets.get(USER), token: secrets.get(TOKEN) };
        (!account.user.is_empty() && !account.token.is_empty()).then_some(account)
    }

    pub fn save(&self, secrets: &Secrets) -> Result<(), String> {
        secrets.set(USER, &self.user)?;
        secrets.set(TOKEN, &self.token)
    }

    pub fn forget(secrets: &Secrets) -> Result<(), String> {
        secrets.set(USER, "")?;
        secrets.set(TOKEN, "")
    }
}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

fn time(seconds: i64) -> Option<SystemTime> {
    u64::try_from(seconds).ok().filter(|s| *s > 0).map(|s| UNIX_EPOCH + Duration::from_secs(s))
}

/// What went wrong, with rcheevos' number for it
#[derive(Clone, Debug, PartialEq)]
struct Problem(c_int, String);

impl Problem {
    /// Would trying again only bring the same?
    fn is_final(&self) -> bool {
        self.is_rejection() || self.is_unknown_game()
    }

    fn is_rejection(&self) -> bool {
        [error::ACCESS_DENIED, error::INVALID_CREDENTIALS, error::EXPIRED_TOKEN].contains(&self.0)
    }

    fn is_unknown_game(&self) -> bool {
        [error::NO_GAME_LOADED, error::NOT_FOUND].contains(&self.0)
    }

    fn explain(&self) -> String {
        match self.0 {
            error::EXPIRED_TOKEN | error::ACCESS_DENIED => t!("RetroAchievements sign-in expired. Sign in again.").into(),
            error::INVALID_CREDENTIALS => t!("Invalid username or password.").into(),
            _ if self.is_unknown_game() => t!("This file is not known to RetroAchievements.").into(),
            _ => t!("RetroAchievements: {error}", error = self.1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Usual,
    Missable,
    Progression,
    Win,
}

#[derive(Clone, Debug)]
pub struct Achievement {
    pub id: u32,
    pub title: String,
    pub about: String,
    /// The address of its picture as it is now, unlocked or not
    pub badge: String,
    /// That of the unlocked one
    badge_unlocked: String,
    pub points: u32,
    pub unlocked: bool,
    pub hardcore: bool,
    pub when: Option<SystemTime>,
    /// "3/10"
    pub progress: String,
    /// The percentage of players who have it
    pub rarity: f32,
    pub kind: Kind,
    /// It can be lost right now.
    pub active: bool,
    /// Its unlock has not reached the server yet.
    pub unsent: bool,
    /// It needs something that the core does not have.
    pub unsupported: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Leaderboard {
    pub id: u32,
    pub title: String,
    pub about: String,
}

/// All there is for a game
#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub title: String,
    pub achievements: Vec<Achievement>,
    pub leaderboards: Vec<Leaderboard>,
    /// What the player is doing, as others see it
    pub presence: String,
    pub hardcore: bool,
}

impl Listing {
    pub fn counts(&self) -> (usize, usize) {
        (self.achievements.iter().filter(|a| a.unlocked).count(), self.achievements.len())
    }

    pub fn points(&self) -> (u32, u32) {
        let sum = |unlocked: bool| self.achievements.iter().filter(|a| a.unlocked || !unlocked).map(|a| a.points).sum();
        (sum(true), sum(false))
    }
}

/// A place on a leaderboard
#[derive(Clone, Debug, PartialEq)]
pub struct Score {
    pub rank: u32,
    pub user: String,
    pub score: String,
    pub when: Option<SystemTime>,
}

#[derive(Debug)]
enum News {
    Unlocked { title: String, about: String, badge: String, points: u32 },
    Challenge(u32, Option<String>),
    /// The picture, and "3/10"
    Progress(Option<(String, String)>),
    Attempt { title: String, about: String },
    AttemptFailed(String),
    Submitted { title: String, score: String },
    Ranked { score: String, best: String, rank: u32, of: u32 },
    Tracker(u32, Option<String>),
    Complete,
    Reset,
    Refused(String),
    Offline,
    Online,
}

struct Answered {
    call: Answer,
    /// rcheevos' own pointer, which this only hands back
    data: usize,
    status: c_int,
    body: Vec<u8>,
    unlocks: bool,
}

type Slot<T> = RefCell<Option<Result<T, Problem>>>;
type Memory = (unsafe extern "C" fn(u32) -> *mut c_void, unsafe extern "C" fn(u32) -> usize);

/// What rcheevos' calls can reach
struct Shared {
    news: RefCell<Vec<News>>,
    /// None: they were not looked up yet.
    regions: RefCell<Option<Box<rc_libretro_memory_regions_t>>>,
    /// The core's; None: there is no core.
    memory: Option<Memory>,
    answers: (mpsc::Sender<Answered>, mpsc::Receiver<Answered>),
    /// Requests under way that tell the server of something that was achieved
    unlocks: Cell<usize>,
    login: Slot<()>,
    load: Slot<()>,
    scores: Slot<Vec<Score>>,
}

struct Client {
    raw: *mut rc_client_t,
    shared: Box<Shared>,
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe { rc_client_destroy(self.raw) };
    }
}

unsafe fn shared<'a>(client: *const rc_client_t) -> &'a Shared {
    &*rc_client_get_userdata(client).cast::<Shared>()
}

thread_local! {
    /// For `memory_info`, which is not told whose it is about
    static CORE: Cell<Option<Memory>> = const { Cell::new(None) };
}

unsafe extern "C" fn memory_info(id: u32, info: *mut rc_libretro_core_memory_info_t) {
    let (data, size) = CORE.get().map_or((std::ptr::null_mut(), 0), |(data, size)| (data(id), size(id)));
    *info = rc_libretro_core_memory_info_t { data: data.cast(), size };
}

unsafe extern "C" fn read_memory(address: u32, buffer: *mut u8, count: u32, client: *mut rc_client_t) -> u32 {
    let shared = shared(client);
    if shared.memory.is_none() {
        // Only to look at: all addresses are as good as any.
        std::ptr::write_bytes(buffer, 0, count as usize);
        return count;
    }
    let mut regions = shared.regions.borrow_mut();
    if regions.is_none() {
        let game = rc_client_get_game_info(client);
        if game.is_null() || (*game).console_id == 0 {
            return 0;
        }
        CORE.set(shared.memory);
        let map = state().memory_maps.clone();
        let map = retro_memory_map { descriptors: map.0.as_ptr(), num_descriptors: map.0.len() as u32 };
        let mut found: Box<rc_libretro_memory_regions_t> = Box::new(std::mem::zeroed());
        rc_libretro_memory_init(&mut *found, &map, memory_info, (*game).console_id);
        *regions = Some(found);
    }
    regions.as_ref().map_or(0, |r| rc_libretro_memory_read(&**r, address, buffer, count))
}

/// GET, or POST if there is something to send. The status is `RETRYABLE` if there is no answer, and the
/// rest is why then.
fn request(url: &str, post: Option<(String, String)>) -> (c_int, Vec<u8>) {
    let answer = match post {
        Some((kind, data)) => AGENT.post(url).header("Content-Type", kind).send(data),
        None => AGENT.get(url).call(),
    };
    let read = answer.and_then(|mut r| Ok((r.status().as_u16() as c_int, r.body_mut().with_config().limit(64 << 20).read_to_vec()?)));
    read.unwrap_or_else(|e| (RETRYABLE, e.to_string().into_bytes()))
}

unsafe extern "C" fn server_call(what: *const rc_api_request_t, call: Answer, data: *mut c_void, client: *mut rc_client_t) {
    let shared = shared(client);
    let (url, post, kind) = (text((*what).url), text((*what).post_data), text((*what).content_type));
    let unlocks = ["r=awardachievement&", "r=submitlbentry&"].iter().any(|r| post.contains(r));
    shared.unlocks.set(shared.unlocks.get() + unlocks as usize);
    let (answers, data) = (shared.answers.0.clone(), data as usize);
    std::thread::spawn(move || {
        let kind = if kind.is_empty() { "application/x-www-form-urlencoded".into() } else { kind };
        let (status, body) = request(&url, (!post.is_empty()).then_some((kind, post)));
        let _ = answers.send(Answered { call, data, status, body, unlocks });
    });
}

/// `data`: the slot for the result
unsafe extern "C" fn finished(result: c_int, message: *const c_char, _: *mut rc_client_t, data: *mut c_void) {
    let slot = &*data.cast::<Slot<()>>();
    *slot.borrow_mut() = Some(if result == 0 { Ok(()) } else { Err(Problem(result, text(message))) });
}

unsafe extern "C" fn scores_came(result: c_int, message: *const c_char, list: *mut rc_client_leaderboard_entry_list_t, _: *mut rc_client_t, data: *mut c_void) {
    let slot = &*data.cast::<Slot<Vec<Score>>>();
    let scores = if result == 0 && !list.is_null() {
        let entries = (0..(*list).num_entries as usize).map(|i| &*(*list).entries.add(i));
        Ok(entries.map(|e| Score { rank: e.rank, user: text(e.user), score: text(e.display.as_ptr()), when: time(e.submitted) }).collect())
    } else {
        Err(Problem(result, text(message)))
    };
    if !list.is_null() {
        rc_client_destroy_leaderboard_entry_list(list);
    }
    *slot.borrow_mut() = Some(scores);
}

unsafe extern "C" fn happened(event: *const rc_client_event_t, client: *mut rc_client_t) {
    let e = &*event;
    let (achievement, board, tracker) = (e.achievement.as_ref(), e.leaderboard.as_ref(), e.leaderboard_tracker.as_ref());
    let news = match e.kind {
        event::ACHIEVEMENT_TRIGGERED => achievement.map(|a| News::Unlocked { title: text(a.title), about: text(a.description), badge: text(a.badge_url), points: a.points }),
        event::CHALLENGE_SHOW => achievement.map(|a| News::Challenge(a.id, Some(text(a.badge_url)))),
        event::CHALLENGE_HIDE => achievement.map(|a| News::Challenge(a.id, None)),
        event::PROGRESS_SHOW | event::PROGRESS_UPDATE => achievement.map(|a| News::Progress(Some((text(a.badge_locked_url), text(a.measured_progress.as_ptr()))))),
        event::PROGRESS_HIDE => Some(News::Progress(None)),
        event::LEADERBOARD_STARTED => board.map(|b| News::Attempt { title: text(b.title), about: text(b.description) }),
        event::LEADERBOARD_FAILED => board.map(|b| News::AttemptFailed(text(b.title))),
        event::LEADERBOARD_SUBMITTED => board.map(|b| News::Submitted { title: text(b.title), score: text(b.tracker_value) }),
        event::SCOREBOARD => e.leaderboard_scoreboard.as_ref().map(|s| News::Ranked {
            score: text(s.submitted_score.as_ptr()), best: text(s.best_score.as_ptr()), rank: s.new_rank, of: s.num_entries,
        }),
        event::TRACKER_SHOW | event::TRACKER_UPDATE => tracker.map(|t| News::Tracker(t.id, Some(text(t.display.as_ptr())))),
        event::TRACKER_HIDE => tracker.map(|t| News::Tracker(t.id, None)),
        event::GAME_COMPLETED => Some(News::Complete),
        event::RESET => Some(News::Reset),
        event::SERVER_ERROR => e.server_error.as_ref().map(|s| News::Refused(text(s.error_message))),
        event::DISCONNECTED => Some(News::Offline),
        event::RECONNECTED => Some(News::Online),
        _ => None,
    };
    shared(client).news.borrow_mut().extend(news);
}

unsafe extern "C" fn log(message: *const c_char, _: *const rc_client_t) {
    eprintln!("[achievements] {}", text(message));
}

impl Client {
    /// `memory`: the core's. None: there is none.
    fn new(memory: Option<Memory>) -> Client {
        let shared = Box::new(Shared {
            news: Default::default(), regions: Default::default(), memory, answers: mpsc::channel(), unlocks: Cell::new(0),
            login: Default::default(), load: Default::default(), scores: Default::default(),
        });
        unsafe {
            let raw = rc_client_create(read_memory, server_call);
            assert!(!raw.is_null(), "out of memory");
            rc_client_set_userdata(raw, (&raw const *shared).cast_mut().cast());
            rc_client_set_event_handler(raw, happened);
            rc_client_enable_logging(raw, if std::env::var_os("RFE_VERBOSE").is_some() { 3 } else { 1 }, log);
            // For tests, which must not reach the real one
            #[cfg(any(test, feature = "fake-pads"))]
            rc_client_set_host(raw, c(&tests_host()).as_ptr());
            Client { raw, shared }
        }
    }

    fn slot<T>(slot: &Slot<T>) -> *mut c_void {
        slot.borrow_mut().take();
        (&raw const *slot).cast_mut().cast()
    }

    fn sign_in(&self, account: &Account) {
        unsafe { rc_client_begin_login_with_token(self.raw, c(&account.user).as_ptr(), c(&account.token).as_ptr(), finished, Self::slot(&self.shared.login)) };
    }

    fn load(&self, hash: &str) {
        unsafe { rc_client_begin_load_game(self.raw, c(hash).as_ptr(), finished, Self::slot(&self.shared.load)) };
    }

    /// Hands on the answers that have come. `frame`: the game has moved on by one.
    fn go_on(&self, frame: bool) {
        while let Ok(answer) = self.shared.answers.1.try_recv() {
            self.hand_on(answer);
        }
        unsafe { if frame { rc_client_do_frame(self.raw) } else { rc_client_idle(self.raw) } }
    }

    fn hand_on(&self, answer: Answered) {
        self.shared.unlocks.set(self.shared.unlocks.get() - answer.unlocks as usize);
        // C may expect the text to end with a zero.
        let mut body = answer.body;
        let length = body.len();
        body.push(0);
        let response = rc_api_server_response_t { body: body.as_ptr().cast(), body_length: length, http_status_code: answer.status };
        unsafe { (answer.call)(&response, answer.data as *mut c_void) };
    }

    /// For threads that have nothing else to do
    fn wait<T>(&self, slot: &Slot<T>) -> Result<T, Problem> {
        loop {
            if let Some(result) = slot.borrow_mut().take() {
                return result;
            }
            if let Ok(answer) = self.shared.answers.1.recv_timeout(Duration::from_millis(50)) {
                self.hand_on(answer);
            }
            self.go_on(false);
        }
    }

    fn listing(&self) -> Listing {
        let mut listing = Listing::default();
        unsafe {
            let Some(game) = rc_client_get_game_info(self.raw).as_ref() else { return listing };
            listing.title = text(game.title);
            listing.hardcore = rc_client_get_hardcore_enabled(self.raw) != 0;
            let list = rc_client_create_achievement_list(self.raw, CATEGORY_CORE, GROUPING_PROGRESS);
            if let Some(l) = list.as_ref() {
                for bucket in (0..l.num_buckets as usize).map(|i| &*l.buckets.add(i)) {
                    listing.achievements.extend((0..bucket.num_achievements as usize).map(|i| Achievement::of(&**bucket.achievements.add(i), listing.hardcore)));
                }
                rc_client_destroy_achievement_list(list);
            }
            let list = rc_client_create_leaderboard_list(self.raw, 0);
            if let Some(l) = list.as_ref() {
                for bucket in (0..l.num_buckets as usize).map(|i| &*l.buckets.add(i)) {
                    let boards = (0..bucket.num_leaderboards as usize).map(|i| &**bucket.leaderboards.add(i));
                    listing.leaderboards.extend(boards.map(|b| Leaderboard { id: b.id, title: text(b.title), about: text(b.description) }));
                }
                rc_client_destroy_leaderboard_list(list);
            }
            let mut presence = [0 as c_char; 256];
            if rc_client_get_rich_presence_message(self.raw, presence.as_mut_ptr(), presence.len()) > 0 {
                listing.presence = text(presence.as_ptr());
            }
        }
        listing
    }

    /// The ids of what an account has unlocked, without telling the server that it is played
    fn unlocks(&self, account: &Account, hardcore: bool) -> Result<Vec<u32>, String> {
        let (user, token) = (c(&account.user), c(&account.token));
        unsafe {
            let game = rc_client_get_game_info(self.raw).as_ref().map_or(0, |g| g.id);
            let of = rc_api_fetch_user_unlocks_request_t { username: user.as_ptr(), api_token: token.as_ptr(), game_id: game, hardcore: hardcore as u32 };
            let mut what: rc_api_request_t = std::mem::zeroed();
            if rc_api_init_fetch_user_unlocks_request(&mut what, &of) != 0 {
                return Err("invalid request".into());
            }
            let (url, post, kind) = (text(what.url), text(what.post_data), text(what.content_type));
            rc_api_destroy_request(&mut what);
            #[cfg(any(test, feature = "fake-pads"))]
            let url = url.replacen("https://retroachievements.org", &tests_host(), 1);
            let (status, body) = request(&url, Some((kind, post)));
            if status == RETRYABLE {
                return Err(String::from_utf8_lossy(&body).into_owned());
            }
            let length = body.len();
            let body = CString::new(body).unwrap_or_default();
            let response = rc_api_server_response_t { body: body.as_ptr(), body_length: length.min(body.as_bytes().len()), http_status_code: status };
            let mut out: rc_api_fetch_user_unlocks_response_t = std::mem::zeroed();
            let result = rc_api_process_fetch_user_unlocks_server_response(&mut out, &response);
            let ids = if result == 0 && out.response.succeeded != 0 {
                Ok((0..out.num_achievement_ids as usize).map(|i| *out.achievement_ids.add(i)).collect())
            } else {
                Err(Some(text(out.response.error_message)).filter(|e| !e.is_empty()).unwrap_or_else(|| format!("HTTP {status}")))
            };
            rc_api_destroy_fetch_user_unlocks_response(&mut out);
            ids
        }
    }
}

#[cfg(test)]
fn tests_host() -> String {
    tests::HOST.with_borrow(String::clone)
}

#[cfg(all(not(test), feature = "fake-pads"))]
fn tests_host() -> String {
    // No server has this port.
    std::env::var("RFE_ACHIEVEMENTS_SERVER").unwrap_or("http://127.0.0.1:9".into())
}

impl Achievement {
    unsafe fn of(a: &rc_client_achievement_t, hardcore: bool) -> Achievement {
        // In hardcore mode only those that were unlocked in it count.
        let unlocked = a.unlocked & if hardcore { HARDCORE } else { SOFTCORE | HARDCORE } != 0;
        let (badge_unlocked, locked) = (text(a.badge_url), text(a.badge_locked_url));
        Achievement {
            id: a.id, title: text(a.title), about: text(a.description), badge: if unlocked { badge_unlocked.clone() } else { locked }, badge_unlocked, points: a.points, unlocked,
            hardcore: a.unlocked & HARDCORE != 0, when: time(a.unlock_time).filter(|_| unlocked), progress: if unlocked { String::new() } else { text(a.measured_progress.as_ptr()) },
            rarity: if hardcore { a.rarity_hardcore } else { a.rarity },
            kind: match a.kind {
                kind::MISSABLE => Kind::Missable,
                kind::PROGRESSION => Kind::Progression,
                kind::WIN => Kind::Win,
                _ => Kind::Usual,
            },
            active: a.bucket == bucket::ACTIVE_CHALLENGE, unsent: a.bucket == bucket::UNSYNCED, unsupported: a.bucket == bucket::UNSUPPORTED,
        }
    }
}

/// Gets the token for a password. Takes as long as the server does; so do the next two.
pub fn sign_in(user: &str, password: &str) -> Result<Account, String> {
    let client = Client::new(None);
    unsafe { rc_client_begin_login_with_password(client.raw, c(user.trim()).as_ptr(), c(password).as_ptr(), finished, Client::slot(&client.shared.login)) };
    client.wait(&client.shared.login).map_err(|e| e.explain())?;
    let account = unsafe { rc_client_get_user_info(client.raw).as_ref().map(|u| Account { user: text(u.username), token: text(u.token) }) };
    account.filter(|a| !a.token.is_empty()).ok_or_else(|| Problem(0, "no token".into()).explain())
}

/// Can there be any for this system?
pub fn covers(system: &str) -> bool {
    hash::console(system, Path::new("")).is_some()
}

/// What there is for a game that is not being played
pub fn look_up(account: &Account, system: &str, file: &Path, hardcore: bool) -> Result<Listing, String> {
    let hash = hash::of(system, file).ok_or_else(|| Problem(error::NOT_FOUND, String::new()).explain())?;
    let client = Client::new(None);
    unsafe {
        rc_client_set_hardcore_enabled(client.raw, 0);
        // Then no session begins, which others would see as the game being played.
        rc_client_set_spectator_mode_enabled(client.raw, 1);
    }
    client.sign_in(account);
    client.wait(&client.shared.login).map_err(|e| e.explain())?;
    client.load(&hash);
    client.wait(&client.shared.load).map_err(|e| e.explain())?;
    let mut listing = client.listing();
    let explain = |e| Problem(0, e).explain();
    let hard = client.unlocks(account, true).map_err(explain)?;
    let soft = if hardcore { Vec::new() } else { client.unlocks(account, false).map_err(explain)? };
    for a in &mut listing.achievements {
        a.hardcore = hard.contains(&a.id);
        a.unlocked = a.hardcore || soft.contains(&a.id);
        if a.unlocked {
            a.badge = a.badge_unlocked.clone();
        }
    }
    listing.achievements.sort_by_key(|a| a.unlocked);
    listing.hardcore = hardcore;
    listing.presence.clear();
    Ok(listing)
}

/// The best on a leaderboard, and those around the player: how many of each
const BEST: u32 = 10;
const AROUND: u32 = 11;

pub fn scores(account: &Account, board: u32) -> Result<Vec<Score>, String> {
    let client = Client::new(None);
    client.sign_in(account);
    client.wait(&client.shared.login).map_err(|e| e.explain())?;
    let slot = &client.shared.scores;
    unsafe { rc_client_begin_fetch_leaderboard_entries(client.raw, board, 1, BEST, scores_came, Client::slot(slot)) };
    let mut all = client.wait(slot).map_err(|e| e.explain())?;
    unsafe { rc_client_begin_fetch_leaderboard_entries_around_user(client.raw, board, AROUND, scores_came, Client::slot(slot)) };
    // Those are of no interest if the player is not on it.
    let around = client.wait(slot).unwrap_or_default();
    if around.iter().any(|s| s.user.eq_ignore_ascii_case(&account.user)) {
        all.extend(around);
    }
    all.sort_by_key(|s| s.rank);
    all.dedup_by(|a, b| a.user == b.user);
    Ok(all)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Signing in, or waiting to try that again: what went wrong then
    Connecting(Option<String>),
    /// The game's achievements are being fetched.
    Loading,
    Ready,
    /// There is nothing for this game.
    Nothing,
    Failed(String),
}

/// The achievements of the game that is played
pub struct Session {
    client: Client,
    pub account: Account,
    core: String,
    console: u32,
    hashing: mpsc::Receiver<Option<String>>,
    hash: Option<String>,
    signed_in: bool,
    pub status: Status,
    retry: Option<Instant>,
    /// Shown over the game
    overlay: Overlay,
    /// Of what may be lost, how far something is, and leaderboards' values
    indicators: bool,
    reset: bool,
    /// Something was unlocked.
    chime: bool,
    maps: u32,
    /// As it was set when that was last looked at. A loaded state may have ended it since.
    wanted_hardcore: bool,
}

/// The rules for a core, and those that it has for one system only
fn permits(core: &str, console: u32, key: &str, value: &str) -> bool {
    [0, console].into_iter().all(|console| unsafe {
        let rules = rc_libretro_get_disallowed_settings_for_system(c(core).as_ptr(), console);
        rules.is_null() || rc_libretro_is_setting_allowed(rules, c(key).as_ptr(), c(value).as_ptr()) != 0
    })
}

impl Session {
    /// `file`: what the core has loaded. None: achievements are off, or there is no account.
    pub fn start(settings: &Settings, secrets: &Secrets, core: &Core, system: &str, file: &Path, boxes: PathBuf) -> Option<Session> {
        let account = Account::load(secrets).filter(|_| settings.achievements())?;
        let client = Client::new(Some(core.memory()));
        unsafe { rc_client_set_hardcore_enabled(client.raw, 0) };
        client.sign_in(&account);
        let (made, hashing) = mpsc::channel();
        let console = hash::console(system, file).unwrap_or(0);
        let (system, file) = (system.to_string(), file.to_path_buf());
        std::thread::spawn(move || made.send(hash::of(&system, &file)));
        let mut session = Session {
            client, account, core: core.name.clone(), console, hashing, hash: None, signed_in: false, status: Status::Connecting(None), retry: None,
            overlay: Overlay::new(boxes), indicators: settings.achievement_indicators(), reset: false, chime: false, maps: 0, wanted_hardcore: settings.hardcore(),
        };
        if settings.hardcore() {
            if let Err(e) = session.set_hardcore(true) {
                session.say(t!("Hardcore mode is off"), &e);
            }
        }
        Some(session)
    }

    pub fn say(&mut self, title: &str, about: &str) {
        self.overlay.push(Popup { title: title.into(), about: about.into(), ..Default::default() });
    }

    /// Takes over what was changed in the settings.
    pub fn follow(&mut self, settings: &Settings) {
        self.indicators = settings.achievement_indicators();
        if !self.indicators {
            self.overlay.clear_indicators();
        }
        let wanted = settings.hardcore();
        if std::mem::replace(&mut self.wanted_hardcore, wanted) != wanted {
            if let Err(e) = self.set_hardcore(settings.hardcore()) {
                self.say(t!("Hardcore mode is off"), &e);
            }
        }
    }

    fn set_hardcore(&mut self, on: bool) -> Result<(), String> {
        if on {
            let options: Vec<(String, String)> = {
                let s = state();
                s.option_list.iter().map(|o| (o.key.clone(), s.option_value(&o.key))).collect()
            };
            if let Some((key, _)) = options.iter().find(|(key, value)| !self.permits(key, value)) {
                let name = state().option_list.iter().find(|o| o.key == *key).map_or(key.clone(), |o| o.name.clone());
                return Err(t!("Core option not allowed: {name}", name));
            }
        }
        unsafe { rc_client_set_hardcore_enabled(self.client.raw, on as c_int) };
        self.take_news();
        Ok(())
    }

    /// May this core option be set to this in hardcore mode?
    fn permits(&self, key: &str, value: &str) -> bool {
        permits(&self.core, self.console, key, value)
    }

    pub fn allows(&self, key: &str, value: &str) -> bool {
        !self.is_hardcore() || self.permits(key, value)
    }

    pub fn is_hardcore(&self) -> bool {
        !matches!(self.status, Status::Nothing | Status::Failed(_)) && unsafe { rc_client_get_hardcore_enabled(self.client.raw) != 0 }
    }

    /// Err: not now
    pub fn may_load_state(&mut self) -> Result<(), String> {
        match self.status {
            Status::Ready if self.is_hardcore() => Err(t!("Load State is disabled in hardcore mode.").into()),
            // Nothing counts yet. What follows must not count as hardcore.
            _ if self.is_hardcore() => {
                self.set_hardcore(false)?;
                self.say(t!("Hardcore mode is off"), t!("A state was loaded"));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// To be called after each frame, or instead of one with `frame` unset
    pub fn go_on(&mut self, frame: bool) {
        let maps = state().memory_maps.1;
        if maps != self.maps {
            self.maps = maps;
            self.forget_memory();
        }
        self.client.go_on(frame);
        if !matches!(self.status, Status::Ready | Status::Nothing | Status::Failed(_)) {
            self.connect();
        }
        self.take_news();
    }

    /// The core may have it somewhere else now.
    fn forget_memory(&self) {
        self.client.shared.regions.borrow_mut().take();
    }

    fn connect(&mut self) {
        if self.retry.is_some_and(|r| r <= Instant::now()) {
            self.retry = None;
            self.status = if self.signed_in { Status::Loading } else { Status::Connecting(None) };
            if self.signed_in { self.load() } else { self.client.sign_in(&self.account) }
        }
        if let Some(result) = self.client.shared.login.take() {
            match result {
                Ok(()) => {
                    self.signed_in = true;
                    self.status = Status::Loading;
                    self.load();
                }
                Err(e) => self.stumble(e),
            }
        }
        if let Ok(hash) = self.hashing.try_recv() {
            match hash {
                Some(hash) => {
                    self.hash = Some(hash);
                    self.load();
                }
                None => self.status = Status::Nothing,
            }
        }
        if let Some(result) = self.client.shared.load.take() {
            match result {
                Ok(()) => self.loaded(),
                Err(e) if e.is_unknown_game() => self.status = Status::Nothing,
                Err(e) => self.stumble(e),
            }
        }
    }

    fn load(&self) {
        if let Some(hash) = self.hash.as_ref().filter(|_| self.signed_in) {
            self.client.load(hash);
        }
    }

    fn stumble(&mut self, problem: Problem) {
        let told = matches!(&self.status, Status::Connecting(Some(_)));
        if problem.is_final() {
            self.status = Status::Failed(problem.explain());
        } else {
            self.retry = Some(Instant::now() + RETRY);
            self.status = Status::Connecting(Some(problem.explain()));
        }
        if !told {
            eprintln!("rfe: {}", problem.explain());
            self.say(t!("Achievements unavailable"), &problem.explain());
        }
    }

    fn loaded(&mut self) {
        let (console, badge) = unsafe {
            let game = rc_client_get_game_info(self.client.raw).as_ref();
            game.map_or((self.console, String::new()), |g| (g.console_id, text(g.badge_url)))
        };
        if unsafe { rc_libretro_is_system_allowed(c(&self.core).as_ptr(), console) } == 0 {
            unsafe { rc_client_unload_game(self.client.raw) };
            self.status = Status::Failed(t!("{core} does not support achievements for this system.", core = self.core));
            return;
        }
        let listing = self.client.listing();
        if listing.achievements.is_empty() && listing.leaderboards.is_empty() {
            self.status = Status::Nothing;
            return;
        }
        self.status = Status::Ready;
        let (done, all) = listing.counts();
        let mut about = t!("{done} of {all} achievements unlocked", done, all);
        if listing.hardcore {
            about += &format!(" · {}", t!("Hardcore mode"));
        }
        self.overlay.push(Popup { badge, title: listing.title, about, ..Default::default() });
        let unsupported = listing.achievements.iter().filter(|a| a.unsupported).count();
        if unsupported > 0 {
            self.say(t!("Not all achievements work"), &tn!("{n} is not supported by this core", "{n} are not supported by this core", unsupported));
        }
    }

    fn take_news(&mut self) {
        for news in self.client.shared.news.take() {
            let mut popup = Popup::default();
            match news {
                News::Unlocked { title, about, badge, points } => {
                    self.chime = true;
                    let head = match points {
                        0 => t!("Achievement unlocked").to_string(),
                        _ => format!("{} · {}", t!("Achievement unlocked"), tn!("{n} point", "{n} points", points as usize)),
                    };
                    popup = Popup { head, badge, title, about, gold: true };
                }
                News::Complete => {
                    self.chime = true;
                    let listing = self.client.listing();
                    let badge = unsafe { rc_client_get_game_info(self.client.raw).as_ref().map_or(String::new(), |g| text(g.badge_url)) };
                    let head = if listing.hardcore { t!("Game mastered") } else { t!("Game completed") };
                    popup = Popup { head: head.into(), badge, title: listing.title, about: tn!("All {n} achievement unlocked", "All {n} achievements unlocked", listing.achievements.len()), gold: true };
                }
                News::Challenge(id, badge) if self.indicators || badge.is_none() => self.overlay.challenge(id, badge),
                News::Progress(what) if self.indicators || what.is_none() => self.overlay.progress(what),
                News::Tracker(id, value) if self.indicators || value.is_none() => self.overlay.tracker(id, value),
                News::Attempt { title, about } if self.indicators => popup = Popup { head: t!("Leaderboard attempt started").into(), title, about, ..Default::default() },
                News::AttemptFailed(title) if self.indicators => popup = Popup { head: t!("Leaderboard attempt failed").into(), title, ..Default::default() },
                News::Submitted { title, score } => popup = Popup { head: t!("Submitted to leaderboard").into(), title, about: score, ..Default::default() },
                News::Ranked { score, best, rank, of } => popup = Popup { title: t!("Rank {rank} of {all}", rank, all = of), about: t!("Score: {score}, best: {best}", score, best), ..Default::default() },
                News::Reset => self.reset = true,
                News::Refused(error) => popup = Popup { title: t!("RetroAchievements error").into(), about: error, ..Default::default() },
                News::Offline => popup = Popup { title: t!("Connection lost").into(), about: t!("Unlocks are sent when it is back").into(), ..Default::default() },
                News::Online => popup = Popup { title: t!("Connection restored").into(), about: t!("All unlocks sent").into(), ..Default::default() },
                _ => {}
            }
            if !popup.title.is_empty() {
                self.overlay.push(popup);
            }
        }
    }

    /// Hardcore mode was turned on, for which the game has to start anew.
    pub fn wants_reset(&mut self) -> bool {
        std::mem::take(&mut self.reset)
    }

    pub fn wants_chime(&mut self) -> bool {
        std::mem::take(&mut self.chime)
    }

    /// The console was reset.
    pub fn was_reset(&mut self) {
        self.reset = false;
        self.forget_memory();
        unsafe { rc_client_reset(self.client.raw) };
    }

    /// In hardcore mode the game must not be stopped again and again. Only to be asked when it is to pause
    pub fn can_pause(&self) -> bool {
        unsafe { rc_client_can_pause(self.client.raw, std::ptr::null_mut()) != 0 }
    }

    /// What counts for achievements, to go with a saved state. Empty: nothing does.
    pub fn progress(&self) -> Vec<u8> {
        unsafe {
            let mut data = vec![0; rc_client_progress_size(self.client.raw)];
            if data.is_empty() || rc_client_serialize_progress_sized(self.client.raw, data.as_mut_ptr(), data.len()) != 0 { Vec::new() } else { data }
        }
    }

    /// A state was loaded, with this beside it.
    pub fn set_progress(&mut self, data: Option<Vec<u8>>) {
        self.forget_memory();
        let data = data.unwrap_or_default();
        // Without, all counts from the beginning.
        let start = if data.is_empty() { std::ptr::null() } else { data.as_ptr() };
        if unsafe { rc_client_deserialize_progress_sized(self.client.raw, start, data.len()) } != 0 {
            eprintln!("rfe: this state's achievement progress is not usable");
        }
    }

    pub fn listing(&self) -> Listing {
        self.client.listing()
    }

    pub fn counts(&self) -> (u32, u32) {
        let mut s = rc_client_user_game_summary_t::default();
        unsafe { rc_client_get_user_game_summary(self.client.raw, &mut s) };
        (s.num_unlocked_achievements, s.num_core_achievements)
    }

    pub fn show_fps(&mut self, speed: Option<Speed>) {
        self.overlay.fps(speed);
    }

    pub fn layers(&mut self, size: (u32, u32), beside: u32) -> Vec<Layer> {
        self.overlay.layers(size, beside)
    }

    /// The game is left. What was unlocked last may still be on its way.
    pub fn finish(self) {
        let end = Instant::now() + LAST_WORDS;
        // One that failed waits for its next try, and only the list tells.
        let waits = || self.client.shared.unlocks.get() > 0 || self.client.listing().achievements.iter().any(|a| a.unsent);
        while waits() && Instant::now() < end {
            self.client.go_on(false);
            std::thread::sleep(Duration::from_millis(10));
        }
        if waits() {
            eprintln!("rfe: RetroAchievements did not answer; the last unlocks may be lost");
        }
    }
}
