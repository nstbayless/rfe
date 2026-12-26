//! Romhack Plaza (romhackplaza.org), through its API: https://romhackplaza.org/api. It allows 30 requests a
//! minute, 5 of them for downloads.
use crate::cores::{agent, receive, Progress};
use serde_json::Value;

const SITE: &str = "https://romhackplaza.org";

/// Another one can stand in for it, for trying this out.
fn site() -> String {
    std::env::var("RFE_PLAZA").ok().filter(|_| cfg!(feature = "fake-pads")).unwrap_or(SITE.into())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub id: u64,
    pub title: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub title: String,
    pub description: String,
    pub authors: Vec<String>,
    pub version: String,
    pub released: String,
    pub status: String,
    pub languages: Vec<String>,
    /// What it is to be applied to: file name, CRC32 and SHA-1, in small letters
    pub hashes: Vec<(String, String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub name: String,
    pub size: String,
    link: String,
}

/// What it calls a system, in small letters without spaces
fn platforms(system: &str) -> &'static [&'static str] {
    match system {
        "nes" => &["nes", "nintendoentertainmentsystem", "famicom", "nintendo"],
        "fds" => &["fds", "famicomdisksystem", "familycomputerdisksystem"],
        "gb" => &["gb", "gbc", "gameboy", "gameboycolor"],
        "gba" => &["gba", "gameboyadvance"],
        "nds" => &["nds", "ds", "nintendods"],
        "snes" => &["snes", "sfc", "supernintendo", "supernintendoentertainmentsystem", "superfamicom", "supernes"],
        "n64" => &["n64", "nintendo64"],
        "vb" => &["virtualboy"],
        "gc" => &["gamecube", "nintendogamecube", "ngc", "gcn"],
        "wii" => &["wii", "nintendowii"],
        "3ds" => &["3ds", "nintendo3ds"],
        "megadrive" => &["megadrive", "genesis", "segagenesis", "segamegadrive", "segagenesismegadrive", "genesismegadrive"],
        "segacd" => &["segacd", "megacd", "segamegacd"],
        "32x" => &["32x", "sega32x"],
        "sms" => &["mastersystem", "segamastersystem", "sms"],
        "gg" => &["gamegear", "segagamegear"],
        "saturn" => &["saturn", "segasaturn"],
        "dreamcast" => &["dreamcast", "segadreamcast"],
        "pce" => &["pcengine", "turbografx16", "turbografxcd", "pcenginecd", "tg16"],
        "psx" => &["psx", "ps1", "playstation", "sonyplaystation"],
        "ps2" => &["ps2", "playstation2"],
        "psp" => &["psp", "playstationportable"],
        _ => &[],
    }
}

fn plain(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// "SNES", "Super Nintendo (SNES)", "Genesis / Mega Drive"
fn is_platform(system: &str, name: &str) -> bool {
    let names = platforms(system);
    names.contains(&plain(name).as_str()) || name.split(['/', '(', ')', ',', '|']).any(|part| names.contains(&plain(part).as_str()))
}

/// Text or a number, as text
fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().into(),
        Value::Number(n) => n.to_string(),
        // Things with a name
        Value::Object(o) => ["name", "title", "label"].iter().find_map(|k| o.get(*k)?.as_str()).unwrap_or_default().trim().into(),
        _ => String::new(),
    }
}

fn texts(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().map(text).filter(|t| !t.is_empty()).collect()
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

/// Without its HTML or Markdown marks
fn readable(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        out += &rest[..at];
        let Some(end) = rest[at..].find('>') else {
            rest = &rest[at..];
            break;
        };
        let tag = rest[at + 1..at + end].trim_start_matches('/').to_ascii_lowercase();
        if ["p", "br", "li", "div", "h1", "h2", "h3", "h4", "tr"].iter().any(|t| tag.split([' ', '/']).next() == Some(t)) && !out.ends_with('\n') {
            out.push('\n');
        }
        rest = &rest[at + end + 1..];
    }
    out += rest;
    for (from, to) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&#039;", "'"), ("&rsquo;", "\u{2019}"), ("&amp;", "&"), ("**", ""), ("\r", "")] {
        out = out.replace(from, to);
    }
    out.lines().map(|l| l.trim().trim_start_matches('#').trim_start()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn explain(error: ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(401) => t!("Romhack Plaza: API key rejected").into(),
        ureq::Error::StatusCode(403) => t!("Romhack Plaza: API key lacks a scope. Required: entries:read, entries:download, metadata:read").into(),
        ureq::Error::StatusCode(429) => t!("Romhack Plaza: rate limit reached. Try again in a minute.").into(),
        // The address of a download is as good as a key.
        ureq::Error::StatusCode(n) => format!("Romhack Plaza: HTTP {n}"),
        e => format!("Romhack Plaza: {e}"),
    }
}

/// What is looked for: without the article at the end, and in two parts if it has them
fn searches(title: &str) -> Vec<String> {
    let title = title.replace(", The", "").replace(" - ", ": ");
    let mut all = vec![title.clone()];
    if let Some((first, second)) = title.split_once(": ") {
        // The longer one says more.
        all.push(if second.len() >= first.len() { second } else { first }.into());
    }
    all.retain(|t| t.chars().count() >= 2);
    all
}

/// A character that needs it in the path of an address, as its bytes
fn encoded(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[derive(Clone)]
pub struct Plaza {
    key: String,
}

impl Plaza {
    pub fn new(key: String) -> Plaza {
        Plaza { key }
    }

    fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
        let mut request = agent().get(format!("{}/api/v1/{path}", site())).header("Authorization", format!("Bearer {}", self.key)).header("Accept", "application/json");
        for (name, value) in query {
            request = request.query(name, value);
        }
        let data = receive(request.call().map_err(explain)?, &Progress::default(), 32 << 20)?;
        let mut all: Value = serde_json::from_slice(&data).map_err(|e| format!("Romhack Plaza: {e}"))?;
        Ok(all["data"].take())
    }

    /// Hacks and translations of a game
    pub fn search(&self, system: &str, title: &str) -> Result<Vec<Entry>, String> {
        let mut games = Vec::new();
        for name in searches(title) {
            let found = self.get(&format!("games/search/{}", encoded(&name)), &[])?;
            games = found.as_array().into_iter().flatten().filter(|g| is_platform(system, &text(&g["platform"]))).filter_map(|g| number(&g["id"])).collect();
            if !games.is_empty() {
                break;
            }
        }
        // By its title alone there would be those for other systems.
        if games.is_empty() {
            return Ok(Vec::new());
        }
        let mut query: Vec<(&str, String)> = games.iter().take(20).map(|g| ("games[]", g.to_string())).collect();
        query.extend([("per_page", "100".into()), ("sort", "total_downloads".into()), ("dir", "desc".into())]);
        let found = self.get("entries/search", &query)?;
        let entries = found.as_array().into_iter().flatten().filter_map(|e| Some(Entry { id: number(&e["id"])?, title: text(&e["title"]), kind: text(&e["type"]).to_lowercase() }));
        Ok(entries.filter(|e| e.kind.is_empty() || e.kind.contains("hack") || e.kind.contains("translation")).collect())
    }

    pub fn details(&self, id: u64) -> Result<Details, String> {
        let e = self.get(&format!("entries/{id}"), &[])?;
        let title = [&e["complete_title"], &e["title"]].map(text).into_iter().find(|t| !t.is_empty()).unwrap_or_default();
        let hash = |h: &Value| (text(&h["filename"]), text(&h["hash_crc32"]).to_lowercase(), text(&h["hash_sha1"]).to_lowercase());
        Ok(Details {
            title, description: readable(&text(&e["description"])), authors: texts(&e["authors"]), version: text(&e["version"]),
            released: text(&e["release_date"]).split(['T', ' ']).next().unwrap_or_default().into(), status: text(&e["status"]), languages: texts(&e["languages"]),
            hashes: e["hashes"].as_array().into_iter().flatten().map(hash).filter(|h| !h.1.is_empty() || !h.2.is_empty()).collect(),
        })
    }

    pub fn files(&self, id: u64) -> Result<Vec<File>, String> {
        let found = self.get(&format!("entries/{id}/download"), &[])?;
        Ok(found.as_array().into_iter().flatten().map(|f| File { name: text(&f["filename"]), size: text(&f["pretty_filesize"]), link: text(&f["download"]) }).filter(|f| !f.link.is_empty()).collect())
    }

    pub fn download(&self, file: &File, progress: &Progress) -> Result<Vec<u8>, String> {
        // The key is for that site alone.
        if !file.link.starts_with(&format!("{}/", site())) {
            return Err(t!("Romhack Plaza: unexpected download address").into());
        }
        let response = agent().get(&file.link).header("Authorization", format!("Bearer {}", self.key)).call().map_err(explain)?;
        receive(response, progress, 1 << 30)
    }
}

/// Is one of these what the hack is for? The ROM may have a copier's header. None: it does not say.
pub fn matches(details: &Details, rom: &[u8]) -> Option<bool> {
    use sha1::{Digest, Sha1};
    if details.hashes.is_empty() {
        return None;
    }
    let headless = (rom.len() % 1024 == 512).then(|| &rom[512..]);
    Some([Some(rom), headless].into_iter().flatten().any(|rom| {
        let crc = format!("{:08x}", crc32fast::hash(rom));
        let sha: String = Sha1::digest(rom).iter().map(|b| format!("{b:02x}")).collect();
        details.hashes.iter().any(|h| if h.2.is_empty() { h.1.trim_start_matches("0x") == crc } else { h.2 == sha })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading() {
        assert_eq!(readable("<p>One &amp; <b>two</b></p><p>three<br/>four</p>\r\n## Five"), "One & two\nthree\nfour\nFive");
        assert_eq!(readable("a < b"), "a < b");
        assert_eq!(encoded("Pok\u{e9}mon: 2/3"), "Pok%C3%A9mon%3A%202%2F3");
        assert_eq!(searches("Legend of Zelda, The - A Link to the Past"), ["Legend of Zelda: A Link to the Past", "A Link to the Past"]);
        assert!(is_platform("snes", "Super Nintendo (SNES)") && is_platform("megadrive", "Genesis / Mega Drive") && !is_platform("nes", "SNES") && !is_platform("gb", "Game Boy Advance"));
    }

    #[test]
    fn matching() {
        let hash = |crc: &str, sha: &str| Details { hashes: vec![(String::new(), crc.into(), sha.into())], ..Default::default() };
        assert_eq!(matches(&Details::default(), b"123456789"), None);
        assert_eq!(matches(&hash("cbf43926", ""), b"123456789"), Some(true));
        assert_eq!(matches(&hash("cbf43926", "f7c3bc1d808e04732adf679965ccc34ca7ae3441"), b"123456789"), Some(true));
        assert_eq!(matches(&hash("cbf43926", "00"), b"123456789"), Some(false));
        assert_eq!(matches(&hash(&format!("{:08x}", crc32fast::hash(&[7; 1024])), ""), &[7; 1536]), Some(true));
    }
}
