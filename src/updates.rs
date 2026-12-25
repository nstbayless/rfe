//! Copies of games whose files are others on the server now. A search finds them: it sees the sizes and times
//! of all files there, also those that a sheet names.
use crate::cores::{write_atomic, Dirs};
use crate::remote::{Address, Item};
use crate::warm::Warm;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A game, and what its files are on the server
pub type Found = (PathBuf, Vec<(PathBuf, u64, u64)>);

fn file(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("updates.json")
}

fn load(dirs: &Dirs) -> BTreeMap<PathBuf, Vec<(PathBuf, u64, u64)>> {
    let all: Value = std::fs::read(file(dirs)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    let part = |p: &Value| Some((p[0].as_str()?.into(), p[1].as_u64()?, p[2].as_u64()?));
    all.as_object().into_iter().flatten().map(|(game, parts)| (game.into(), parts.as_array().into_iter().flatten().filter_map(part).collect())).collect()
}

/// What a search of these folders has found. Of those that it could not read, what was known stays.
pub fn set(dirs: &Dirs, folders: &[PathBuf], closed: &[PathBuf], found: Vec<Found>) -> Result<(), String> {
    let mut all = load(dirs);
    let before = all.clone();
    all.retain(|g, _| !folders.iter().any(|f| g.starts_with(f)) || closed.iter().any(|c| g.starts_with(c)));
    all.extend(found);
    if all == before {
        return Ok(());
    }
    let text: serde_json::Map<String, Value> = all.iter().map(|(g, parts)| {
        (g.to_string_lossy().into_owned(), parts.iter().map(|(p, size, time)| json!([p.to_string_lossy(), size, time])).collect())
    }).collect();
    write_atomic(&file(dirs), Value::from(text).to_string().as_bytes()).map_err(|e| e.to_string())
}

/// Looks at the copy itself, as it may be a newer one by now.
fn is_old(warm: &Warm, game: &Path, parts: &[(PathBuf, u64, u64)]) -> bool {
    let has = |(path, size, time): &(PathBuf, u64, u64)| Address::of(path).is_none_or(|a| warm.has_beside(game, &a, &Item { name: String::new(), folder: false, size: *size, time: *time }));
    warm.is_here(game) && !parts.iter().all(has)
}

/// Is there a copy of this game, and another version of it on the server?
pub fn is_outdated(dirs: &Dirs, game: &Path) -> bool {
    load(dirs).get(game).is_some_and(|parts| is_old(&Warm::new(dirs, 0), game, parts))
}

/// All of these
pub fn outdated(dirs: &Dirs) -> Vec<PathBuf> {
    let warm = Warm::new(dirs, 0);
    load(dirs).into_iter().filter(|(game, parts)| is_old(&warm, game, parts)).map(|g| g.0).collect()
}
