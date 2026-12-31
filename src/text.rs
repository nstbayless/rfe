//! The texts of the user interface. In the code they are in English, as `t!("Use this folder")`;
//! what is shown is what the translation files in assets/locale say for it, en.po too. So the
//! wording is changed there. `./build.sh texts` brings the files up to date with the code; the
//! tests fail while a text is missing in them. "fuzzy" marks what no person has checked; it is
//! shown all the same. In all of them, `{name}` stands for something that is filled in.
use std::collections::HashMap;
use std::ffi::{c_char, CStr, CString};
use std::fmt::Display;
use std::sync::{Mutex, OnceLock};

include!(concat!(env!("OUT_DIR"), "/locale.rs")); // FILES: &[(&str, &str)], such as "en" and all of en.po

/// The text for this in the user's language: `t!("Up")`, or `t!("Slot {n}", n = 1 + i)`, or just
/// `t!("Slot {n}", n)`
macro_rules! t {
    (@value $name:ident) => { $name };
    (@value $name:ident $value:expr) => { $value };
    ($id:literal) => { $crate::text::of($id) };
    ($id:literal, $($name:ident $(= $value:expr)?),+ $(,)?) => {
        $crate::text::fill($crate::text::of($id), &[$((stringify!($name), &t!(@value $name $($value)?) as &dyn std::fmt::Display)),+])
    };
}

/// The same for a number of things, which is `{n}`: `tn!("{n} game", "{n} games", count)`
macro_rules! tn {
    ($one:literal, $many:literal, $n:expr) => { $crate::text::number($one, $many, $n as u64) };
}

/// For tables, whose texts are looked up with `text::of` or `text::shown` when they are shown.
macro_rules! mark {
    ($id:literal) => { $id };
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Entry {
    /// The lines above it, but for "fuzzy" and where it is used
    notes: Vec<String>,
    places: Vec<String>,
    fuzzy: bool,
    id: String,
    /// If it is about a number of things
    plural: Option<String>,
    /// One, or one for each plural form
    texts: Vec<String>,
}

/// What is between the quotes, in a .po file
fn unquoted(s: &str) -> Option<String> {
    let s = s.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next()? {
                'n' => '\n',
                't' => '\t',
                other => other,
            },
            c => c,
        });
    }
    Some(out)
}

/// All of a .po file but for what is no longer used. The first entry, without an id, is about the file.
fn parse(po: &str) -> Result<Vec<Entry>, String> {
    let mut all: Vec<Entry> = Vec::new();
    let mut now = Entry::default();
    // Which text the quoted lines go on with: None is the id
    #[derive(Clone, Copy)]
    enum At { Id, Plural, Text(usize) }
    let mut at = At::Id;
    let mut begun = false;
    for (i, line) in po.lines().enumerate() {
        let line = line.trim();
        let bad = || format!("line {}: {line}", i + 1);
        if line.is_empty() || line.starts_with("#~") {
            continue;
        }
        // The next one begins with its notes, or else with its id.
        if (line.starts_with('#') || line.starts_with("msgid ")) && !now.texts.is_empty() {
            all.push(std::mem::take(&mut now));
            begun = false;
        }
        if let Some(flags) = line.strip_prefix("#,") {
            now.fuzzy |= flags.split(',').any(|f| f.trim() == "fuzzy");
        } else if let Some(places) = line.strip_prefix("#:") {
            now.places.extend(places.split_whitespace().map(String::from));
        } else if line.starts_with('#') {
            now.notes.push(line.into());
        } else {
            let rest = if let Some(s) = line.strip_prefix("msgid ") {
                (at, begun) = (At::Id, true);
                s
            } else if let Some(s) = line.strip_prefix("msgid_plural ") {
                (at, now.plural) = (At::Plural, Some(String::new()));
                s
            } else if let Some(s) = line.strip_prefix("msgstr") {
                let (_, s) = s.split_once(' ').ok_or_else(bad)?;
                now.texts.push(String::new());
                at = At::Text(now.texts.len() - 1);
                s
            } else {
                line
            };
            let more = unquoted(rest).filter(|_| begun).ok_or_else(bad)?;
            match at {
                At::Id => now.id += &more,
                At::Plural => *now.plural.get_or_insert_default() += &more,
                At::Text(n) => now.texts[n] += &more,
            }
        }
    }
    if !now.texts.is_empty() {
        all.push(now);
    }
    Ok(all)
}

/// The texts in the language of this locale, such as "pt_BR.UTF-8": those of pt_BR.po, then of
/// pt.po, then of en.po
fn texts_for(locale: &str) -> HashMap<String, Vec<String>> {
    let name = locale.split(['.', '@']).next().unwrap_or_default();
    let mut all = HashMap::new();
    for language in ["en", name.split('_').next().unwrap_or_default(), name] {
        let Some((_, po)) = FILES.iter().find(|f| f.0 == language) else { continue };
        let entries = parse(po).unwrap_or_else(|e| {
            eprintln!("{language}.po: {e}");
            Vec::new()
        });
        all.extend(entries.into_iter().filter(|e| !e.id.is_empty() && e.texts.iter().all(|t| !t.is_empty())).map(|e| (e.id, e.texts)));
    }
    all
}

/// The user's: "ja_JP.UTF-8"
pub fn locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty())).unwrap_or_default()
}

fn found(id: &str) -> Option<&'static Vec<String>> {
    static TEXTS: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();
    TEXTS.get_or_init(|| texts_for(&locale())).get(id)
}

/// `id` as it is, if no file has it
pub fn of(id: &'static str) -> &'static str {
    found(id).map_or(id, |t| &t[0])
}

/// The same for what may be somebody else's text, such as a name
pub fn shown(id: &str) -> String {
    found(id).map_or(id, |t| &t[0]).into()
}

/// `one` and `many` are English. This knows only its two forms; a language with others needs more here.
pub fn number(one: &'static str, many: &'static str, n: u64) -> String {
    let form = (n != 1) as usize;
    fill(found(one).and_then(|t| t.get(form)).map_or([one, many][form], String::as_str), &[("n", &n)])
}

/// Puts the values in place of `{name}`. Any other braces stay, those in the values too.
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        out += &rest[..at];
        rest = &rest[at..];
        match values.iter().find(|v| rest[1..].strip_prefix(v.0).is_some_and(|r| r.starts_with('}'))) {
            Some((name, value)) => {
                out += &value.to_string();
                rest = &rest[name.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// For qt.cpp. The result stays valid.
#[no_mangle]
unsafe extern "C" fn rfe_text(id: *const c_char) -> *const c_char {
    static GIVEN: Mutex<Option<HashMap<String, CString>>> = Mutex::new(None);
    let Ok(text) = CStr::from_ptr(id).to_str() else { return id };
    let Some(found) = found(text) else { return id };
    let mut given = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
    // What it points to does not move with the table, and nothing is taken out of that.
    given.get_or_insert_default().entry(text.into()).or_insert_with(|| CString::new(found[0].as_str()).unwrap_or_default()).as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    /// A string of Rust or C++ at the start of `s`, and what follows it
    fn literal(s: &str) -> Option<(String, &str)> {
        let s = s.trim_start().strip_prefix('"')?;
        let mut out = String::new();
        let mut chars = s.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((out, &s[i + 1..])),
                '\\' => match chars.next()?.1 {
                    'n' => out.push('\n'),
                    '\n' => while chars.next_if(|c| c.1.is_whitespace()).is_some() {},
                    'u' => {
                        let code: String = chars.by_ref().map(|c| c.1).skip(1).take_while(|c| *c != '}').collect();
                        out.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
                    }
                    other => out.push(other),
                },
                c => out.push(c),
            }
        }
        None
    }

    /// The texts in the code, in the order in which they are there
    fn in_code() -> Vec<Entry> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files: Vec<PathBuf> = ["src", "src/qt", "src/netplay", "src/webpad"].iter().flat_map(|d| std::fs::read_dir(root.join(d)).unwrap()).map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "rs" || e == "cpp") && !p.ends_with("text.rs")).collect();
        files.push(root.join("gamechecker/src/inspect.rs"));
        files.sort();
        let mut all: Vec<Entry> = Vec::new();
        for file in files {
            let place = file.strip_prefix(root).unwrap().to_str().unwrap().to_string();
            let code = std::fs::read_to_string(&file).unwrap();
            let code = code.split("#[cfg(test)]\nmod").next().unwrap();
            let marks: &[&str] = if place.ends_with(".cpp") { &["T("] } else { &["t!(", "tn!(", "mark!("] };
            let mut at: Vec<(usize, &str)> = marks.iter().flat_map(|m| code.match_indices(m)).filter(|(i, _)| !code[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '_')).collect();
            at.sort();
            for (i, mark) in at {
                let Some((id, rest)) = literal(&code[i + mark.len()..]) else { continue };
                let plural = (mark == "tn!(").then(|| literal(rest.trim_start_matches(',')).unwrap().0);
                match all.iter_mut().find(|e| e.id == id) {
                    Some(same) => {
                        assert_eq!(same.plural, plural, "{id:?} is there with and without a plural");
                        if !same.places.contains(&place) {
                            same.places.push(place.clone());
                        }
                    }
                    None => {
                        let texts = std::iter::once(id.clone()).chain(plural.clone()).collect();
                        all.push(Entry { places: vec![place.clone()], fuzzy: true, id, plural, texts, ..Default::default() });
                    }
                }
            }
        }
        all
    }

    fn quoted(what: &str, s: &str) -> String {
        let escape = |s: &str| format!("\"{}\"\n", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"));
        let lines: Vec<String> = s.split_inclusive('\n').map(escape).collect();
        if lines.len() > 1 { format!("{what} \"\"\n{}", lines.concat()) } else { format!("{what} {}", escape(s)) }
    }

    fn written(all: &[Entry]) -> String {
        all.iter().map(|e| {
            let mut out: String = e.notes.iter().map(|n| format!("{n}\n")).collect();
            if !e.places.is_empty() {
                out += &format!("#: {}\n", e.places.join(" "));
            }
            out += if e.fuzzy { "#, fuzzy\n" } else { "" };
            out += &quoted("msgid", &e.id);
            match &e.plural {
                Some(plural) => {
                    out += &quoted("msgid_plural", plural);
                    e.texts.iter().enumerate().for_each(|(i, t)| out += &quoted(&format!("msgstr[{i}]"), t));
                }
                None => out += &quoted("msgstr", &e.texts[0]),
            }
            out
        }).collect::<Vec<_>>().join("\n")
    }

    /// The file as it should be: what was translated or checked stays as it is.
    fn brought_up_to_date(language: &str, old: Vec<Entry>, code: &[Entry]) -> Vec<Entry> {
        let header = old.iter().find(|e| e.id.is_empty()).cloned();
        header.into_iter().chain(code.iter().map(|new| match old.iter().find(|e| e.id == new.id && e.plural == new.plural) {
            Some(e) => Entry { places: new.places.clone(), ..e.clone() },
            None if language == "en" => new.clone(),
            None => Entry { texts: vec![String::new(); new.texts.len()], fuzzy: false, ..new.clone() },
        })).collect()
    }

    fn names(s: &str) -> BTreeSet<&str> {
        s.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|p| p.0).filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c == '_')).collect()
    }

    /// With RFE_UPDATE_TEXTS set, this changes the files.
    #[test]
    fn files_have_all_texts() {
        let code = in_code();
        assert!(code.len() > 300);
        for (language, _) in FILES {
            let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("assets/locale/{language}.po"));
            let old = parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
            let new = brought_up_to_date(language, old.clone(), &code);
            for e in &new[1..] {
                let known = names(&e.id).into_iter().chain(e.plural.iter().flat_map(|p| names(p))).collect::<BTreeSet<_>>();
                assert!(e.texts.iter().all(|t| names(t).is_subset(&known)), "{language}.po has a {{name}} that the text does not have: {:?}", e.id);
            }
            if std::env::var_os("RFE_UPDATE_TEXTS").is_some() {
                std::fs::write(&file, written(&new)).unwrap();
                continue;
            }
            let ids = |all: &[Entry]| all.iter().map(|e| (e.id.clone(), e.plural.clone())).collect::<BTreeSet<_>>();
            let (old, new) = (ids(&old), ids(&new));
            assert!(old == new, "run ./build.sh texts: {language}.po lacks {:?}, and has too much {:?}", new.difference(&old).collect::<Vec<_>>(), old.difference(&new).collect::<Vec<_>>());
        }
    }

    #[test]
    fn po_files() {
        let po = "# About it\nmsgid \"\"\nmsgstr \"Language: xx\\n\"\n\n# By hand\n#: a.rs b.rs\n#, fuzzy\nmsgid \"\"\n\"One \\\"x\\\"\\n\"\n\"{a}\"\nmsgstr \"1\"\n\nmsgid \"{n} game\"\nmsgid_plural \"{n} games\"\nmsgstr[0] \"{n} Spiel\"\nmsgstr[1] \"{n} Spiele\"\n\n#~ msgid \"old\"\n#~ msgstr \"alt\"\n";
        let all = parse(po).unwrap();
        assert_eq!((all.len(), all[1].id.as_str(), all[1].fuzzy, all[1].places.len(), all[2].fuzzy), (3, "One \"x\"\n{a}", true, 2, false));
        assert_eq!((all[2].plural.as_deref(), all[2].texts[1].as_str()), (Some("{n} games"), "{n} Spiele"));
        assert_eq!(parse(&written(&all)).unwrap(), all);
        assert!(parse("msgid \"a\nmsgstr \"b\"").is_err() && parse("\"a\"").is_err());
        // What a person has done stays; what is new is marked, and what is gone goes.
        let code = |id: &str| Entry { id: id.into(), texts: vec![id.into()], fuzzy: true, ..Default::default() };
        let mine = Entry { texts: vec!["Better".into()], fuzzy: false, ..code("a") };
        assert_eq!(brought_up_to_date("en", vec![mine.clone(), code("gone")], &[code("new"), code("a")]), [code("new"), mine]);
    }

    #[test]
    fn filling_in() {
        let (a, n) = ("{n}", 2);
        assert_eq!(fill("{a} {n} { } {x}{", &[("a", &a), ("n", &n)]), "{n} 2 { } {x}{");
        assert_eq!((number("{n} thing", "{n} things", 1), number("{n} thing", "{n} things", 0)), ("1 thing".into(), "0 things".into()));
        assert_eq!((t!("Not in a file"), t!("Not {a}: {n}", a, n = n + 1)), ("Not in a file", "Not {n}: 3".to_string()));
    }
}
