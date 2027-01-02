//! The patches there are for a game, which of them are on and in which order, and applying them before it starts.
use crate::content::Content;
use crate::cores::Dirs;
use crate::patches;
use crate::remote::{self, Address, Failure, Server};
use crate::settings::{game_key, Settings};
use gamechecker::readers::{archive_entries, ext_of, Entry};
use memmap2::Mmap;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hack {
    /// Its name, after those of the folders that it is in: the game's own and those in there, if any
    pub id: String,
    pub on: bool,
    /// Where it is. None: only on the server
    pub file: Option<PathBuf>,
    /// Its path there
    pub far: Option<String>,
    pub bps: bool,
    /// What there is to read in its archive
    pub texts: Vec<String>,
}

/// A patch on the game's server: what it is called, its path there, and for a BPS patch the CRC32 of the ROM
/// that it is for
pub type There = (String, String, Option<u32>);

impl Hack {
    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or_default()
    }

    pub fn folder(&self) -> &str {
        self.id.rsplit_once('/').map_or("", |i| i.0)
    }

    /// The archive that this is in with others: its id
    pub fn pack(&self) -> Option<&str> {
        let name = self.file.as_ref()?.file_name()?.to_str().filter(|n| is_archive(n))?;
        let end = self.id.find(&format!("/{name}/"))? + 1 + name.len();
        Some(&self.id[..end])
    }
}

/// How deep within a game's folder they are looked for, and how many of them there can be
pub const DEPTH: usize = 3;
pub const MOST: usize = 500;

const HACKS: &str = "hacks";

pub fn has_any(system: &str) -> bool {
    system != "arcade"
}

fn stem(rom: &Path) -> String {
    rom.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// What a ROM, its patches and their folders have in common: the name without what is in parentheses
/// and brackets, so that these can tell them apart.
fn base(name: &str) -> String {
    let mut depth = 0;
    let mut kept = String::new();
    for c in name.chars() {
        match c {
            '(' | '[' => {
                depth += 1;
                kept.push(' ');
            }
            ')' | ']' => depth = (depth - 1).max(0),
            c if depth == 0 => kept.push(c),
            _ => {}
        }
    }
    let base = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if base.trim_matches('.').is_empty() { String::new() } else { base }
}

pub fn base_of(rom: &Path) -> String {
    base(&stem(rom))
}

/// Is this file one of a game's patches, by its name alone?
fn is_named(file: &str, game: &str) -> bool {
    patches::kind(file).is_some() && is_for(file, game)
}

pub fn is_for(file: &str, game: &str) -> bool {
    file.rsplit_once('.').is_some_and(|n| base(n.0) == game)
}

/// The game's own folder among the user's data
pub fn folder(dirs: &Dirs, rom: &Path) -> PathBuf {
    let base = base_of(rom);
    dirs.hacks.join(if base.is_empty() { "()" } else { &base })
}

/// Where a game's patches and the folders with them can be: next to it, unless it is on a server, and
/// among the user's data
fn places(dirs: &Dirs, rom: &Path) -> Vec<PathBuf> {
    let near = rom.parent().filter(|_| !remote::is_remote(rom)).map(Path::to_path_buf);
    near.into_iter().chain([dirs.hacks.clone()]).collect()
}

/// The game's folders in one of those places
pub fn folders_in(place: &Path, game: &str) -> Vec<(String, PathBuf)> {
    let all = std::fs::read_dir(place).into_iter().flatten().flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()));
    let mut all: Vec<_> = all.filter(|(name, path)| base(name) == game && path.is_dir()).collect();
    all.sort();
    all
}

/// All folders of the game's that there are. `there`: the patches on its server
pub fn folders(dirs: &Dirs, rom: &Path, there: &[There]) -> Vec<PathBuf> {
    let parent = rom.parent().unwrap_or(Path::new(""));
    let mut far: Vec<_> = there.iter().filter_map(|(id, ..)| Some(parent.join(id.split_once('/')?.0))).collect();
    far.sort();
    far.dedup();
    let game = base_of(rom);
    far.into_iter().chain(places(dirs, rom).iter().flat_map(|p| folders_in(p, &game)).map(|f| f.1)).collect()
}

pub fn is_plain(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(char::is_control) && id.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// Packed patches, in a game's folder. (Next to a ROM it would be the ROM that is packed.)
fn is_archive(name: &str) -> bool {
    matches!(ext_of(name).as_str(), "zip" | "7z")
}

/// The patches in an archive
fn packed(archive: &Path) -> Vec<Rc<Entry>> {
    contents(archive).0
}

/// The patches in an archive, and the texts
fn contents(archive: &Path) -> (Vec<Rc<Entry>>, Vec<Rc<Entry>>) {
    let mut all = archive_entries(archive).unwrap_or_default();
    all.retain(|e| !e.name.contains("__MACOSX") && !e.name.ends_with('/') && e.size < 2 << 30);
    let (patches, mut texts): (Vec<_>, Vec<_>) = all.into_iter().partition(|e| patches::kind(&e.name).is_some());
    texts.retain(|e| is_text(&e.name) && e.size <= LONGEST_TEXT);
    (patches, texts)
}

const LONGEST_TEXT: u64 = 1 << 20;

fn is_text(name: &str) -> bool {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default().to_lowercase();
    let ext = ext_of(&name);
    matches!(ext.as_str(), "txt" | "md" | "nfo" | "diz") || (name.starts_with("readme") || name.starts_with("read me")) && matches!(ext.as_str(), "" | "me" | "1st" | "doc" | "asc")
}

/// One of a hack's `texts`
pub fn text(hack: &Hack, n: usize) -> Result<String, String> {
    let (file, name) = hack.file.as_ref().zip(hack.texts.get(n)).ok_or(t!("not found"))?;
    let entry = contents(file).1.into_iter().find(|e| e.name == *name).ok_or(t!("not found"))?;
    let mut data = Vec::new();
    entry.stream(&mut |b| data.extend_from_slice(b)).map_err(|e| t!("unpacking {file}: {e}", file = name, e))?;
    Ok(readable(&data))
}

fn readable(data: &[u8]) -> String {
    let wide = |of: fn([u8; 2]) -> u16| String::from_utf16_lossy(&data[2..].chunks_exact(2).map(|p| of([p[0], p[1]])).collect::<Vec<_>>());
    let text = match data {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        // Older ones are mostly from Windows.
        _ => String::from_utf8(data.to_vec()).unwrap_or_else(|_| data.iter().map(|b| *b as char).collect()),
    };
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
    text.chars().filter(|c| *c == '\n' || !c.is_control()).collect::<String>().trim_matches('\n').trim_end().to_string()
}

/// A patch as it is, or the one of those in an archive that the id's end is about
fn read(id: &str, file: &Path) -> Result<Vec<u8>, String> {
    if !is_archive(&file.to_string_lossy()) {
        return std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()));
    }
    let all = packed(file);
    let entry = match all.as_slice() {
        [one] => Some(one),
        all => all.iter().find(|e| id.ends_with(&format!("/{}", e.name.replace('\\', "/")))),
    };
    let entry = entry.ok_or_else(|| t!("{name}: no patch in this archive", name = file.display()))?;
    let mut data = Vec::new();
    entry.stream(&mut |b| data.extend_from_slice(b)).map_err(|e| t!("unpacking {file}: {e}", file = entry.name, e))?;
    Ok(data)
}

/// The file that has it, if there is one: itself, or the archive that it is in
fn find(place: &Path, id: &str) -> Option<PathBuf> {
    let path = place.join(id);
    let file = path.ancestors().take_while(|p| *p != place).find(|p| p.is_file())?;
    (file == path || is_archive(&file.to_string_lossy())).then(|| file.to_path_buf())
}

fn collect(folder: &Path, before: &str, depth: usize, all: &mut Vec<Hack>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        let id = format!("{before}/{name}");
        if all.len() >= MOST || !is_plain(&id) {
            continue;
        }
        if path.is_dir() {
            if depth > 1 {
                collect(&path, &id, depth - 1, all);
            }
            continue;
        }
        let (ids, texts) = match packed_ids(&id, &path) {
            Some(found) => found,
            None if patches::kind(&id).is_some() => (vec![(is_bps(&id), id)], Vec::new()),
            None => continue,
        };
        for (bps, id) in ids {
            if !all.iter().any(|a| a.id == id) {
                all.push(Hack { id, file: Some(path.clone()), bps, texts: texts.clone(), ..Default::default() });
            }
        }
    }
}

fn is_bps(name: &str) -> bool {
    patches::kind(name) == Some(patches::Kind::Bps)
}

/// An archive with one patch is called as itself, those in one with several as they are in there. And its texts
fn packed_ids(id: &str, path: &Path) -> Option<(Vec<(bool, String)>, Vec<String>)> {
    if !is_archive(id) {
        return None;
    }
    let (all, texts) = contents(path);
    let ids = match all.as_slice() {
        [one] => vec![(is_bps(&one.name), id.to_string())],
        all => all.iter().map(|e| (is_bps(&e.name), format!("{id}/{}", e.name.replace('\\', "/")))).filter(|i| is_plain(&i.1)).take(MOST).collect(),
    };
    Some((ids, texts.iter().map(|e| e.name.clone()).take(20).collect()))
}

fn here(dirs: &Dirs, rom: &Path) -> Vec<Hack> {
    let (mut all, game): (Vec<Hack>, _) = (Vec::new(), base_of(rom));
    for place in places(dirs, rom) {
        for entry in std::fs::read_dir(&place).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_named(&name, &game) && !all.iter().any(|a| a.id == name) && entry.path().is_file() {
                all.push(Hack { bps: is_bps(&name), id: name, file: Some(entry.path()), ..Default::default() });
            }
        }
        for (name, folder) in folders_in(&place, &game) {
            collect(&folder, &name, DEPTH, &mut all);
        }
    }
    all
}

/// The same on the game's server: what they are called, and their paths there
pub fn there(server: &mut dyn Server, address: &Address) -> Result<Vec<There>, Failure> {
    // What is in an archive is only known once it is here.
    let all = far(server, address, &|name| patches::kind(name).is_some(), &|name| patches::kind(name).is_some() || is_archive(name))?;
    let mut found: Vec<There> = Vec::new();
    for (id, path, size) in all {
        // Each of them takes a while.
        let mut end = Vec::new();
        if is_bps(&id) && size >= 12 && found.iter().filter(|f| f.2.is_some()).count() < 100 {
            match server.read(&path, size - 12, 12, &mut |b| {
                end.extend_from_slice(b);
                end.len() < 12
            }) {
                Err(e) if e.lost => return Err(e),
                Err(_) => end.clear(),
                Ok(()) => {}
            }
        }
        let wanted = Some(end).filter(|e| e.len() == 12).and_then(|e| patches::wanted(&e));
        found.push((id, path, wanted));
    }
    Ok(found)
}

/// A game's files on its server: what they are called, their paths there and their sizes. `beside`: is it one, if it
/// is next to the game and has its name? `inside`: if it is in one of its folders?
pub fn far(server: &mut dyn Server, address: &Address, beside: &dyn Fn(&str) -> bool, inside: &dyn Fn(&str) -> bool) -> Result<Vec<(String, String, u64)>, Failure> {
    let parent = remote::parent(&address.path);
    let game = base_of(Path::new(&address.path));
    let mut all = Vec::new();
    let mut folders = Vec::new();
    for item in server.list(parent)? {
        let path = remote::join(parent, &item.name);
        if item.folder {
            if base(&item.name) == game && is_plain(&item.name) {
                folders.push((item.name, path, DEPTH));
            }
        } else if beside(&item.name) && is_for(&item.name, &game) && is_plain(&item.name) {
            all.push((item.name, path, item.size));
        }
    }
    while let Some((before, folder, depth)) = folders.pop() {
        for item in server.list(&folder)? {
            let id = format!("{before}/{}", item.name);
            let path = remote::join(&folder, &item.name);
            if !is_plain(&id) || all.len() >= MOST {
                continue;
            }
            if item.folder {
                if depth > 1 && folders.len() < MOST {
                    folders.push((id, path, depth - 1));
                }
            } else if inside(&id) {
                all.push((id, path, item.size));
            }
        }
    }
    Ok(all)
}

/// As they are set: ids, and whether they are on
fn chosen(settings: &Settings, key: &str) -> Vec<(String, bool)> {
    settings.list_of_game(key, HACKS).iter().filter_map(|h| Some((h["file"].as_str()?.to_string(), h["on"].as_bool()?))).collect()
}

/// All that there are, in the order in which they are applied. `there`: those on its server
pub fn all(settings: &Settings, dirs: &Dirs, system: &str, rom: &Path, there: &[There]) -> Vec<Hack> {
    let mut found = here(dirs, rom);
    for (id, path, _) in there {
        let inside = format!("{id}/");
        if found.iter().any(|h| h.id.starts_with(&inside)) {
            continue;
        }
        match found.iter_mut().find(|h| h.id == *id) {
            Some(hack) => hack.far = Some(path.clone()),
            None => found.push(Hack { id: id.clone(), far: Some(path.clone()), bps: is_bps(id), ..Default::default() }),
        }
    }
    found.sort_by_key(|h| h.id.to_lowercase());
    let mut all = Vec::new();
    for (id, on) in chosen(settings, &game_key(system, rom)) {
        if let Some(at) = found.iter().position(|h| h.id == id) {
            let hack = found.remove(at);
            all.push(Hack { on: on && hack.file.is_some(), ..hack });
        }
    }
    all.extend(found);
    let mut all = arranged(grouped(all));
    // The settings may be from when there could be several.
    let first = all.iter().position(|h| h.on && h.bps);
    all.iter_mut().enumerate().filter(|(i, h)| h.bps && Some(*i) != first).for_each(|(_, h)| h.on = false);
    all
}

/// Turns one on or off. Of BPS patches there can only be one, as each is for the unchanged ROM.
pub fn switch(all: &mut [Hack], n: usize, on: bool) {
    if on && all[n].bps {
        all.iter_mut().filter(|h| h.bps).for_each(|h| h.on = false);
    }
    all[n].on = on;
}

/// The CRC32 of the ROM that a BPS patch is for
pub fn wanted(hack: &Hack, there: &[There]) -> Option<u32> {
    use std::io::{Read, Seek, SeekFrom};
    let Some(file) = hack.file.as_ref().filter(|_| hack.bps) else { return there.iter().find(|t| t.0 == hack.id)?.2 };
    if is_archive(&file.to_string_lossy()) {
        return patches::wanted(&read(&hack.id, file).ok()?);
    }
    let mut end = [0; 12];
    let mut file = std::fs::File::open(file).ok()?;
    file.seek(SeekFrom::End(-12)).and_then(|_| file.read_exact(&mut end)).ok()?;
    patches::wanted(&end)
}

/// What the patches of a game are applied to, for `file` on this machine: that of its data, if it is a disc's sheet
pub fn target(file: &Path) -> PathBuf {
    match tracks(file) {
        Some(files) => file.with_file_name(&files[0]),
        None => file.to_path_buf(),
    }
}

/// See `target`. None: it cannot be read, or is no plain image.
pub fn sums(system: &str, target: &Path) -> Option<patches::Sums> {
    can_patch(target).ok()?;
    with_rom(target, |rom| patches::Sums::of(system, rom))
}

fn with_rom<T>(target: &Path, then: impl FnOnce(&[u8]) -> T) -> Option<T> {
    const MOST: u64 = 128 << 20;
    if is_archive(&target.to_string_lossy()) {
        let entries = archive_entries(target)?;
        let largest = entries.iter().max_by_key(|e| e.size).filter(|e| e.size <= MOST)?;
        let mut data = Vec::new();
        largest.stream(&mut |b| data.extend_from_slice(b)).ok()?;
        return Some(then(&data));
    }
    Some(then(&open(target).ok()?))
}

/// BPS patches come first in each folder and archive. Otherwise the order stays.
fn arranged(all: Vec<Hack>) -> Vec<Hack> {
    let mut units: Vec<Vec<Hack>> = Vec::new();
    for hack in all {
        match units.last_mut().filter(|u| hack.pack().is_some() && u[0].pack() == hack.pack()) {
            Some(unit) => unit.push(hack),
            None => units.push(vec![hack]),
        }
    }
    units.iter_mut().filter(|u| u.len() > 1).for_each(|u| u.sort_by_key(|h| !h.bps));
    // An archive is one thing in its folder.
    let place = |u: &[Hack]| u[0].pack().map_or(u[0].folder(), |p| p.rsplit_once('/').map_or("", |i| i.0)).to_string();
    let places: Vec<String> = units.iter().map(|u| place(u)).collect();
    let mut order: Vec<usize> = (0..units.len()).collect();
    for folder in places.iter().collect::<std::collections::BTreeSet<_>>() {
        let slots: Vec<usize> = (0..units.len()).filter(|i| places[*i] == *folder).collect();
        let mut sorted = slots.clone();
        sorted.sort_by_key(|i| units[*i][0].pack().is_some() || !units[*i][0].bps);
        slots.iter().zip(sorted).for_each(|(slot, i)| order[*slot] = i);
    }
    order.into_iter().flat_map(|i| std::mem::take(&mut units[i])).collect()
}

/// A line of the list of them
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Row {
    /// An archive, whose patches come next: the first of these
    Pack(usize),
    Hack(usize),
    /// One of the `texts` of the archive that this hack is from
    Text(usize, usize),
}

pub fn rows(all: &[Hack]) -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, hack) in all.iter().enumerate() {
        if hack.pack().is_some() && (i == 0 || all[i - 1].pack() != hack.pack()) {
            rows.push(Row::Pack(i));
        }
        rows.push(Row::Hack(i));
        if all.get(i + 1).is_none_or(|next| next.file != hack.file) {
            rows.extend((0..hack.texts.len()).map(|n| Row::Text(i, n)));
        }
    }
    rows
}

/// Those of an archive stay together, where the first of them is.
fn grouped(all: Vec<Hack>) -> Vec<Hack> {
    let mut done: Vec<Hack> = Vec::new();
    for hack in all {
        let last = hack.pack().and_then(|p| done.iter().rposition(|h| h.pack() == Some(p)));
        done.insert(last.map_or(done.len(), |i| i + 1), hack);
    }
    done
}

/// Moves a row to where another one is: an archive with all that is in it, and what is in one only within it.
/// Returns where it is now.
pub fn moved(all: &mut Vec<Hack>, from: usize, to: usize) -> usize {
    let before = rows(all);
    let (Some(&row), Some(&target)) = (before.get(from), before.get(to)) else { return from };
    let (Row::Pack(i) | Row::Hack(i), Row::Pack(j) | Row::Hack(j) | Row::Text(j, _)) = (row, target) else { return from };
    let unit = |i: usize| match all[i].pack() {
        Some(p) => {
            let first = all.iter().position(|h| h.pack() == Some(p)).unwrap_or(i);
            first..first + all.iter().filter(|h| h.pack() == Some(p)).count()
        }
        None => i..i + 1,
    };
    let (own, other) = (unit(i), unit(j));
    let (id, pack) = (all[i].id.clone(), all[i].pack().map(String::from));
    if matches!(row, Row::Hack(_)) && all[i].pack().is_some() {
        let hack = all.remove(i);
        all.insert(j.clamp(own.start, own.end - 1), hack);
    } else if own != other {
        let part: Vec<Hack> = all.drain(own.clone()).collect();
        let at = if other.start > own.start { other.end - own.len() } else { other.start };
        all.splice(at..at, part);
    }
    *all = arranged(std::mem::take(all));
    let is_pack = matches!(row, Row::Pack(_));
    rows(all).iter().position(|r| match *r {
        Row::Pack(n) => is_pack && all[n].pack() == pack.as_deref(),
        Row::Hack(n) => !is_pack && all[n].id == id,
        Row::Text(..) => false,
    }).unwrap_or(to)
}

pub fn save(settings: &Settings, system: &str, rom: &Path, hacks: &[Hack]) -> Result<(), String> {
    let key = game_key(system, rom);
    let mut list: Vec<(String, bool)> = hacks.iter().map(|h| (h.id.clone(), h.on)).collect();
    // Those that are not known now, as their server was not asked, keep their places.
    let mut last: Option<String> = None;
    for (id, _) in chosen(settings, &key) {
        if !list.iter().any(|l| l.0 == id) {
            let at = last.and_then(|last| list.iter().position(|l| l.0 == last)).map_or(0, |i| i + 1);
            list.insert(at, (id.clone(), false));
        }
        last = Some(id);
    }
    settings.set_list_of_game(&key, HACKS, list.into_iter().map(|(id, on)| json!({"file": id, "on": on})).collect())
}

/// "2/3 applied", or nothing if there are none
pub fn applied(on: usize, all: usize) -> String {
    if all == 0 { String::new() } else { t!("{on}/{all} applied", on, all) }
}

/// Those that are on and here, with their files, in the order in which they are applied: a BPS patch first, as it
/// is for the unchanged ROM
pub fn active(settings: &Settings, dirs: &Dirs, system: &str, rom: &Path) -> Vec<(String, PathBuf)> {
    if !has_any(system) {
        return Vec::new();
    }
    let (places, game) = (places(dirs, rom), base_of(rom));
    let one = |id: String| {
        // It is set for this game, but the settings can be edited.
        if !id.split_once('/').map_or_else(|| is_named(&id, &game), |i| base(i.0) == game) {
            return None;
        }
        let file = places.iter().find_map(|p| find(p, &id))?;
        Some((id, file))
    };
    let mut all: Vec<_> = chosen(settings, &game_key(system, rom)).into_iter().filter(|h| h.1 && is_plain(&h.0)).filter_map(|h| one(h.0)).collect();
    let bps = |h: &(String, PathBuf)| match packed_ids(&h.0, &h.1) {
        Some(found) => found.0.first().is_some_and(|i| i.0),
        None => is_bps(&h.0),
    };
    let first = all.iter().position(bps).map(|i| all.remove(i));
    all.retain(|h| !bps(h));
    first.into_iter().chain(all).collect()
}

/// Images that are packed: a patch for the disc does not fit them.
const PACKED: [&str; 16] = ["chd", "cso", "ciso", "zso", "pbp", "rvz", "wia", "wbfs", "gcz", "nfs", "tgc", "cdi", "mds", "nrg", "ecm", "m3u"];

/// Err: why this game's file cannot be patched
pub fn can_patch(rom: &Path) -> Result<(), String> {
    let kind = ext_of(&rom.to_string_lossy());
    if PACKED.contains(&kind.as_str()) { Err(t!("{kind} files cannot be patched", kind)) } else { Ok(()) }
}

/// What a sheet for a disc lists, with the first that has data at the start
fn tracks(sheet: &Path) -> Option<Vec<String>> {
    let text = String::from_utf8_lossy(&std::fs::read(sheet).ok()?).into_owned();
    let quoted = |line: &str| match line.split_once('"') {
        Some((_, rest)) => rest.split('"').next().map(String::from),
        None => line.split_whitespace().nth(1).map(String::from),
    };
    let mut files: Vec<String> = Vec::new();
    let mut data = None;
    match ext_of(&sheet.to_string_lossy()).as_str() {
        "cue" => for line in text.lines().map(str::trim) {
            if line.starts_with("FILE") {
                files.push(quoted(line)?);
            } else if line.starts_with("TRACK") && !line.contains("AUDIO") && data.is_none() {
                data = files.len().checked_sub(1);
            }
        },
        "gdi" => for line in text.lines().skip(1) {
            let mut words = line.split_whitespace();
            let (Some(number), Some(kind)) = (words.next(), words.nth(1)) else { continue };
            files.push(if line.contains('"') { quoted(line)? } else { words.nth(1)?.into() });
            // The game itself is in the high density area, which starts with the third track.
            if kind == "4" && (data.is_none() || number == "3") {
                data = Some(files.len() - 1);
            }
        },
        "ccd" => {
            files.push(format!("{}.img", stem(sheet)));
            data = Some(0);
        }
        _ => return None,
    }
    let first = files.remove(data?);
    files.insert(0, first);
    Some(files)
}

/// In bytes, or None if that is not known
fn free_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    Some(text.lines().find(|l| l.starts_with("MemAvailable:"))?.split_whitespace().nth(1)?.parse::<u64>().ok()? << 10)
}

fn open(file: &Path) -> Result<Mmap, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", file.display());
    let opened = std::fs::File::open(file).map_err(fail)?;
    // It is a private view of a file that nobody writes to.
    unsafe { Mmap::map(&opened) }.map_err(fail)
}

/// The same content with these patches in it. The files it was made of stay as they are.
pub fn patch(mut content: Content, system: &str, rom: &Path, hacks: &[(String, PathBuf)], cache: &Path) -> Result<(Content, Made), String> {
    can_patch(&content.path)?;
    let sheet = tracks(&content.path);
    let folder = content.path.parent().unwrap_or(Path::new("/")).to_path_buf();
    let target = match &sheet {
        Some(files) => folder.join(&files[0]),
        None => content.path.clone(),
    };
    let (done, made) = apply(system, &open(&target)?, hacks)?;
    let place = content.place(cache)?.join("patched");
    let fail = |e: std::io::Error| format!("{}: {e}", place.display());
    std::fs::create_dir_all(&place).map_err(fail)?;
    // As the game is called, so that cores that keep saves by themselves find them
    let ext = content.path.extension().or(rom.extension()).unwrap_or_default().to_os_string();
    let named = |ext: &std::ffi::OsStr| {
        let mut name = rom.file_stem().unwrap_or_default().to_os_string();
        name.push(".");
        name.push(ext);
        place.join(name)
    };
    match sheet {
        None => {
            let path = named(&ext);
            std::fs::write(&path, &done).map_err(fail)?;
            content.path = path;
        }
        Some(files) => {
            // Names in a sheet may be of anywhere.
            if !files.iter().all(|f| is_plain(f) && !f.contains('/')) {
                return Err(t!("unsupported file names in {file}", file = content.path.display()));
            }
            std::fs::write(place.join(&files[0]), &done).map_err(fail)?;
            for file in &files[1..] {
                std::os::unix::fs::symlink(folder.join(file), place.join(file)).map_err(fail)?;
            }
            let path = place.join(content.path.file_name().unwrap_or_default());
            std::fs::copy(&content.path, &path).map_err(fail)?;
            for beside in ["sub", "sbi", "lsd"] {
                let old = content.path.with_extension(beside);
                if old.is_file() && !path.with_extension(beside).exists() {
                    std::os::unix::fs::symlink(&old, path.with_extension(beside)).map_err(fail)?;
                }
            }
            content.path = path;
        }
    }
    Ok((content, made))
}

/// What came of patching: the CRC32 of the ROM, the patches with theirs, and that of the result
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub rom: u32,
    pub patches: Vec<(String, u32)>,
    pub result: u32,
}

/// The CRC32 of a patch. BPS and UPS files end with that of the rest, which gives all of them the same one as a whole.
fn sum(patch: &[u8]) -> u32 {
    match patch.last_chunk::<4>() {
        Some(own) if patch.starts_with(b"BPS1") || patch.starts_with(b"UPS1") => u32::from_le_bytes(*own),
        _ => crc32fast::hash(patch),
    }
}

fn apply(system: &str, source: &[u8], hacks: &[(String, PathBuf)]) -> Result<(Vec<u8>, Made), String> {
    // What it becomes, and what another patch is applied to meanwhile
    let needed = source.len() as u64 * if hacks.len() > 1 { 2 } else { 1 } + (64 << 20);
    if free_memory().is_some_and(|free| free < needed) {
        return Err(t!("Not enough memory to patch this game: {n} MiB required", n = needed >> 20));
    }
    let mut all = Vec::new();
    for (id, file) in hacks {
        all.push((id.clone(), read(id, file)?));
    }
    let done = patches::apply_all(system, source, &all)?;
    let made = Made { rom: crc32fast::hash(source), patches: all.iter().map(|(id, data)| (id.clone(), sum(data))).collect(), result: crc32fast::hash(&done) };
    Ok((done, made))
}

/// What would come of patching `target`, see there
pub fn made(system: &str, target: &Path, hacks: &[(String, PathBuf)]) -> Result<Made, String> {
    can_patch(target)?;
    let made = with_rom(target, |rom| apply(system, rom, hacks).map(|a| a.1));
    made.unwrap_or_else(|| Err(t!("cannot read {file}", file = target.display())))
}

/// The patches' ids, and their CRC32s
pub fn checked(hacks: &[(String, PathBuf)]) -> Result<Vec<(String, u32)>, String> {
    hacks.iter().map(|(id, file)| Ok((id.clone(), sum(&read(id, file)?)))).collect()
}

/// Stores what was downloaded among the user's patches of this game. An archive stays one. Returns the ids of what
/// is in it
pub fn add(dirs: &Dirs, rom: &Path, title: &str, name: &str, data: &[u8]) -> Result<Vec<String>, String> {
    let title: String = title.chars().map(|c| if c == '/' || c.is_control() { '-' } else { c }).take(80).collect();
    let title = title.trim().trim_matches('.').to_string();
    let title = if title.is_empty() { "hack".into() } else { title };
    let own = folder(dirs, rom);
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default().to_string();
    let ext = ext_of(&name);
    if patches::kind(&name).is_none() && !is_archive(&name) {
        return Err(t!("{kind} files are not supported: extract the patch to {folder}", kind = if ext.is_empty() { &name } else { &ext }, folder = own.display()));
    }
    // Another hack may have a file of the same name.
    let is_other = own.join(&name).exists() && std::fs::read(own.join(&name)).is_ok_and(|d| d != data);
    let inside = if is_archive(&name) && !is_other { name.clone() } else { format!("{title}/{name}") };
    let id = format!("{}/{inside}", own.file_name().unwrap_or_default().to_string_lossy());
    if !is_plain(&id) {
        return Err(t!("unsupported file name: {name}", name = name.escape_debug()));
    }
    let file = own.join(&inside);
    let is_new = !file.exists();
    file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| crate::cores::write_atomic(&file, data)).map_err(|e| format!("{}: {e}", file.display()))?;
    let ids: Vec<String> = packed_ids(&id, &file).map_or_else(|| vec![id], |found| found.0.into_iter().map(|i| i.1).collect());
    if ids.is_empty() {
        if is_new {
            let _ = std::fs::remove_file(&file);
        }
        return Err(t!("{name}: no patch in this archive", name));
    }
    Ok(ids)
}

/// Copies one from its server to the user's own. This is how it gets used.
pub fn bring(server: &mut dyn Server, dirs: &Dirs, hack: &Hack) -> Result<(), String> {
    let Some(far) = hack.far.as_ref().filter(|_| is_plain(&hack.id)) else { return Err(t!("not found").into()) };
    let mut data = Vec::new();
    server.read(far, 0, u64::MAX, &mut |b| {
        data.extend_from_slice(b);
        data.len() < 2 << 30
    }).map_err(|e| format!("{}: {e}", hack.id))?;
    let file = dirs.hacks.join(&hack.id);
    file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| crate::cores::write_atomic(&file, &data)).map_err(|e| format!("{}: {e}", file.display()))?;
    if is_archive(&hack.id) && packed(&file).is_empty() {
        let _ = std::fs::remove_file(&file);
        return Err(t!("{name}: no patch in this archive", name = hack.name()));
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::patches::tests::whole_bps;
    use std::fs::{create_dir_all, read, write};
    use std::io::Write;

    pub fn dirs(root: &Path) -> Dirs {
        let p = |n: &str| root.join(n);
        Dirs {
            cores: p("cores"), system: p("system"), saves: p("saves"), secrets: p("secrets.json"), layouts: p("layouts"), mappings: p("mappings"), settings: p("settings.json"),
            states: p("states"), shaders: p("shaders"), cache: p("cache"), kept: p("kept"), hacks: p("hacks"), manuals: p("manuals"),
        }
    }

    pub fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("rfe-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(root.join("roms")).unwrap();
        root
    }

    #[test]
    fn names() {
        for (name, common) in [("Sonic (USA, Europe)", "Sonic"), (" Sonic [T+Fr] (Rev 1) ", "Sonic"), ("[BIOS] A (x (y)) B", "A B"), ("(a) [b]", ""), ("..(a)", ""), ("A) (b", "A")] {
            assert_eq!(base(name), common);
        }
        let dirs = dirs(Path::new("/x"));
        assert_eq!(folder(&dirs, Path::new("/r/Sonic (USA).md")), Path::new("/x/hacks/Sonic"));
        assert_eq!(folder(&dirs, Path::new("/r/(USA).md")), Path::new("/x/hacks/()"));
        assert!(is_named("Sonic (Hard).ips", "Sonic") && !is_named("Sonic 2.ips", "Sonic") && !is_named("Sonic.txt", "Sonic"));
    }

    #[test]
    fn finding() {
        let root = root("hacks");
        let (dirs, rom) = (dirs(&root), root.join("roms/My Game (USA).nes"));
        write(&rom, b"0123").unwrap();
        write(root.join("roms/My Game (USA).ips"), b"PATCH\0\0\0\0\x01aEOF").unwrap();
        write(root.join("roms/My Game 2 (USA).ips"), b"").unwrap();
        write(root.join("roms/My Game.md"), b"").unwrap();
        create_dir_all(root.join("roms/My Game (USA)/more")).unwrap();
        write(root.join("roms/My Game (USA)/Zeta.IPS"), b"PATCH\0\0\0\0\x01zEOF").unwrap();
        write(root.join("roms/My Game (USA)/more/beta.bps"), whole_bps(b"0123", b"beta")).unwrap();
        write(root.join("roms/My Game (USA)/readme.txt"), b"").unwrap();
        create_dir_all(folder(&dirs, &rom)).unwrap();
        write(folder(&dirs, &rom).join("alpha.ups"), b"").unwrap();
        let settings = Settings::new(dirs.settings.clone());
        let ids = |hacks: &[Hack]| hacks.iter().map(|h| h.id.clone()).collect::<Vec<_>>();
        let mut hacks = all(&settings, &dirs, "nes", &rom, &[]);
        assert_eq!(ids(&hacks), ["My Game (USA).ips", "My Game (USA)/more/beta.bps", "My Game (USA)/Zeta.IPS", "My Game/alpha.ups"]);
        assert_eq!((hacks[1].name(), hacks[1].folder()), ("beta.bps", "My Game (USA)/more"));
        assert_eq!(folders(&dirs, &rom, &[]), [root.join("roms/My Game (USA)"), folder(&dirs, &rom)]);
        let far = |id: &str| folders(&dirs, Path::new("ftp://a/b/Other.nes"), &[(id.into(), String::new(), None)]);
        assert_eq!((far("Other [x]/x.ips"), far("Other.ips")), (vec![PathBuf::from("ftp://a/b/Other [x]")], vec![]));
        assert!(active(&settings, &dirs, "nes", &rom).is_empty());

        // The order and what is on stay, whatever comes and goes.
        hacks.swap(0, 3);
        hacks.iter_mut().skip(2).for_each(|h| h.on = true);
        save(&settings, "nes", &rom, &hacks).unwrap();
        write(root.join("roms/My Game (USA)/New.ips"), b"").unwrap();
        std::fs::remove_file(folder(&dirs, &rom).join("alpha.ups")).unwrap();
        let there = [("My Game/far.ips".to_string(), "/x/far.ips".to_string(), None), ("My Game (USA)/Zeta.IPS".to_string(), "/x/Zeta.IPS".to_string(), None)];
        let hacks = all(&settings, &dirs, "nes", &rom, &there);
        assert_eq!(ids(&hacks), ["My Game (USA)/more/beta.bps", "My Game (USA)/Zeta.IPS", "My Game (USA).ips", "My Game (USA)/New.ips", "My Game/far.ips"]);
        assert!(hacks[4].file.is_none() && hacks[1].file.is_some() && hacks[1].far.is_some());
        let on = active(&settings, &dirs, "nes", &rom);
        assert_eq!(on.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["My Game (USA)/Zeta.IPS", "My Game (USA).ips"]);

        // The last one counts.
        let content = patch(Content::of(&rom), "nes", &rom, &on, &dirs.cache).unwrap().0;
        assert_eq!((read(&content.path).unwrap(), content.path.file_name()), (b"a123".to_vec(), rom.file_name()));
        assert_eq!(read(&rom).unwrap(), b"0123");
        let place = content.path.clone();
        drop(content);
        assert!(!place.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn discs() {
        let root = root("hacked-discs");
        let (dirs, cue) = (dirs(&root), root.join("roms/d.cue"));
        write(&cue, "FILE \"d (Track 1).bin\" BINARY\n  TRACK 01 AUDIO\nFILE \"d (Track 2).bin\" BINARY\n  TRACK 02 MODE1/2352\n").unwrap();
        write(root.join("roms/d (Track 1).bin"), b"sound").unwrap();
        write(root.join("roms/d (Track 2).bin"), b"data").unwrap();
        write(root.join("p.bps"), whole_bps(b"data", b"better")).unwrap();
        let hacks = [("p.bps".to_string(), root.join("p.bps"))];
        let content = patch(Content::of(&cue), "segacd", &cue, &hacks, &dirs.cache).unwrap().0;
        let beside = |n: &str| read(content.path.with_file_name(n)).unwrap();
        assert_eq!((beside("d (Track 1).bin"), beside("d (Track 2).bin"), beside("d.cue")), (b"sound".to_vec(), b"better".to_vec(), read(&cue).unwrap()));
        assert_eq!(read(root.join("roms/d (Track 2).bin")).unwrap(), b"data");
        write(root.join("roms/d.gdi"), "3\n1 0 4 2352 a.bin 0\n2 600 0 2352 \"b c.raw\" 0\n3 45000 4 2352 c.bin 0\n").unwrap();
        assert_eq!(tracks(&root.join("roms/d.gdi")).unwrap(), ["c.bin", "a.bin", "b c.raw"]);
        assert!(can_patch(Path::new("a/b.CHD")).is_err() && can_patch(&cue).is_ok());
        write(&cue, "FILE \"../secret\" BINARY\n TRACK 01 MODE1/2352\n").unwrap();
        write(root.join("secret"), b"data").unwrap();
        assert!(patch(Content::of(&cue), "segacd", &cue, &hacks, &dirs.cache).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sums_of_patches() {
        let (a, b) = (whole_bps(b"0123", b"5678"), whole_bps(b"0123", b"567"));
        assert!(crc32fast::hash(&a) == crc32fast::hash(&b) && sum(&a) != sum(&b));
        assert_eq!(sum(b"PATCHEOF"), crc32fast::hash(b"PATCHEOF"));
    }

    #[test]
    fn adding_downloads() {
        let root = root("added-hacks");
        let (dirs, rom) = (dirs(&root), root.join("roms/g.sfc"));
        let settings = Settings::new(dirs.settings.clone());
        let data = zip_of(&[("../../a.ips", b"1"), ("x/b.bps", b"2"), ("y/b.bps", b"3"), ("x/readme.txt", b"caf\xe9\r\n\x07two\n\n"), ("setup.exe", b"")]);
        // It stays an archive. What has an unsafe name in it is left out.
        assert_eq!(add(&dirs, &rom, "A/B: hack", "h.zip", &data).unwrap(), ["g/h.zip/x/b.bps", "g/h.zip/y/b.bps"]);
        assert!(std::fs::read(dirs.hacks.join("g/h.zip")).unwrap() == data && !root.join("a.ips").exists());
        let hacks = all(&settings, &dirs, "snes", &rom, &[]);
        assert_eq!(rows(&hacks), [Row::Pack(0), Row::Hack(0), Row::Hack(1), Row::Text(1, 0)]);
        assert_eq!((hacks[1].texts.as_slice(), text(&hacks[1], 0).unwrap().as_str()), (["x/readme.txt".to_string()].as_slice(), "café\ntwo"));
        // Another one of the same name
        let other = zip_of(&[("c.ips", b"1"), ("Read Me", b"\xff\xfeh\0i\0")]);
        assert_eq!(add(&dirs, &rom, "A/B: hack", "h.zip", &other).unwrap(), ["g/A-B: hack/h.zip"]);
        let mut hacks = all(&settings, &dirs, "snes", &rom, &[]);
        assert_eq!(rows(&hacks), [Row::Hack(0), Row::Text(0, 0), Row::Pack(1), Row::Hack(1), Row::Hack(2), Row::Text(2, 0)]);
        assert_eq!(text(&hacks[0], 0).unwrap(), "hi");
        // A text goes nowhere by itself, but can be moved to.
        assert_eq!((moved(&mut hacks, 1, 0), moved(&mut hacks, 0, 5), hacks[2].id.as_str()), (1, 4, "g/A-B: hack/h.zip"));
        assert_eq!(add(&dirs, &rom, "..", "one.ips", b"1").unwrap(), ["g/hack/one.ips"]);
        assert!(add(&dirs, &rom, "x", "one.rar", b"1").unwrap_err().contains("rar"));
        assert!(add(&dirs, &rom, "x", "none.zip", &zip_of(&[("readme.txt", b"")])).is_err() && !dirs.hacks.join("g/none.zip").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    /// While its server was not asked, the hacks there are not known.
    #[test]
    fn order_without_the_server() {
        let root = root("hack-order");
        let (dirs, rom) = (dirs(&root), PathBuf::from("ftp://a/b/G.nes"));
        create_dir_all(folder(&dirs, &rom)).unwrap();
        write(folder(&dirs, &rom).join("own.ips"), b"PATCHEOF").unwrap();
        let settings = Settings::new(dirs.settings.clone());
        let there: Vec<There> = ["G/a.ips", "G/z.ips"].map(|id| (id.to_string(), format!("/b/{id}"), None)).into();
        let names = |hacks: &[Hack]| hacks.iter().map(|h| h.name().to_string() + if h.on { "+" } else { "" }).collect::<Vec<_>>().join(" ");
        let mut hacks = all(&settings, &dirs, "nes", &rom, &there);
        hacks.sort_by_key(|h| ["z.ips", "own.ips", "a.ips"].iter().position(|n| *n == h.name()));
        save(&settings, "nes", &rom, &hacks).unwrap();
        let mut here = all(&settings, &dirs, "nes", &rom, &[]);
        assert_eq!(names(&here), "own.ips");
        switch(&mut here, 0, true);
        save(&settings, "nes", &rom, &here).unwrap();
        assert_eq!(names(&all(&settings, &dirs, "nes", &rom, &there)), "z.ips own.ips+ a.ips");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bps_first() {
        let root = root("bps-hacks");
        let (dirs, rom, own) = (dirs(&root), root.join("roms/G.sfc"), root.join("roms/G"));
        write(&rom, b"0123").unwrap();
        create_dir_all(own.join("in")).unwrap();
        write(own.join("a.ips"), b"PATCH\0\0\0\0\x01aEOF").unwrap();
        write(own.join("b.bps"), whole_bps(b"0123", b"wxyz")).unwrap();
        write(own.join("in/c.ips"), b"PATCH\0\0\x01\0\x01bEOF").unwrap();
        write(own.join("in/d.bps"), whole_bps(b"other", b"new")).unwrap();
        write(own.join("one.zip"), zip_of(&[("e.bps", &whole_bps(b"0123", b"5678"))])).unwrap();
        write(own.join("two.zip"), zip_of(&[("f.ips", b"PATCHEOF"), ("g.bps", &whole_bps(b"0123", b"none"))])).unwrap();
        let settings = Settings::new(dirs.settings.clone());
        let mut hacks = all(&settings, &dirs, "snes", &rom, &[]);
        let names = |hacks: &[Hack]| hacks.iter().map(|h| h.name().to_string() + if h.on { "+" } else { "" }).collect::<Vec<_>>().join(" ");
        assert_eq!(names(&hacks), "b.bps one.zip d.bps c.ips a.ips g.bps f.ips");
        // Nothing gets above them.
        let mut other = hacks.clone();
        assert_eq!((moved(&mut other, 4, 0), names(&other).as_str()), (2, "b.bps one.zip a.ips d.bps c.ips g.bps f.ips"));
        assert_eq!((moved(&mut other, 1, 0), names(&other).as_str()), (0, "one.zip b.bps a.ips d.bps c.ips g.bps f.ips"));
        // What they are for
        let sums = sums("snes", &target(&rom)).unwrap();
        let fits: Vec<Option<bool>> = hacks.iter().map(|h| wanted(h, &[]).map(|w| sums.fits(w))).collect();
        assert_eq!(fits, [Some(true), Some(true), Some(false), None, None, Some(true), None]);
        // One at a time, and first, wherever it is
        [3, 4, 0, 5].iter().for_each(|n| switch(&mut hacks, *n, true));
        assert_eq!(names(&hacks), "b.bps one.zip d.bps c.ips+ a.ips+ g.bps+ f.ips");
        switch(&mut hacks, 1, true);
        save(&settings, "snes", &rom, &hacks).unwrap();
        let on = active(&settings, &dirs, "snes", &rom);
        assert_eq!(on.iter().map(|h| h.0.as_str()).collect::<Vec<_>>(), ["G/one.zip", "G/in/c.ips", "G/a.ips"]);
        assert_eq!(read(&patch(Content::of(&rom), "snes", &rom, &on, &dirs.cache).unwrap().0.path).unwrap(), b"ab78");
        // Settings from before may have several, and in any order.
        settings.set_list_of_game(&game_key("snes", &rom), HACKS, ["G/a.ips", "G/two.zip/g.bps", "G/b.bps"].map(|f| json!({"file": f, "on": true})).into()).unwrap();
        assert_eq!(active(&settings, &dirs, "snes", &rom).iter().map(|h| h.0.as_str()).collect::<Vec<_>>(), ["G/two.zip/g.bps", "G/a.ips"]);
        assert_eq!(all(&settings, &dirs, "snes", &rom, &[]).iter().filter(|h| h.on && h.bps).count(), 1);
        // On a server
        let (address, _) = Address::parse(&format!("file://{}", rom.display())).unwrap();
        let mut server = remote::connect(&address, &crate::secrets::Secrets { path: dirs.secrets.clone() }, &settings, None).ok().unwrap();
        let far = there(&mut *server, &address).unwrap();
        let of = |id: &str| far.iter().find(|f| f.0 == id).unwrap().2.map(|w| sums.fits(w));
        assert_eq!([of("G/b.bps"), of("G/in/d.bps"), of("G/a.ips"), of("G/one.zip")], [Some(true), Some(false), None, None]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn packed_ones() {
        let root = root("packed-hacks");
        let (dirs, rom, own) = (dirs(&root), root.join("roms/Game (JU) [!].smc"), root.join("roms/Game"));
        write(&rom, b"0123").unwrap();
        create_dir_all(&own).unwrap();
        write(own.join("one.zip"), zip_of(&[("a/One 1.2.ips", b"PATCH\0\0\0\0\x01aEOF"), ("read me.txt", b"")])).unwrap();
        write(own.join("two.zip"), zip_of(&[("x/A.ips", b"PATCH\0\0\x01\0\x01bEOF"), ("y/A.ips", b"PATCH\0\0\x02\0\x01cEOF")])).unwrap();
        write(own.join("none.zip"), zip_of(&[("read me.txt", b"")])).unwrap();
        // That is the ROM and no hack.
        write(root.join("roms/Game (E).zip"), zip_of(&[("Game.ips", b"")])).unwrap();
        let settings = Settings::new(dirs.settings.clone());
        let mut hacks = all(&settings, &dirs, "snes", &rom, &[("Game/two.zip".into(), "/Game/two.zip".into(), None)]);
        assert_eq!(hacks.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["Game/one.zip", "Game/two.zip/x/A.ips", "Game/two.zip/y/A.ips"]);
        assert_eq!(rows(&hacks), [Row::Hack(0), Row::Text(0, 0), Row::Pack(1), Row::Hack(1), Row::Hack(2)]);
        let order = |all: &[Hack]| all.iter().map(|h| h.id.chars().rev().nth(6).unwrap()).collect::<String>();
        let mut other = hacks.clone();
        assert_eq!(order(&other), "exy".replace('e', &order(&hacks[..1])));
        let e = order(&hacks[..1]);
        // The archive goes as a whole, what is in it stays in it. The other one has its text after it.
        assert_eq!((moved(&mut other, 2, 0), order(&other)), (0, format!("xy{e}")));
        assert_eq!((moved(&mut other, 1, 3), order(&other)), (2, format!("yx{e}")));
        assert_eq!((moved(&mut other, 2, 0), order(&other)), (1, format!("xy{e}")));
        assert_eq!((moved(&mut other, 3, 2), order(&other)), (0, format!("{e}xy")));
        assert_eq!((moved(&mut other, 0, 2), order(&other)), (3, format!("xy{e}")));
        hacks[0].on = true;
        hacks[2].on = true;
        save(&settings, "snes", &rom, &hacks).unwrap();
        let on = active(&settings, &dirs, "snes", &rom);
        let content = patch(Content::of(&rom), "snes", &rom, &on, &dirs.cache).unwrap().0;
        assert_eq!(read(&content.path).unwrap(), b"a1c3");
        drop(content);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn on_a_server() {
        let root = root("far-hacks");
        let (dirs, folder) = (dirs(&root), root.join("roms/g"));
        create_dir_all(folder.join("in")).unwrap();
        write(root.join("roms/g.sfc"), b"0").unwrap();
        write(root.join("roms/g.ips"), b"1").unwrap();
        write(folder.join("in/h.ips"), b"2").unwrap();
        write(folder.join("p.zip"), zip_of(&[("h.ips", b"3")])).unwrap();
        write(folder.join("q.zip"), zip_of(&[("h.txt", b"3")])).unwrap();
        let (address, _) = Address::parse(&format!("file://{}", root.join("roms/g.sfc").display())).unwrap();
        let rom = address.to_path();
        let settings = Settings::new(dirs.settings.clone());
        let mut server = remote::connect(&address, &crate::secrets::Secrets { path: dirs.secrets.clone() }, &settings, None).ok().unwrap();
        let warm = crate::warm::Warm::new(&dirs, 0);
        let found = there(&mut *server, &address).unwrap();
        let hacks = all(&settings, &dirs, "snes", &rom, &found);
        assert_eq!(hacks.iter().map(|h| (h.id.as_str(), h.file.is_some())).collect::<Vec<_>>(), [("g.ips", false), ("g/in/h.ips", false), ("g/p.zip", false), ("g/q.zip", false)]);
        bring(&mut *server, &dirs, &hacks[2]).unwrap();
        assert!(bring(&mut *server, &dirs, &hacks[3]).is_err());
        assert!(dirs.hacks.join("g/p.zip").is_file() && !dirs.hacks.join("g/q.zip").exists());
        bring(&mut *server, &dirs, &hacks[1]).unwrap();
        let mut hacks = all(&settings, &dirs, "snes", &rom, &found);
        assert_eq!(read(hacks[1].file.as_ref().unwrap()).unwrap(), b"2");
        hacks[1].on = true;
        save(&settings, "snes", &rom, &hacks).unwrap();
        // What is played is its copy, which has the same name.
        assert_eq!(active(&settings, &dirs, "snes", &root.join("cache/g.sfc")).len(), 1);
        // It stays, whatever becomes of the copies of games.
        let copy = warm.place(&address);
        create_dir_all(copy.parent().unwrap()).unwrap();
        write(&copy, b"0").unwrap();
        create_dir_all(dirs.manuals.join("g")).unwrap();
        write(dirs.manuals.join("g/m.pdf"), b"%PDF-").unwrap();
        warm.forget(&rom).unwrap();
        warm.clean();
        assert!(!copy.exists() && dirs.manuals.join("g/m.pdf").is_file());
        assert_eq!(active(&settings, &dirs, "snes", &rom), [("g/in/h.ips".to_string(), dirs.hacks.join("g/in/h.ips"))]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
