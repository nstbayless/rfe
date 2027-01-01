//! The files in a Nintendo 3DS game (.3ds, .cci, .cxi), for `chart`. Only in those that are not encrypted, as others
//! cannot be played either.
use gamechecker::readers::Source;

const UNIT: u64 = 0x200;
/// So large a table of names is not to be waited for.
const MOST: u64 = 16 << 20;
const NONE: u32 = u32::MAX;

/// Where it is in the game
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub name: String,
    pub at: u64,
    pub size: u64,
    /// A number for the folder it is in
    pub folder: usize,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// None: it is no such game, or encrypted.
pub fn files(game: &dyn Source, size: u64) -> Option<Vec<File>> {
    let read = |at: u64, n: usize| Some(game.read_at(at, n)).filter(|d| d.len() == n);
    let head = read(0, UNIT as usize)?;
    // A cartridge's image has partitions, of which the first is the game.
    let start = if head[0x100..0x104] == *b"NCSD" { u32_at(&head, 0x120)? as u64 * UNIT } else { 0 };
    let head = read(start, UNIT as usize)?;
    if head[0x100..0x104] != *b"NCCH" || head[0x18F] & 4 == 0 {
        return None;
    }
    let mut all = Vec::new();
    // The program, which is read first and whole. Its folder is none of the others.
    let (exefs, long) = (u32_at(&head, 0x1A0)? as u64 * UNIT, u32_at(&head, 0x1A4)? as u64 * UNIT);
    if exefs > 0 && long > 0 && start + exefs + long <= size {
        all.push(File { name: "exefs".into(), at: start + exefs, size: long, folder: usize::MAX });
    }
    let romfs = u32_at(&head, 0x1B0)? as u64 * UNIT;
    if romfs == 0 {
        return Some(all);
    }
    let romfs = start + romfs;
    let head = read(romfs, 0x60)?;
    if head[..4] != *b"IVFC" {
        return None;
    }
    // Checksums, and then the files from the next block on
    let block = 1u64.checked_shl(u32_at(&head, 0x4C)?)?;
    let base = romfs + (0x60 + u32_at(&head, 8)? as u64).next_multiple_of(block);
    let head = read(base, 0x28)?;
    let (table, long, data) = (u32_at(&head, 0x1C)? as u64, u32_at(&head, 0x20)? as u64, base + u32_at(&head, 0x24)? as u64);
    if u32_at(&head, 0)? != 0x28 || long > MOST {
        return None;
    }
    let table = read(base + table, long as usize)?;
    let mut at = 0;
    while at + 0x20 <= table.len() {
        let (folder, from, size_of, name) = (u32_at(&table, at)?, u64_at(&table, at + 8)?, u64_at(&table, at + 16)?, u32_at(&table, at + 28)? as usize);
        let letters = table.get(at + 32..(at + 32).checked_add(name)?)?;
        let units: Vec<u16> = letters.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let first = data.checked_add(from)?;
        if folder == NONE || first.checked_add(size_of).is_none_or(|end| end > size) {
            return None;
        }
        if size_of > 0 {
            all.push(File { name: String::from_utf16_lossy(&units), at: first, size: size_of, folder: folder as usize });
        }
        at += 32 + name.next_multiple_of(4);
    }
    Some(all)
}

/// Is it a game that no core can read, as its contents are encrypted? Also of a .cia. `part` of a file is enough, from its start.
pub fn is_encrypted(game: &dyn Source) -> bool {
    let start = if let Some(cia) = gamechecker::headers::Cia::of(game) {
        // The archive may have a layer of its own, which its list of contents says for each.
        let count = game.read_at(cia.tmd + 0x1DE, 2).try_into().map_or(0, u16::from_be_bytes).min(64);
        if game.read_at(cia.tmd + 0xB04, 0x30 * count as usize).chunks_exact(0x30).any(|c| c[7] & 1 != 0) {
            return true;
        }
        cia.content
    } else if game.read_at(0x100, 4) == b"NCSD" {
        u32_at(&game.read_at(0x120, 4), 0).unwrap_or(0) as u64 * UNIT
    } else {
        0
    };
    let head = game.read_at(start, UNIT as usize);
    head.len() == UNIT as usize && head[0x100..0x104] == *b"NCCH" && head[0x18F] & 4 == 0
}

#[cfg(test)]
pub mod tests {
    use super::*;

    struct Bytes(Vec<u8>);
    impl Source for Bytes {
        fn read_at(&self, off: u64, n: usize) -> Vec<u8> {
            let from = (off as usize).min(self.0.len());
            self.0[from..(from + n).min(self.0.len())].to_vec()
        }

        fn chunks(&self, off: u64, n: u64, f: &mut dyn FnMut(&[u8])) -> std::io::Result<()> {
            f(&self.read_at(off, n as usize));
            Ok(())
        }
    }

    fn game() -> Vec<u8> {
        let mut g = vec![0u8; 0x10000];
        let mut put = |at: usize, data: &[u8]| g[at..at + data.len()].copy_from_slice(data);
        put(0x100, b"NCSD");
        put(0x120, &8u32.to_le_bytes());
        put(0x1100, b"NCCH");
        put(0x118F, &[4]);
        put(0x11A0, &2u32.to_le_bytes());
        put(0x11A4, &3u32.to_le_bytes());
        put(0x11B0, &8u32.to_le_bytes());
        put(0x2000, b"IVFC");
        put(0x2008, &0x20u32.to_le_bytes());
        put(0x204C, &12u32.to_le_bytes());
        let (table, data) = (0x100u32, 0x400u32);
        put(0x3000, &0x28u32.to_le_bytes());
        put(0x301C, &table.to_le_bytes());
        put(0x3020, &(40 + 48u32).to_le_bytes());
        put(0x3024, &data.to_le_bytes());
        for (at, folder, from, size, name) in [(0x3100, 0u32, 0u64, 0x100u64, "a.b"), (0x3128, 0x18, 0x200, 0x5000, "c.moflx")] {
            put(at, &folder.to_le_bytes());
            put(at + 8, &from.to_le_bytes());
            put(at + 16, &size.to_le_bytes());
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            put(at + 28, &(name.len() as u32).to_le_bytes());
            put(at + 32, &name);
        }
        g
    }

    #[test]
    fn what_is_in_a_game() {
        let g = game();
        let size = g.len() as u64;
        let all = files(&Bytes(g.clone()), size).unwrap();
        let f = |name: &str, at, size, folder| File { name: name.into(), at, size, folder };
        assert_eq!(all, [f("exefs", 0x1400, 0x600, usize::MAX), f("a.b", 0x3400, 0x100, 0), f("c.moflx", 0x3600, 0x5000, 0x18)]);
        // The game alone, without a cartridge around it
        assert_eq!(files(&Bytes(g[0x1000..].to_vec()), size - 0x1000).unwrap()[1].at, 0x2400);
        let with = |at: usize, value: u8| { let mut g = g.clone(); g[at] = value; files(&Bytes(g), size) };
        assert_eq!((with(0x118F, 0), with(0x100, 0), with(0x2000, 0), with(0x204C, 255), with(0x3117, 9), with(0x311F, 255)), (None, None, None, None, None, None));
        assert_eq!(files(&Bytes(g[..0x3110].to_vec()), size), None);
    }

    #[test]
    fn encrypted_or_not() {
        let card = game();
        assert!(!is_encrypted(&Bytes(card.clone())) && !is_encrypted(&Bytes(card[0x1000..].to_vec())));
        let mut locked = card.clone();
        locked[0x118F] = 0;
        assert!(is_encrypted(&Bytes(locked.clone())) && is_encrypted(&Bytes(locked[0x1000..].to_vec())));
        // Nothing is said of what is not there, or is something else.
        assert!(!is_encrypted(&Bytes(locked[..0x1000].to_vec())) && !is_encrypted(&Bytes(vec![0; 0x4000])) && !is_encrypted(&Bytes(Vec::new())));
        // The header, no certificates or ticket, the list of one content, and that
        let cia = |layer: u8, game: &[u8]| {
            let mut c = vec![0u8; 0x2040 + 0xB40];
            c[..4].copy_from_slice(&0x2020u32.to_le_bytes());
            c[16..20].copy_from_slice(&0xB34u32.to_le_bytes());
            c[24..28].copy_from_slice(&(game.len() as u32).to_le_bytes());
            c[0x2040 + 0x1DF] = 1;
            c[0x2040 + 0xB04 + 7] = layer;
            c.extend(game);
            Bytes(c)
        };
        assert!(!is_encrypted(&cia(0, &card[0x1000..])) && is_encrypted(&cia(0, &locked[0x1000..])) && is_encrypted(&cia(1, &[7; 0x400])));
    }
}
