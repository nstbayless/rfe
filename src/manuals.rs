//! Game manuals: those that the user has, and those from ScreenScraper (screenscraper.fr), through its API: https://www.screenscraper.fr/webapi2.php.
//! It limits how much is asked for in a day, so nothing here happens unless the user wants it, and nothing twice.
use crate::cores::{agent, receive, write_atomic, Dirs, Progress};
use crate::hacks;
use crate::remote::{Address, Failure, Server};
use gamechecker::readers;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};

/// It can take half a minute to answer.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(90);

const SITE: &str = "https://api.screenscraper.fr";

/// Another one can stand in for it, for trying this out.
fn site() -> String {
    std::env::var("RFE_SCREENSCRAPER").ok().filter(|_| cfg!(feature = "fake-pads")).unwrap_or(SITE.into())
}

/// Its number for a system
fn system_id(system: &str, rom: &Path) -> Option<u32> {
    let ext = rom.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    Some(match (system, ext.as_str()) {
        ("megadrive", _) => 1,
        ("sms", _) => 2,
        ("nes", _) => 3,
        ("snes", _) => 4,
        ("gb", "gbc") => 10,
        ("gb", _) => 9,
        ("vb", _) => 11,
        ("gba", _) => 12,
        ("gc", _) => 13,
        ("n64", _) => 14,
        ("nds", _) => 15,
        ("wii", _) => 16,
        ("3ds", _) => 17,
        ("32x", _) => 19,
        ("segacd", _) => 20,
        ("gg", _) => 21,
        ("saturn", _) => 22,
        ("dreamcast", _) => 23,
        ("ngp", "ngc") => 82,
        ("ngp", _) => 25,
        ("a2600", _) => 26,
        ("jaguar", _) => 27,
        ("lynx", _) => 28,
        ("3do", _) => 29,
        ("pce", "sgx") => 105,
        ("pce", "cue" | "chd" | "ccd" | "iso" | "m3u") => 114,
        ("pce", _) => 31,
        ("xbox", _) => 32,
        ("a7800", _) => 41,
        ("ws", "wsc") => 46,
        ("ws", _) => 45,
        ("psx", _) => 57,
        ("ps2", _) => 58,
        ("psp", _) => 61,
        ("arcade", _) => 75,
        ("fds", _) => 106,
        ("sg1000", _) => 109,
        ("pokemini", _) => 211,
        _ => return None,
    })
}

/// Does the site have the system?
pub fn has_system(system: &str) -> bool {
    system_id(system, Path::new("")).is_some()
}

/// A PDF file of a game's
#[derive(Clone, Debug, PartialEq)]
pub struct Manual {
    /// Its name, after those of the folders that it is in
    pub id: String,
    /// None: only on the server
    pub file: Option<PathBuf>,
    /// Its path there, and its size
    pub far: Option<(String, u64)>,
}

fn is_pdf(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|n| n.1.eq_ignore_ascii_case("pdf"))
}

/// The game's own folder for them. Its name is as that for hacks.
pub fn folder(dirs: &Dirs, rom: &Path) -> PathBuf {
    let base = hacks::base_of(rom);
    dirs.manuals.join(if base.is_empty() { "()" } else { &base })
}

fn collect(folder: &Path, before: &str, depth: usize, all: &mut Vec<Manual>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, id) = (entry.path(), format!("{before}/{}", entry.file_name().to_string_lossy()));
        if all.len() >= hacks::MOST || !hacks::is_plain(&id) {
            continue;
        }
        if path.is_dir() {
            if depth > 1 {
                collect(&path, &id, depth - 1, all);
            }
        } else if is_pdf(&id) && !all.iter().any(|m| m.id == id) {
            all.push(Manual { id, file: Some(path), far: None });
        }
    }
}

/// All of a game's: those next to it with its name, and those in folders with its name there and among the user's
/// data. `there`: those on its server, see `there`
pub fn all(dirs: &Dirs, rom: &Path, there: &[(String, String, u64)]) -> Vec<Manual> {
    let game = hacks::base_of(rom);
    let near = rom.parent().filter(|_| !crate::remote::is_remote(rom)).map(Path::to_path_buf);
    let mut all: Vec<Manual> = Vec::new();
    for place in near.into_iter().chain([dirs.manuals.clone()]) {
        for entry in std::fs::read_dir(&place).into_iter().flatten().flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if is_pdf(&id) && hacks::is_for(&id, &game) && entry.path().is_file() && !all.iter().any(|m| m.id == id) {
                all.push(Manual { id, file: Some(entry.path()), far: None });
            }
        }
        for (name, folder) in hacks::folders_in(&place, &game) {
            collect(&folder, &name, hacks::DEPTH, &mut all);
        }
    }
    for (id, path, size) in there {
        if !all.iter().any(|m| m.id == *id) {
            all.push(Manual { id: id.clone(), file: None, far: Some((path.clone(), *size)) });
        }
    }
    all.sort_by_key(|m| m.id.to_lowercase());
    all
}

/// The one that is in the game itself, as those for the 3DS are. None: it has none, or is not here, or cannot be decrypted.
pub fn included(dirs: &Dirs, system: &str, rom: &Path) -> Option<Vec<u8>> {
    if system != "3ds" {
        return None;
    }
    let file = match Address::of(rom) {
        Some(address) => {
            let warm = crate::warm::Warm::new(dirs, 0);
            Some(warm.place(&address)).filter(|_| warm.is_here(rom))?
        }
        None => rom.to_path_buf(),
    };
    crate::unlock::Unlocked::manual(&file, || crate::unlock::Keys::find(dirs))
}

/// Makes a PDF file of it, which is kept with what can be made again.
pub fn convert(dirs: &Dirs, manual: &[u8], language: &str) -> Result<PathBuf, String> {
    use sha1::{Digest, Sha1};
    let sum: String = Sha1::digest(manual).iter().take(8).map(|b| format!("{b:02x}")).collect();
    let file = dirs.cache.join("manuals").join(format!("{sum}-{}.pdf", language.replace('/', "")));
    if !file.is_file() {
        store(&file, &crate::leaflet::to_pdf(manual, language)?)?;
    }
    Ok(file)
}

/// Those on the game's server: what they are called, their paths there and their sizes
pub fn there(server: &mut dyn Server, address: &Address) -> Result<Vec<(String, String, u64)>, Failure> {
    hacks::far(server, address, &is_pdf, &is_pdf)
}

/// Copies one from its server to the user's own, and returns where it is.
pub fn bring(server: &mut dyn Server, dirs: &Dirs, manual: &Manual, progress: &Progress) -> Result<PathBuf, String> {
    let Some((far, size)) = manual.far.as_ref().filter(|_| hacks::is_plain(&manual.id)) else { return Err(t!("not found").into()) };
    progress.total.store(*size, Relaxed);
    let mut data = Vec::new();
    server.read(far, 0, u64::MAX, &mut |b| {
        data.extend_from_slice(b);
        progress.done.store(data.len() as u64, Relaxed);
        data.len() < 1 << 30 && !progress.cancel.load(Relaxed)
    }).map_err(|e| format!("{}: {e}", manual.id))?;
    if progress.cancel.load(Relaxed) {
        return Err(t!("cancelled").into());
    }
    if (data.len() as u64) < *size {
        return Err(t!("{name}: incomplete", name = manual.id));
    }
    let file = dirs.manuals.join(&manual.id);
    store(&file, &data).map(|()| file)
}

fn store(file: &Path, data: &[u8]) -> Result<(), String> {
    file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| write_atomic(file, data)).map_err(|e| format!("{}: {e}", file.display()))
}

/// Where one from ScreenScraper goes
pub fn dest(dirs: &Dirs, rom: &Path) -> PathBuf {
    let mut name = rom.file_stem().unwrap_or_default().to_owned();
    name.push(".pdf");
    folder(dirs, rom).join(name)
}

/// The site's short names of regions, and what they are called here
const REGIONS: [(&str, &str); 18] = [
    ("USA", "us"), ("World", "wor"), ("Europe", "eu"), ("United Kingdom", "uk"), ("Australia", "au"), ("Japan", "jp"), ("Germany", "de"), ("France", "fr"), ("Spain", "sp"),
    ("Italy", "it"), ("Korea", "kr"), ("Brazil", "br"), ("Netherlands", "nl"), ("Canada", "ca"), ("Portugal", "pt"), ("Asia", "asi"), ("China", "cn"), ("Taiwan", "tw"),
];

/// The best first
fn regions(release: &str) -> Vec<&'static str> {
    let mut all: Vec<&str> = REGIONS.iter().filter(|k| release.split(", ").any(|r| r == k.0)).map(|k| k.1).collect();
    all.extend(["us", "wor", "eu", "uk", "jp"]);
    all
}

impl Offer {
    /// Tells it from the others that a game has. Not the link: the key is in it.
    pub fn id(&self) -> String {
        format!("{}/{}", self.region, self.sha1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub region: String,
    link: String,
    sha1: String,
}

/// A game that the site has manuals for, those that suit the release best first
#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    pub title: String,
    /// It was found by the ROM itself.
    pub exact: bool,
    pub offers: Vec<Offer>,
    id: String,
}

fn text(v: &Value) -> String {
    v.as_str().map(|s| s.trim().to_string()).or(v.as_u64().map(|n| n.to_string())).unwrap_or_default()
}

/// `game`: what the site says about it. None: it is none, or has no manual.
fn game(game: &Value, release: &str, exact: bool) -> Option<Game> {
    let wanted = regions(release);
    let rank = |region: &str| wanted.iter().position(|r| *r == region).unwrap_or(wanted.len());
    let mut all: Vec<(usize, Offer)> = Vec::new();
    for m in game["medias"].as_array()?.iter().filter(|m| m["type"] == "manuel") {
        let (region, link, sha1) = (text(&m["region"]), text(&m["url"]), text(&m["sha1"]).to_lowercase());
        // One file may be there for several regions, or twice.
        if !link.is_empty() && !all.iter().any(|a| a.1.link == link || a.1.region == region && a.1.sha1 == sha1) {
            let name = REGIONS.iter().find(|r| r.1 == region).map_or(region.to_uppercase(), |r| r.0.into());
            all.push((rank(&region), Offer { region, link, sha1 }));
            all.last_mut().expect("just added").1.region = name;
        }
    }
    all.sort_by_key(|a| a.0);
    let names = game["noms"].as_array().into_iter().flatten();
    let title = names.map(|n| (rank(&text(&n["region"])), text(&n["text"]))).filter(|n| !n.1.is_empty()).min_by_key(|n| n.0)?.1;
    Some(Game { title: title.replace(" : ", ": "), exact, offers: all.into_iter().map(|a| a.1).collect(), id: text(&game["id"]) }).filter(|g| !g.offers.is_empty())
}

/// Only what tells titles apart
fn plain(title: &str) -> String {
    title.to_lowercase().replace(", the", "").replace("the ", "").chars().filter(|c| c.is_alphanumeric()).collect()
}

/// What to look for, one after the other. The site finds only titles that have it in them as it is, and none
/// if there are other characters between the words.
fn names(title: &str) -> Vec<String> {
    let title = title.replace(", The", "").replace(", A", "");
    let mut all = vec![title.clone()];
    if let Some((first, second)) = title.split_once(" - ").or(title.split_once(": ")) {
        // The longer one says more.
        let (long, short) = if second.len() >= first.len() { (second, first) } else { (first, second) };
        all.extend([long.to_string(), short.to_string()]);
    }
    // "Super Mario Bros. 3" is not found, but "Super Mario Bros" is.
    let bare = title.trim_end_matches(|c: char| c.is_numeric() || c.is_whitespace() || c == '.');
    all.push(bare.into());
    all.retain(|t| t.chars().count() >= 3);
    let mut seen = std::collections::HashSet::new();
    all.retain(|t| seen.insert(t.clone()));
    all.truncate(3);
    all
}

/// The addresses have the key in them, and must not be in any message.
fn explain(error: ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(400) => t!("ScreenScraper: request rejected").into(),
        ureq::Error::StatusCode(401) => t!("ScreenScraper: server busy, closed to non-members").into(),
        ureq::Error::StatusCode(403) => t!("ScreenScraper: API key rejected").into(),
        ureq::Error::StatusCode(404) => t!("ScreenScraper: game not found").into(),
        ureq::Error::StatusCode(423) => t!("ScreenScraper: API offline").into(),
        ureq::Error::StatusCode(426) => t!("ScreenScraper: API key blocked").into(),
        ureq::Error::StatusCode(429) => t!("ScreenScraper: rate limit reached. Try again in a minute.").into(),
        ureq::Error::StatusCode(430 | 431) => t!("ScreenScraper: daily quota reached").into(),
        ureq::Error::StatusCode(n) => format!("ScreenScraper: HTTP {n}"),
        ureq::Error::Io(e) => format!("ScreenScraper: {e}"),
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Timeout(_) => t!("ScreenScraper: no connection").into(),
        _ => t!("ScreenScraper: request failed").into(),
    }
}

/// Only the site itself gets to see the key.
fn is_theirs(link: &str) -> bool {
    let host = link.strip_prefix("https://").map(|l| l.split(['/', '?', '#']).next().unwrap_or_default());
    host.is_some_and(|h| h == "screenscraper.fr" || h.ends_with(".screenscraper.fr") && !h.contains(['@', ':'])) || link.starts_with(&format!("{}/", site()))
}

/// What a game is looked up by
#[derive(Clone, Debug, Default)]
pub struct Wanted {
    pub system: String,
    pub rom: PathBuf,
    /// Where it is on this machine, if it is
    pub file: Option<PathBuf>,
    pub release: String,
}

/// Larger ones are not read for this.
const LARGEST: u64 = 256 << 20;

/// The SHA-1 and size of a ROM. The site wants both with every lookup of one.
fn identify(system: &str, file: &Path) -> Option<(String, u64)> {
    use sha1::{Digest, Sha1};
    let ext = readers::ext_of(&file.to_string_lossy());
    // A sheet says nothing about its disc.
    if matches!(ext.as_str(), "cue" | "m3u" | "gdi" | "ccd") || file.metadata().ok()?.len() > LARGEST {
        return None;
    }
    let data = if matches!(ext.as_str(), "zip" | "7z") {
        let all = readers::archive_entries(file)?;
        let [one] = all.as_slice() else { return None };
        if one.size > LARGEST {
            return None;
        }
        let mut data = Vec::new();
        one.stream(&mut |b| data.extend_from_slice(b)).ok()?;
        data
    } else {
        std::fs::read(file).ok()?
    };
    // What a copier has put before it
    let rom = if system == "snes" && data.len() % 1024 == 512 { &data[512..] } else { &data[..] };
    Some((Sha1::digest(rom).iter().map(|b| format!("{b:02x}")).collect(), rom.len() as u64))
}

/// None: there is nothing.
fn ask(what: &str, key: &str, query: &[(&str, String)]) -> Result<Option<Value>, String> {
    let (id, password) = key.trim().split_once(':').ok_or(t!("ScreenScraper: invalid API key. Format: id:password"))?;
    let mut request = agent().get(format!("{}/api2/{what}.php", site()))
        .query("devid", id).query("devpassword", password).query("softname", concat!("rfe-", env!("CARGO_PKG_VERSION"))).query("output", "json");
    for (name, value) in query {
        request = request.query(name, value);
    }
    let answer = match request.config().timeout_recv_response(Some(PATIENCE)).build().call() {
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        answer => receive(answer.map_err(explain)?, &Progress::default(), 32 << 20)?,
    };
    serde_json::from_slice(&answer).map(Some).map_err(|_| t!("ScreenScraper: invalid response").into())
}

/// One that is downloaded. It goes on in the background if the user does not want to wait, for as long as this process runs.
pub struct Coming {
    pub name: String,
    pub rom: PathBuf,
    /// Tells it from others
    id: String,
    pub progress: Progress,
    /// The user waits for it.
    pub watched: AtomicBool,
    end: Mutex<Option<Result<(), String>>>,
}

static COMING: Mutex<Vec<Arc<Coming>>> = Mutex::new(Vec::new());

fn all_coming() -> MutexGuard<'static, Vec<Arc<Coming>>> {
    COMING.lock().unwrap_or_else(|e| e.into_inner())
}

/// That one if it is coming already. The user waits for it from now on.
pub fn rejoin(rom: &Path, id: &str) -> Option<Arc<Coming>> {
    let found = all_coming().iter().find(|c| c.rom == rom && c.id == id && !c.progress.cancel.load(Relaxed)).cloned();
    found.inspect(|c| c.watched.store(true, Relaxed))
}

pub fn start(rom: &Path, id: &str, name: &str, job: impl FnOnce(&Progress) -> Result<(), String> + Send + 'static) -> Arc<Coming> {
    let coming = Arc::new(Coming { name: name.into(), rom: rom.into(), id: id.into(), progress: Progress::default(), watched: true.into(), end: Mutex::new(None) });
    all_coming().push(coming.clone());
    let its = coming.clone();
    std::thread::spawn(move || {
        // Whoever waits must hear of the end, whatever it is.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&its.progress))).unwrap_or_else(|_| Err(t!("download failed").into()));
        *its.end.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    });
    coming
}

/// Those that are not over
pub fn coming() -> Vec<Arc<Coming>> {
    all_coming().iter().filter(|c| !c.is_over() && !c.progress.cancel.load(Relaxed)).cloned().collect()
}

/// Those in the background that are over since the last time, and how that went
pub fn news() -> Vec<(String, Result<(), String>)> {
    let mut news = Vec::new();
    all_coming().retain(|c| {
        if c.progress.cancel.load(Relaxed) {
            return false;
        }
        if c.watched.load(Relaxed) {
            return true;
        }
        let end = c.end.lock().unwrap_or_else(|e| e.into_inner()).take();
        let is_over = end.is_some();
        news.extend(end.map(|e| (c.name.clone(), e)));
        !is_over
    });
    news
}

impl Coming {
    pub fn is_over(&self) -> bool {
        self.end.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// For who has waited: how it went, once it is over
    pub fn end(&self) -> Option<Result<(), String>> {
        let end = self.end.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        all_coming().retain(|c| !std::ptr::eq(&**c, self));
        Some(end)
    }

    pub fn cancel(&self) {
        self.progress.cancel.store(true, Relaxed);
        all_coming().retain(|c| !std::ptr::eq(&**c, self));
    }

    pub fn part(&self) -> f64 {
        let (done, total) = (self.progress.done.load(Relaxed), self.progress.total.load(Relaxed));
        if total > 0 { done as f64 / total as f64 } else { 0.0 }
    }
}

/// The game with this ROM, then those with a similar name. `key`: the developer's id and password, with a colon between them
pub fn search(key: &str, wanted: &Wanted, progress: &Progress) -> Result<Vec<Game>, String> {
    let system = system_id(&wanted.system, &wanted.rom).ok_or(t!("ScreenScraper: system not supported"))?.to_string();
    let mut all: Vec<Game> = Vec::new();
    if let Some((sha1, size)) = wanted.file.as_ref().and_then(|f| identify(&wanted.system, f)) {
        let name = wanted.rom.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let answer = ask("jeuInfos", key, &[("systemeid", system.clone()), ("romtype", "rom".into()), ("romnom", name), ("romtaille", size.to_string()), ("sha1", sha1)])?;
        all.extend(answer.and_then(|a| game(&a["response"]["jeu"], &wanted.release, true)));
    }
    let base = crate::lockon::spoken(&hacks::base_of(&wanted.rom));
    for name in names(&base) {
        if progress.cancel.load(Relaxed) {
            return Err(t!("cancelled").into());
        }
        let answer = ask("jeuRecherche", key, &[("systemeid", system.clone()), ("recherche", name)])?.unwrap_or_default();
        let mut found: Vec<Game> = answer["response"]["jeux"].as_array().into_iter().flatten().filter_map(|g| game(g, &wanted.release, false)).collect();
        found.retain(|g| !all.iter().any(|a| a.id == g.id));
        // The site's order, but the same title first
        found.sort_by_key(|g| plain(&g.title) != plain(&base));
        all.extend(found);
        // Once there is something, it is not asked again.
        if !all.is_empty() {
            break;
        }
    }
    if all.is_empty() { Err(t!("ScreenScraper: no manual for this game").into()) } else { Ok(all) }
}

pub fn download(manual: &Offer, dest: &Path, progress: &Progress) -> Result<(), String> {
    if !is_theirs(&manual.link) {
        return Err(t!("ScreenScraper: unexpected download address").into());
    }
    let pdf = receive(agent().get(&manual.link).config().timeout_recv_response(Some(PATIENCE)).build().call().map_err(explain)?, progress, 1 << 30)?;
    check(&pdf, &manual.sha1)?;
    if progress.cancel.load(Relaxed) {
        return Err(t!("cancelled").into());
    }
    store(dest, &pdf)
}

fn check(pdf: &[u8], sha1: &str) -> Result<(), String> {
    use sha1::{Digest, Sha1};
    if pdf.starts_with(b"NOMEDIA") {
        return Err(t!("ScreenScraper: no manual for this game").into());
    }
    // There may be something before its header.
    if !pdf[..pdf.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
        return Err(t!("ScreenScraper: not a PDF file").into());
    }
    let sum: String = Sha1::digest(pdf).iter().map(|b| format!("{b:02x}")).collect();
    if !sha1.is_empty() && sha1 != sum { Err(t!("ScreenScraper: checksum mismatch").into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_the_background() {
        let rom = Path::new("/roms/in the background.sfc");
        let wait = |c: &Coming| while !c.is_over() { std::thread::sleep(std::time::Duration::from_millis(1)) };
        let ours = |n: Vec<(String, Result<(), String>)>| n.into_iter().filter(|n| n.0.starts_with("bg")).collect::<Vec<_>>();
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let one = start(rom, "1", "bg one", move |_| gate.recv().map_err(|e| e.to_string()));
        assert!(rejoin(rom, "1").is_some() && rejoin(rom, "2").is_none() && coming().iter().any(|c| c.name == "bg one"));
        // Who waits for it hears of it, and nobody else.
        go.send(()).unwrap();
        wait(&one);
        assert!(ours(news()).is_empty());
        assert_eq!((one.end(), rejoin(rom, "1").is_none()), (Some(Ok(())), true));
        // In the background it is news, once; also if it fails altogether.
        let two = start(rom, "2", "bg two", |_| Err("no".into()));
        two.watched.store(false, Relaxed);
        wait(&two);
        assert_eq!(ours(news()), [("bg two".to_string(), Err("no".to_string()))]);
        assert!(ours(news()).is_empty());
        // One that is cancelled is not spoken of.
        let three = start(rom, "3", "bg three", |p| { while !p.cancel.load(Relaxed) { std::thread::yield_now() } Err("cancelled".into()) });
        three.watched.store(false, Relaxed);
        three.cancel();
        wait(&three);
        assert!(ours(news()).is_empty() && rejoin(rom, "3").is_none());
    }

    #[test]
    fn choosing_a_manual() {
        let media = |kind: &str, region: &str| serde_json::json!({ "type": kind, "region": region, "url": format!("{kind}-{region}"), "sha1": "AB" });
        let mut about = serde_json::json!({ "id": "7", "noms": [{ "region": "ss", "text": "Game The" }, { "region": "us", "text": "The Game : Two" }, { "region": "jp", "text": "Gemu" }],
            "medias": [media("box-2D", "us"), media("manuel", "xx"), media("manuel", "jp"), media("manuel", "eu"), media("manuel", "us"), media("manuel", "us")] });
        let of = |release| game(&about, release, true).map(|g| (g.title, g.offers.into_iter().map(|o| o.region).collect::<Vec<_>>().join(" "))).unwrap();
        assert_eq!(of("Japan, USA"), ("The Game: Two".into(), "USA Japan Europe XX".into()));
        assert_eq!((of("Europe").1.as_str(), of("Japan")), ("Europe USA Japan XX", ("Gemu".into(), "Japan USA Europe XX".into())));
        assert_eq!(game(&about, "", false).unwrap().offers[0], Offer { region: "USA".into(), link: "manuel-us".into(), sha1: "ab".into() });
        about["medias"] = serde_json::json!([media("box-2D", "us")]);
        assert_eq!((game(&about, "", true), game(&serde_json::json!({}), "", true)), (None, None));
    }

    #[test]
    fn what_is_looked_for() {
        assert_eq!(names("Legend of Zelda, The - A Link to the Past"), ["Legend of Zelda - A Link to the Past", "A Link to the Past", "Legend of Zelda"]);
        assert_eq!(names("Super Mario Bros. 3"), ["Super Mario Bros. 3", "Super Mario Bros"]);
        assert_eq!((names("Tetris"), names("1942"), names("F1")), (vec!["Tetris".to_string()], vec!["1942".to_string()], vec![]));
        assert!(plain("Legend of Zelda, The - A Link to the Past") == plain("The Legend of Zelda: A Link to the Past") && plain("A 2") != plain("A 3"));
    }

    #[test]
    fn identifying() {
        let root = std::env::temp_dir().join(format!("rfe-identify-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let sum = |system: &str, name: &str, data: &[u8]| {
            std::fs::write(root.join(name), data).unwrap();
            identify(system, &root.join(name))
        };
        let plain = sum("snes", "a.sfc", &[7; 2048]).unwrap();
        assert_eq!((plain.1, plain.0.len()), (2048, 40));
        let headed: Vec<u8> = [vec![0; 512], vec![7; 2048]].concat();
        assert!(sum("snes", "b.smc", &headed) == Some(plain.clone()) && sum("nes", "b.nes", &headed) != Some(plain));
        assert!(sum("psx", "a.cue", b"FILE").is_none() && identify("nes", &root.join("none.nes")).is_none() && sum("nes", "a.zip", b"no").is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn trusting() {
        assert!(is_theirs("https://neoclone.screenscraper.fr/api2/x") && is_theirs("https://screenscraper.fr/x"));
        assert!(!is_theirs("http://www.screenscraper.fr/x") && !is_theirs("https://screenscraper.fr.example.org/x") && !is_theirs("https://notscreenscraper.fr/x") && !is_theirs("https://a:b@www.screenscraper.fr/x"));
        assert!(check(b"%PDF-1.4", "").is_ok() && check(b"%PDF-1.4", "00").is_err() && check(b"NOMEDIA", "").is_err() && check(b"<html>", "").is_err());
        let e = explain(ureq::Error::BadUri("https://x/?devpassword=hush".into()));
        assert!(!e.contains("hush"));
    }

    #[test]
    fn finding() {
        let root = std::env::temp_dir().join(format!("rfe-manuals-{}", std::process::id()));
        let p = |n: &str| root.join(n);
        let dirs = Dirs {
            cores: p("c"), system: p("s"), saves: p("sa"), secrets: p("se"), layouts: p("l"), mappings: p("m"), settings: p("set"),
            states: p("st"), shaders: p("sh"), cache: p("cache"), kept: p("kept"), hacks: p("hacks"), manuals: p("manuals"),
        };
        for name in ["games/Game (USA).sfc", "games/Game.pdf", "games/Game (Japan).PDF", "games/Game 2.pdf", "games/Game/hack.pdf", "games/Game/hack.ips", "manuals/Game/a/more.pdf", "manuals/Other/x.pdf"] {
            std::fs::create_dir_all(p(name).parent().unwrap()).unwrap();
            std::fs::write(p(name), "%PDF-").unwrap();
        }
        let ids = |rom: &Path, there: &[(String, String, u64)]| all(&dirs, rom, there).into_iter().map(|m| m.id).collect::<Vec<_>>();
        let rom = p("games/Game (USA).sfc");
        assert_eq!(ids(&rom, &[]), ["Game (Japan).PDF", "Game.pdf", "Game/a/more.pdf", "Game/hack.pdf"]);
        assert_eq!((folder(&dirs, &rom), dest(&dirs, &rom)), (p("manuals/Game"), p("manuals/Game/Game (USA).pdf")));
        // From a server
        let address = Address::parse(&format!("file://{}", rom.display())).unwrap().0;
        let mut server = crate::remote::connect(&address, &crate::secrets::Secrets { path: p("se") }, &crate::settings::Settings::new(p("set")), None).ok().unwrap();
        let found = there(&mut *server, &address).unwrap();
        let far = all(&dirs, &address.to_path(), &found);
        assert_eq!(far.iter().map(|m| (m.id.as_str(), m.file.is_some())).collect::<Vec<_>>(), [("Game (Japan).PDF", false), ("Game.pdf", false), ("Game/a/more.pdf", true), ("Game/hack.pdf", false)]);
        assert_eq!(bring(&mut *server, &dirs, &far[3], &Progress::default()), Ok(p("manuals/Game/hack.pdf")));
        assert!(all(&dirs, &address.to_path(), &found)[3].file.is_some() && p("games/Game/hack.pdf").is_file());
        let stop = Progress::default();
        stop.cancel.store(true, Relaxed);
        assert!(bring(&mut *server, &dirs, &far[1], &stop).is_err() && !p("manuals/Game.pdf").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn systems() {
        let id = |s, f| system_id(s, Path::new(f));
        assert_eq!([id("snes", "a.sfc"), id("gb", "a.GBC"), id("gb", "a.gb"), id("pce", "a.cue"), id("pce", "a.pce"), id("?", "a")], [Some(4), Some(10), Some(9), Some(114), Some(31), None]);
    }
}
