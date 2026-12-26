//! Game manuals: those that the user has, and those from ScreenScraper (screenscraper.fr), through its API: https://www.screenscraper.fr/webapi2.php.
//! It limits how much is asked for in a day, so nothing here happens unless the user wants it, and nothing twice.
use crate::cores::{agent, receive, write_atomic, Dirs, Progress};
use crate::hacks;
use crate::remote::{Address, Failure, Server};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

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

/// The site's short names of regions, the best first
fn regions(release: &str) -> Vec<&'static str> {
    let known = [("USA", "us"), ("World", "wor"), ("Europe", "eu"), ("United Kingdom", "uk"), ("Australia", "au"), ("Japan", "jp"), ("Germany", "de"), ("France", "fr"), ("Spain", "sp"), ("Italy", "it"), ("Korea", "kr"), ("Brazil", "br")];
    let mut all: Vec<&str> = known.iter().filter(|k| release.split(", ").any(|r| r == k.0)).map(|k| k.1).collect();
    all.extend(["us", "wor", "eu", "uk", "jp"]);
    all
}

#[derive(Debug, PartialEq)]
struct Offer {
    link: String,
    sha1: String,
}

/// The manual that suits the release best, of what is known of a game
fn best(answer: &Value, release: &str) -> Option<Offer> {
    let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_string();
    let medias = answer["response"]["jeu"]["medias"].as_array()?;
    let all: Vec<&Value> = medias.iter().filter(|m| m["type"] == "manuel" && !text(&m["url"]).is_empty()).collect();
    let found = regions(release).into_iter().find_map(|r| all.iter().find(|m| m["region"] == r)).or(all.first())?;
    Some(Offer { link: text(&found["url"]), sha1: text(&found["sha1"]).to_lowercase() })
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
    /// Empty if not known
    pub sha1: String,
    pub release: String,
}

/// `key`: the developer's id and password, with a colon between them
pub fn download(key: &str, wanted: &Wanted, dest: &Path, progress: &Progress) -> Result<(), String> {
    let (id, password) = key.trim().split_once(':').ok_or(t!("ScreenScraper: invalid API key. Format: id:password"))?;
    let system = system_id(&wanted.system, &wanted.rom).ok_or(t!("ScreenScraper: system not supported"))?;
    let name = wanted.rom.file_name().unwrap_or_default().to_string_lossy();
    let mut request = agent().get(format!("{}/api2/jeuInfos.php", site()))
        .query("devid", id).query("devpassword", password).query("softname", concat!("rfe-", env!("CARGO_PKG_VERSION"))).query("output", "json")
        .query("systemeid", system.to_string()).query("romtype", "rom").query("romnom", &*name);
    if !wanted.sha1.is_empty() {
        request = request.query("sha1", &wanted.sha1);
    }
    let answer = receive(request.config().timeout_recv_response(Some(PATIENCE)).build().call().map_err(explain)?, &Progress::default(), 32 << 20)?;
    let answer: Value = serde_json::from_slice(&answer).map_err(|_| t!("ScreenScraper: invalid response"))?;
    let manual = best(&answer, &wanted.release).ok_or(t!("ScreenScraper: no manual for this game"))?;
    if progress.cancel.load(Relaxed) {
        return Err(t!("cancelled").into());
    }
    if !is_theirs(&manual.link) {
        return Err(t!("ScreenScraper: unexpected download address").into());
    }
    let pdf = receive(agent().get(&manual.link).config().timeout_recv_response(Some(PATIENCE)).build().call().map_err(explain)?, progress, 1 << 30)?;
    check(&pdf, &manual.sha1)?;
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
    fn choosing_a_manual() {
        let media = |kind: &str, region: &str| serde_json::json!({ "type": kind, "region": region, "url": format!("{kind}-{region}"), "sha1": "AB" });
        let answer = serde_json::json!({ "response": { "jeu": { "medias": [media("box-2D", "us"), media("manuel", "jp"), media("manuel", "eu"), media("manuel", "us")] } } });
        let link = |release| best(&answer, release).map(|m| m.link);
        assert_eq!([link("Japan, USA"), link("Europe"), link("Japan"), link("")], ["us", "eu", "jp", "us"].map(|r| Some(format!("manuel-{r}"))));
        assert_eq!(best(&answer, "USA").unwrap().sha1, "ab");
        let only = serde_json::json!({ "response": { "jeu": { "medias": [media("box-2D", "us"), media("manuel", "kr")] } } });
        assert_eq!(best(&only, "USA").map(|m| m.link).as_deref(), Some("manuel-kr"));
        assert_eq!(best(&serde_json::json!({ "response": { "jeu": {} } }), "USA"), None);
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
