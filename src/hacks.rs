//! The patches there are for a game, which of them are on and in which order, and applying them before it starts.
use crate::content::Content;
use crate::cores::Dirs;
use crate::patches;
use crate::remote::{self, Address, Failure, Server};
use crate::settings::{game_key, Settings};
use gamechecker::readers::ext_of;
use memmap2::Mmap;
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hack {
    /// Its name, after that of the folder within the game's that it is in, if any
    pub id: String,
    pub on: bool,
    /// Where it is. None: only on the server
    pub file: Option<PathBuf>,
    /// Its path there
    pub far: Option<String>,
}

impl Hack {
    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or_default()
    }

    pub fn folder(&self) -> &str {
        self.id.rsplit_once('/').map_or("", |i| i.0)
    }
}

/// How deep within a game's folder they are looked for, and how many of them there can be
const DEPTH: usize = 3;
const MOST: usize = 500;

const HACKS: &str = "hacks";

pub fn has_any(system: &str) -> bool {
    system != "arcade"
}

fn stem(rom: &Path) -> String {
    rom.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// The game's own folder among the user's data
pub fn folder(dirs: &Dirs, rom: &Path) -> PathBuf {
    dirs.hacks.join(stem(rom))
}

/// The one next to it, and what else may be there. None: it is on a server.
fn beside(rom: &Path) -> Option<(PathBuf, PathBuf)> {
    let parent = rom.parent().filter(|_| !remote::is_remote(rom))?;
    Some((parent.to_path_buf(), parent.join(stem(rom))))
}

/// The folders of the game's that there are. `there`: the patches on its server
pub fn folders(dirs: &Dirs, rom: &Path, there: &[(String, String)]) -> Vec<PathBuf> {
    let near = rom.parent().unwrap_or(Path::new("")).join(stem(rom));
    let is_there = if remote::is_remote(rom) {
        let own = format!("/{}/", stem(rom));
        // Next to the ROM a patch has no more than its name.
        there.iter().any(|(id, path)| path.strip_suffix(id.as_str()).is_some_and(|p| p.ends_with(&own)))
    } else {
        near.is_dir()
    };
    let own = folder(dirs, rom);
    let has_own = own.is_dir();
    is_there.then_some(near).into_iter().chain(has_own.then_some(own)).collect()
}

fn is_plain(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(char::is_control) && id.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn collect(folder: &Path, before: &str, depth: usize, all: &mut Vec<(String, PathBuf)>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        let id = if before.is_empty() { name } else { format!("{before}/{name}") };
        if all.len() >= MOST || !is_plain(&id) {
            continue;
        }
        if path.is_dir() {
            if depth > 1 {
                collect(&path, &id, depth - 1, all);
            }
        } else if patches::kind(&id).is_some() && !all.iter().any(|a| a.0 == id) {
            all.push((id, path));
        }
    }
}

fn here(dirs: &Dirs, rom: &Path) -> Vec<(String, PathBuf)> {
    let mut all = Vec::new();
    if let Some((parent, own)) = beside(rom) {
        let stem = stem(rom);
        for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if patches::kind(&name).is_some() && name.rsplit_once('.').is_some_and(|n| n.0 == stem) {
                all.push((name, entry.path()));
            }
        }
        collect(&own, "", DEPTH, &mut all);
    }
    collect(&folder(dirs, rom), "", DEPTH, &mut all);
    all
}

/// The same on the game's server: what they are called, and their paths there
pub fn there(server: &mut dyn Server, address: &Address) -> Result<Vec<(String, String)>, Failure> {
    let parent = remote::parent(&address.path);
    let stem = stem(Path::new(&address.path));
    let mut all = Vec::new();
    let mut folders = Vec::new();
    for item in server.list(parent)? {
        let path = remote::join(parent, &item.name);
        if item.folder {
            if item.name == stem {
                folders.push((String::new(), path, DEPTH));
            }
        } else if patches::kind(&item.name).is_some() && item.name.rsplit_once('.').is_some_and(|n| n.0 == stem) {
            all.push((item.name, path));
        }
    }
    while let Some((before, folder, depth)) = folders.pop() {
        for item in server.list(&folder)? {
            let id = if before.is_empty() { item.name.clone() } else { format!("{before}/{}", item.name) };
            let path = remote::join(&folder, &item.name);
            if !is_plain(&id) || all.len() >= MOST {
                continue;
            }
            if item.folder {
                if depth > 1 && folders.len() < MOST {
                    folders.push((id, path, depth - 1));
                }
            } else if patches::kind(&id).is_some() {
                all.push((id, path));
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
pub fn all(settings: &Settings, dirs: &Dirs, system: &str, rom: &Path, there: &[(String, String)]) -> Vec<Hack> {
    let mut found: Vec<Hack> = here(dirs, rom).into_iter().map(|(id, file)| Hack { id, file: Some(file), ..Default::default() }).collect();
    for (id, path) in there {
        match found.iter_mut().find(|h| h.id == *id) {
            Some(hack) => hack.far = Some(path.clone()),
            None => found.push(Hack { id: id.clone(), far: Some(path.clone()), ..Default::default() }),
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
    all
}

pub fn save(settings: &Settings, system: &str, rom: &Path, hacks: &[Hack]) -> Result<(), String> {
    let list = hacks.iter().map(|h| json!({"file": h.id, "on": h.on})).collect();
    settings.set_list_of_game(&game_key(system, rom), HACKS, list)
}

/// "2/3 applied", or nothing if there are none
pub fn applied(on: usize, all: usize) -> String {
    if all == 0 { String::new() } else { t!("{on}/{all} applied", on, all) }
}

/// Those that are on and here, with their files
pub fn active(settings: &Settings, dirs: &Dirs, system: &str, rom: &Path) -> Vec<(String, PathBuf)> {
    if !has_any(system) {
        return Vec::new();
    }
    let own = folder(dirs, rom);
    let find = |id: String| {
        let near = beside(rom).into_iter().flat_map(|(parent, own)| [Some(parent).filter(|_| !id.contains('/') && id.rsplit_once('.').is_some_and(|n| n.0 == stem(rom))), Some(own)]).flatten();
        let file = near.chain([own.clone()]).map(|f| f.join(&id)).find(|f| f.is_file())?;
        Some((id, file))
    };
    chosen(settings, &game_key(system, rom)).into_iter().filter(|h| h.1 && is_plain(&h.0)).filter_map(|h| find(h.0)).collect()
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
pub fn patch(mut content: Content, system: &str, rom: &Path, hacks: &[(String, PathBuf)], cache: &Path) -> Result<Content, String> {
    can_patch(&content.path)?;
    let sheet = tracks(&content.path);
    let folder = content.path.parent().unwrap_or(Path::new("/")).to_path_buf();
    let target = match &sheet {
        Some(files) => folder.join(&files[0]),
        None => content.path.clone(),
    };
    let source = open(&target)?;
    // What it becomes, and what another patch is applied to meanwhile
    let needed = source.len() as u64 * if hacks.len() > 1 { 2 } else { 1 } + (64 << 20);
    if free_memory().is_some_and(|free| free < needed) {
        return Err(t!("Not enough memory to patch this game: {n} MiB required", n = needed >> 20));
    }
    let mut all = Vec::new();
    for (id, file) in hacks {
        all.push((id.clone(), std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?));
    }
    let done = patches::apply_all(system, &source, &all)?;
    drop(all);
    let place = content.place(cache)?.join("patched");
    let fail = |e: std::io::Error| format!("{}: {e}", place.display());
    std::fs::create_dir_all(&place).map_err(fail)?;
    // As the game is called, so that cores that keep saves by themselves find them
    let ext = content.path.extension().unwrap_or_default().to_os_string();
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
    Ok(content)
}

/// Takes the patches out of what was downloaded into a folder of the game's. Their ids
pub fn unpack(dirs: &Dirs, rom: &Path, title: &str, name: &str, data: &[u8]) -> Result<Vec<String>, String> {
    let title: String = title.chars().map(|c| if c == '/' || c.is_control() { '-' } else { c }).take(80).collect();
    let title = title.trim().trim_matches('.').to_string();
    let title = if title.is_empty() { "hack".into() } else { title };
    let place = folder(dirs, rom).join(&title);
    let base = |name: &str| name.rsplit(['/', '\\']).next().unwrap_or_default().to_string();
    let store = |name: &str, data: &[u8]| -> Result<String, String> {
        let id = format!("{title}/{name}");
        if !is_plain(&id) {
            return Err(t!("unsupported file name: {name}", name = name.escape_debug()));
        }
        std::fs::create_dir_all(&place).and_then(|()| crate::cores::write_atomic(&place.join(name), data)).map_err(|e| format!("{}: {e}", place.display()))?;
        Ok(id)
    };
    let name = base(name);
    if patches::kind(&name).is_some() {
        return Ok(vec![store(&name, data)?]);
    }
    let ext = ext_of(&name);
    if ext != "zip" && ext != "7z" {
        return Err(t!("{kind} files are not supported: extract the patch to {folder}", kind = if ext.is_empty() { &name } else { &ext }, folder = folder(dirs, rom).display()));
    }
    let packed = dirs.cache.join(format!("download-{}.{ext}", std::process::id()));
    std::fs::create_dir_all(&dirs.cache).and_then(|()| std::fs::write(&packed, data)).map_err(|e| format!("{}: {e}", packed.display()))?;
    let result = (|| {
        let entries = gamechecker::readers::archive_entries(&packed).ok_or(t!("cannot read the archive"))?;
        let mut ids: Vec<String> = Vec::new();
        for entry in entries.iter().filter(|e| patches::kind(&e.name).is_some() && !e.name.contains("__MACOSX") && e.size < 2 << 30).take(MOST) {
            let mut data = Vec::new();
            entry.stream(&mut |b| data.extend_from_slice(b)).map_err(|e| t!("unpacking {file}: {e}", file = entry.name, e))?;
            // Two of the same name may be in different folders of the archive.
            let whole = entry.name.trim_matches('/').replace(['/', '\\'], " - ");
            let short = base(&entry.name);
            let twice = entries.iter().filter(|e| base(&e.name) == short).count() > 1;
            ids.push(store(if twice { &whole } else { &short }, &data)?);
        }
        if ids.is_empty() { Err(t!("{name}: no patch in this archive", name)) } else { Ok(ids) }
    })();
    let _ = std::fs::remove_file(&packed);
    result
}

/// Copies one from its server to the user's own. This is how it gets used.
pub fn bring(server: &mut dyn Server, dirs: &Dirs, rom: &Path, hack: &Hack) -> Result<(), String> {
    let Some(far) = hack.far.as_ref().filter(|_| is_plain(&hack.id)) else { return Err(t!("not found").into()) };
    let mut data = Vec::new();
    server.read(far, 0, u64::MAX, &mut |b| {
        data.extend_from_slice(b);
        data.len() < 2 << 30
    }).map_err(|e| format!("{}: {e}", hack.id))?;
    let file = folder(dirs, rom).join(&hack.id);
    file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| crate::cores::write_atomic(&file, &data)).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patches::tests::whole_bps;
    use std::fs::{create_dir_all, read, write};

    fn dirs(root: &Path) -> Dirs {
        let p = |n: &str| root.join(n);
        Dirs {
            cores: p("cores"), system: p("system"), saves: p("saves"), secrets: p("secrets.json"), layouts: p("layouts"), mappings: p("mappings"), settings: p("settings.json"),
            states: p("states"), shaders: p("shaders"), cache: p("cache"), kept: p("kept"), hacks: p("hacks"),
        }
    }

    fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("rfe-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(root.join("roms")).unwrap();
        root
    }

    #[test]
    fn finding() {
        let root = root("hacks");
        let (dirs, rom) = (dirs(&root), root.join("roms/My Game (USA).nes"));
        write(&rom, b"0123").unwrap();
        write(root.join("roms/My Game (USA).ips"), b"PATCH\0\0\0\0\x01aEOF").unwrap();
        write(root.join("roms/My Game (Japan).ips"), b"").unwrap();
        create_dir_all(root.join("roms/My Game (USA)/more")).unwrap();
        write(root.join("roms/My Game (USA)/Zeta.IPS"), b"PATCH\0\0\0\0\x01zEOF").unwrap();
        write(root.join("roms/My Game (USA)/more/beta.bps"), whole_bps(b"0123", b"beta")).unwrap();
        write(root.join("roms/My Game (USA)/readme.txt"), b"").unwrap();
        create_dir_all(folder(&dirs, &rom)).unwrap();
        write(folder(&dirs, &rom).join("alpha.ups"), b"").unwrap();
        let settings = Settings::new(dirs.settings.clone());
        let ids = |hacks: &[Hack]| hacks.iter().map(|h| h.id.clone()).collect::<Vec<_>>();
        let mut hacks = all(&settings, &dirs, "nes", &rom, &[]);
        assert_eq!(ids(&hacks), ["alpha.ups", "more/beta.bps", "My Game (USA).ips", "Zeta.IPS"]);
        assert_eq!((hacks[1].name(), hacks[1].folder()), ("beta.bps", "more"));
        assert_eq!(folders(&dirs, &rom, &[]), [root.join("roms/My Game (USA)"), folder(&dirs, &rom)]);
        let far = |path: &str| folders(&dirs, Path::new("ftp://a/b/Other.nes"), &[("x.ips".into(), path.into())]);
        assert_eq!((far("/b/Other/x.ips"), far("/b/x.ips")), (vec![PathBuf::from("ftp://a/b/Other")], vec![]));
        assert!(active(&settings, &dirs, "nes", &rom).is_empty());

        // The order and what is on stay, whatever comes and goes.
        hacks.swap(2, 3);
        hacks.iter_mut().skip(2).for_each(|h| h.on = true);
        save(&settings, "nes", &rom, &hacks).unwrap();
        write(root.join("roms/My Game (USA)/New.ips"), b"").unwrap();
        std::fs::remove_file(folder(&dirs, &rom).join("alpha.ups")).unwrap();
        let there = [("far.ips".to_string(), "/x/far.ips".to_string()), ("Zeta.IPS".to_string(), "/x/Zeta.IPS".to_string())];
        let hacks = all(&settings, &dirs, "nes", &rom, &there);
        assert_eq!(ids(&hacks), ["more/beta.bps", "Zeta.IPS", "My Game (USA).ips", "far.ips", "New.ips"]);
        assert!(hacks[3].file.is_none() && hacks[1].file.is_some() && hacks[1].far.is_some());
        let on = active(&settings, &dirs, "nes", &rom);
        assert_eq!(on.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["Zeta.IPS", "My Game (USA).ips"]);

        // The last one counts.
        let content = patch(Content::of(&rom), "nes", &rom, &on, &dirs.cache).unwrap();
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
        let content = patch(Content::of(&cue), "segacd", &cue, &hacks, &dirs.cache).unwrap();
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
    fn unpacking() {
        use std::io::Write;
        let root = root("unpacked-hacks");
        let (dirs, rom) = (dirs(&root), root.join("roms/g.sfc"));
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for name in ["../../a.ips", "x/b.bps", "y/b.bps", "readme.txt"] {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(name.as_bytes()).unwrap();
        }
        let data = z.finish().unwrap().into_inner();
        let ids = unpack(&dirs, &rom, "A/B: hack", "h.zip", &data).unwrap();
        assert_eq!(ids, ["A-B: hack/a.ips", "A-B: hack/x - b.bps", "A-B: hack/y - b.bps"]);
        assert_eq!(all(&Settings::new(dirs.settings.clone()), &dirs, "snes", &rom, &[]).len(), 3);
        assert!(!root.join("a.ips").exists() && dirs.cache.read_dir().unwrap().next().is_none());
        assert_eq!(unpack(&dirs, &rom, "..", "one.ips", b"1").unwrap(), ["hack/one.ips"]);
        assert!(unpack(&dirs, &rom, "x", "one.rar", b"1").unwrap_err().contains("rar"));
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
        let (address, _) = Address::parse(&format!("file://{}", root.join("roms/g.sfc").display())).unwrap();
        let rom = address.to_path();
        let settings = Settings::new(dirs.settings.clone());
        let mut server = remote::connect(&address, &crate::secrets::Secrets { path: dirs.secrets.clone() }, &settings, None).ok().unwrap();
        let found = there(&mut *server, &address).unwrap();
        let hacks = all(&settings, &dirs, "snes", &rom, &found);
        assert_eq!(hacks.iter().map(|h| (h.id.as_str(), h.file.is_some())).collect::<Vec<_>>(), [("g.ips", false), ("in/h.ips", false)]);
        bring(&mut *server, &dirs, &rom, &hacks[1]).unwrap();
        let mut hacks = all(&settings, &dirs, "snes", &rom, &found);
        assert_eq!(read(hacks[1].file.as_ref().unwrap()).unwrap(), b"2");
        hacks[1].on = true;
        save(&settings, "snes", &rom, &hacks).unwrap();
        // What is played is its copy, which has the same name.
        assert_eq!(active(&settings, &dirs, "snes", &root.join("cache/g.sfc")).len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
