//! Where the files on a disc are in the files that the disc is stored as, and in which order they are worth being
//! fetched before anyone has asked for them. For all kinds of discs and images: gamechecker, which knows these, is
//! asked for the first and the last byte of each file, and it is seen where it looks for them.
use crate::partial::BLOCK;
use crate::stream::Reader;
use gamechecker::contents::{Contents, Item};
use gamechecker::readers::{ext_of, Place, Source};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// Which file of the image, the first block, and the one after the last
pub type Extent = (usize, u64, u64);

/// What games read bit by bit while they play it, rather than whole before they need it: films and music.
/// And what they have no use for at all, but was left on the disc
const STREAMED: [&str; 36] = [
    "ast", "thp", "adp", "hps", "brstm", "bcstm", "bfstm", "dtk", "str", "xa", "pss", "pmf", "at3", "sfd", "mpg", "mpeg", "m1v", "m2v", "ipu", "bik", "smk", "avi", "wmv", "wma", "xmv", "ads", "ss2", "da", "cpk", "moflex", "bcwav", "map", "sym", "elf", "dbg", "lst",
];
/// Larger ones are read like that, whatever they are.
const LARGE: u64 = 24 << 20;
/// So much of a streamed file is read early: what it is
const HEAD: u64 = 2;
/// With more files than this it would take too long.
const MOST: usize = 20_000;

/// A file on the disc
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub first: u64,
    pub end: u64,
    pub folder: usize,
    pub streamed: bool,
}

#[derive(Debug, Default)]
pub struct Chart {
    /// Those in each file of the image, in the order they are there
    pieces: HashMap<usize, Vec<Piece>>,
    /// What is worth being fetched, the best first
    pub order: Vec<Extent>,
    /// Where much of that is close together
    good: Vec<Extent>,
    /// Blocks between two files that are rather fetched than left out, as that would be two requests
    gap: u64,
}

/// Those that are next to each other become one. What is between them is never more than what they are.
fn joined(mut all: Vec<Extent>, gap: u64) -> Vec<Extent> {
    all.sort();
    let mut out: Vec<Extent> = Vec::new();
    for e in all {
        match out.last_mut().filter(|l| l.0 == e.0 && e.1 <= l.2 + gap.min((e.2 - e.1 + l.2 - l.1).max(4))) {
            Some(last) => last.2 = last.2.max(e.2),
            None => out.push(e),
        }
    }
    out
}

impl Chart {
    /// `files`: with the folder each is in, its extension, and its size; `wait`: how many bytes could come while one
    /// waits for the answer to a request
    fn of(files: Vec<(Extent, usize, String, u64)>, wait: u64) -> Chart {
        let wait = (wait / BLOCK).max(4);
        let mut chart = Chart { gap: (wait / 2).clamp(4, 128), ..Default::default() };
        // Files of the same kind in the same folder: the more there are, the less likely it is that one is needed.
        let mut kinds: HashMap<(usize, String, bool), Vec<Extent>> = HashMap::new();
        for ((file, first, end), folder, ext, size) in files {
            let streamed = size > LARGE || STREAMED.contains(&ext.as_str());
            chart.pieces.entry(file).or_default().push(Piece { first, end, folder, streamed });
            kinds.entry((folder, ext, streamed)).or_default().push((file, first, if streamed { end.min(first + HEAD) } else { end }));
        }
        chart.pieces.values_mut().for_each(|p| p.sort_by_key(|p| (p.first, p.end)));
        // What is won with one that is needed: a wait, and the time that it takes itself
        let mut all: Vec<(Extent, f64)> = kinds.into_iter().filter(|((.., streamed), all)| !streamed || all.len() <= 4).flat_map(|(_, all)| {
            let likely = (all.len() as f64).powf(-1.5);
            all.into_iter().map(move |e| (e, likely * (wait + e.2 - e.1) as f64))
        }).collect();
        all.sort_by_key(|(e, _)| *e);
        // A request costs time too, about as much as it takes to get this many blocks.
        let worth = |won: f64, blocks: u64| won / (blocks as f64 + 0.7 * wait as f64);
        let is_good = |(e, won): &(Extent, f64)| *won / (e.2 - e.1 + wait / 8) as f64 > 0.1;
        chart.good = joined(all.iter().filter(|a| is_good(a)).map(|a| a.0).collect(), chart.gap);
        // They are fetched in parts, so that those that are at it do not all have a lot to do.
        let mut parts: Vec<(Extent, f64)> = Vec::new();
        for one in all {
            let ((file, first, end), won) = one;
            let together = is_good(&one) && chart.good.iter().any(|g| g.0 == file && g.1 <= first && end <= g.2);
            match parts.last_mut().filter(|(l, _)| together && chart.good.iter().any(|g| g.0 == l.0 && l.0 == file && g.1 <= l.1 && end <= g.2) && end - l.1 <= wait) {
                Some((last, sum)) => (last.2, *sum) = (last.2.max(end), *sum + won),
                None => parts.push(((file, first, end), won)),
            }
        }
        parts.sort_by(|a, b| worth(b.1, b.0.2 - b.0.1).total_cmp(&worth(a.1, a.0.2 - a.0.1)).then(a.0.cmp(&b.0)));
        chart.order = parts.into_iter().map(|p| p.0).collect();
        chart
    }

    /// The end of the area behind this block in which most is worth being fetched. None: there is none.
    pub fn good_from(&self, file: usize, block: u64) -> Option<u64> {
        self.good.iter().find(|g| g.0 == file && g.1 <= block + self.gap && block < g.2).map(|g| g.2)
    }

    /// The file on the disc that this block is of, and its number
    pub fn piece(&self, file: usize, block: u64) -> Option<(usize, &Piece)> {
        let all = self.pieces.get(&file)?;
        // Where two share a block it is the later one, whose rest is still to come.
        let i = all.partition_point(|p| p.first <= block).checked_sub(1)?;
        all.get(i).filter(|p| block < p.end).map(|p| (i, p))
    }

    /// Where the next file after this block begins, if it is in none
    pub fn next(&self, file: usize, block: u64) -> u64 {
        self.pieces.get(&file).and_then(|p| p.get(p.partition_point(|p| p.first <= block))).map_or(u64::MAX, |p| p.first)
    }

    /// The others in the folder of this one, those behind it first, if they are not more than `most` blocks
    pub fn folder(&self, file: usize, piece: usize, most: u64) -> Vec<Extent> {
        let Some(this) = self.pieces.get(&file).and_then(|p| p.get(piece)) else { return Vec::new() };
        let all: Vec<Extent> = self.pieces.iter().flat_map(|(f, p)| p.iter().filter(|p| p.folder == this.folder && !p.streamed).map(|p| (*f, p.first, p.end))).collect();
        if all.iter().map(|e| e.2 - e.1).sum::<u64>() > most {
            return Vec::new();
        }
        let (before, after): (Vec<_>, Vec<_>) = all.into_iter().partition(|e| (e.0, e.1) < (file, this.first));
        [joined(after, self.gap), joined(before, self.gap)].concat()
    }
}

/// Passes reads on, until `asks` is set: then it only notes where they are, unless that is here already. For the
/// rest there are bytes that can not be taken for anything: some do not take well to getting fewer than they asked for.
struct Probe {
    reader: Reader,
    asks: Arc<AtomicBool>,
    last: Arc<Mutex<Option<(usize, u64)>>>,
}

impl Source for Probe {
    fn read_at(&self, off: u64, n: usize) -> Vec<u8> {
        if self.asks.load(Relaxed) {
            *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some((self.reader.file(), off));
            if !self.reader.is_here(off, n as u64) {
                return vec![1; (n as u64).min(self.reader.size().saturating_sub(off)) as usize];
            }
        }
        self.reader.read_at(off, n)
    }

    fn chunks(&self, off: u64, n: u64, f: &mut dyn FnMut(&[u8])) -> std::io::Result<()> {
        if self.asks.load(Relaxed) {
            f(&self.read_at(off, n.min(1 << 20) as usize));
            return Ok(());
        }
        self.reader.chunks(off, n, f)
    }
}

thread_local! {
    /// Does it not matter if this thread panics now?
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `find`: a file that is streamed, if this is one. None: it can not be told what is on the disc.
pub fn draw(system: &str, disc: &Path, wait: &dyn Fn() -> u64, find: &dyn Fn(&Path) -> Option<Reader>) -> Option<Chart> {
    if system == "3ds" {
        // Its files are as they are, and never in several.
        let reader = find(disc)?;
        let (file, all) = (reader.file(), crate::cartridge::files(&reader, reader.size())?);
        return (all.len() <= MOST).then(|| Chart::of(all.into_iter().map(|f| ((file, f.at / BLOCK, (f.at + f.size - 1) / BLOCK + 1), f.folder, ext_of(&f.name), f.size)).collect(), wait()));
    }
    let (asks, last) = (Arc::new(AtomicBool::new(false)), Arc::default());
    let contents = Contents::open(system, disc, &|path| match find(path) {
        Some(reader) => {
            let size = reader.size();
            Place::Far(Arc::new(Probe { reader, asks: asks.clone(), last: Arc::clone(&last) }), size)
        }
        None => Place::File(path.into()),
    })?;
    let mut all: Vec<(usize, Item, usize)> = Vec::new();
    let mut folders: Vec<(usize, Option<Item>)> = (0..contents.parts().len()).map(|p| (p, None)).collect();
    let mut at = 0;
    while let Some((part, folder)) = folders.get(at).cloned() {
        for item in contents.list(part, folder.as_ref()) {
            if item.folder {
                folders.push((part, Some(item)));
            } else if item.size > 0 {
                all.push((part, item, at));
            }
        }
        at += 1;
        if all.len() > MOST || folders.len() > MOST {
            return None;
        }
    }
    asks.store(true, Relaxed);
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let usual = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| if !QUIET.get() { usual(info) }));
    });
    let place = |part: usize, item: &Item, at: u64| {
        last.lock().unwrap_or_else(|e| e.into_inner()).take();
        // nod panics if it is to read again what it had before a read that failed.
        QUIET.set(true);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| contents.read(part, item, at, 1)));
        QUIET.set(false);
        *last.lock().unwrap_or_else(|e| e.into_inner())
    };
    let files = all.iter().filter_map(|(part, item, folder)| {
        let (file, from) = place(*part, item, 0)?;
        let to = place(*part, item, item.size - 1).filter(|t| t.0 == file && t.1 >= from)?.1;
        Some(((file, from / BLOCK, to / BLOCK + 1), *folder, ext_of(&item.name), item.size))
    }).collect();
    Some(Chart::of(files, wait()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = (1 << 20) / BLOCK;

    fn file(first: u64, blocks: u64, folder: usize, ext: &str) -> (Extent, usize, String, u64) {
        ((0, first, first + blocks), folder, ext.into(), blocks * BLOCK)
    }

    #[test]
    fn what_is_likely_first() {
        // Fifty courses, as much music, a film, and what is one of a kind
        let mut all: Vec<_> = (0..50).map(|n| file(100 * MB + n * 2 * MB, 2 * MB, 1, "arc")).collect();
        all.extend((0..50).map(|n| file(300 * MB + n * 6 * MB, 6 * MB, 2, "ast")));
        all.push(file(700 * MB, 70 * MB, 3, "thp"));
        all.push(file(800 * MB, 3 * MB, 0, "arc"));
        all.push(file(803 * MB, 1, 4, "arc"));
        let chart = Chart::of(all, 8 << 20);
        // Both at once, as they are next to each other
        assert_eq!(chart.order[0], (0, 800 * MB, 803 * MB + 1));
        assert!(chart.order[1] == (0, 700 * MB, 700 * MB + HEAD) && chart.order.len() > 10);
        assert!(chart.order[2..].iter().all(|e| (100 * MB..200 * MB).contains(&e.1)), "{:?}", chart.order);
        assert_eq!((chart.good_from(0, 801 * MB), chart.good_from(0, 400 * MB)), (Some(803 * MB + 1), None));
        assert!(chart.piece(0, 710 * MB).unwrap().1.streamed && !chart.piece(0, 802 * MB).unwrap().1.streamed);
        assert!(chart.piece(0, 5).is_none() && chart.piece(1, 5).is_none() && chart.piece(0, 900 * MB).is_none());
        assert_eq!((chart.next(0, 5), chart.next(0, 799 * MB), chart.next(0, 850 * MB)), (100 * MB, 800 * MB, u64::MAX));
        // Folders with a lot in them stay out.
        let course = chart.piece(0, 104 * MB).unwrap().0;
        assert!(chart.folder(0, course, 16 * MB).is_empty() && !chart.folder(0, course, 100 * MB).is_empty());
    }

    #[test]
    fn folders_from_where_was_read() {
        let chart = Chart::of(vec![file(0, 10, 1, "a"), file(10, 10, 1, "b"), file(20, 10, 1, "c"), file(400, 10, 1, "d"), file(30, 10, 2, "a")], 1 << 20);
        assert_eq!(chart.folder(0, 1, 100), [(0, 10, 30), (0, 400, 410), (0, 0, 10)]);
    }
}
