//! What is in archives of which only some of the bytes are to be had at once: those on servers. A zip's list of files is
//! read here, as libraries also want what is before each file; a .7z's by gamechecker.
use crate::remote::Failure;
use gamechecker::readers::{self, Place, Source};
use std::path::Path;
use std::sync::Arc;

/// Gets some of an archive's bytes: from where, and how many
pub type Get<'a> = &'a mut dyn FnMut(u64, u64) -> Result<Vec<u8>, Failure>;

/// A list of files that is larger is not read.
const MOST: u64 = 32 << 20;
/// The end of a zip with the longest comment that it may have
const ZIP_END: u64 = 22 + 65535;

/// A file in a zip
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub name: String,
    pub size: u64,
}

fn u16_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?).into())
}

fn u32_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?).into())
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The files of a zip; None if it is none, or one of a kind that is not read here, such as one of more than 4 GB
pub fn members(size: u64, get: Get) -> Result<Option<Vec<Member>>, Failure> {
    let from = size.saturating_sub(ZIP_END);
    let end = get(from, size - from)?;
    // The comment reaches to the end. It could have the same mark in it.
    let Some(at) = (0..end.len().saturating_sub(21)).rev().find(|i| end[*i..].starts_with(b"PK\x05\x06") && u16_at(&end, i + 20) == Some((end.len() - i - 22) as u64)) else { return Ok(None) };
    let (Some(disk), Some(count), Some(long), Some(first)) = (u32_at(&end, at + 4), u16_at(&end, at + 10), u32_at(&end, at + 12), u32_at(&end, at + 16)) else { return Ok(None) };
    if disk != 0 || count == 0xffff || long > MOST || first + long != from + at as u64 {
        return Ok(None);
    }
    let list = match first.checked_sub(from) {
        Some(start) => end[start as usize..at].to_vec(),
        None => get(first, long)?,
    };
    let mut rest = &list[..];
    Ok((0..count).map(|_| {
        let long = 46 + (u16_at(rest, 28)? + u16_at(rest, 30)? + u16_at(rest, 32)?) as usize;
        let record = rest.get(..long).filter(|r| r.starts_with(b"PK\x01\x02"))?;
        rest = &rest[long..];
        let name = String::from_utf8_lossy(&record[46..46 + u16_at(record, 28)? as usize]).into_owned();
        Some(Member { name, size: u32_at(record, 24).filter(|s| *s != u32::MAX as u64)? })
    }).collect())
}

/// A part of a file, as if the rest could not be read
struct Piece {
    at: u64,
    head: Vec<u8>,
    tail: Vec<u8>,
}

impl Source for Piece {
    fn read_at(&self, off: u64, n: usize) -> Vec<u8> {
        let of = |b: &[u8], from: u64| off.checked_sub(from).and_then(|o| b.get(o as usize..)).map(|b| b[..n.min(b.len())].to_vec());
        of(&self.tail, self.at).or_else(|| of(&self.head, 0)).unwrap_or_default()
    }

    fn chunks(&self, off: u64, n: u64, f: &mut dyn FnMut(&[u8])) -> std::io::Result<()> {
        f(&self.read_at(off, n as usize));
        Ok(())
    }
}

/// Names and sizes of the files in an archive that is called `path`. None: it is none, or cannot be read.
pub fn list(path: &Path, size: u64, get: Get) -> Result<Option<Vec<(String, u64)>>, Failure> {
    match readers::ext_of(&path.to_string_lossy()).as_str() {
        "zip" => Ok(members(size, get)?.map(|all| all.into_iter().filter(|m| !m.name.ends_with('/')).map(|m| (m.name, m.size)).collect())),
        "7z" => {
            const HEAD: u64 = 32;
            // What is before the list of files, where it may itself be packed
            const BEFORE: [u64; 2] = [64 << 10, 2 << 20];
            let head = get(0, HEAD.min(size))?;
            let (Some(at), Some(long)) = (u64_at(&head, 12), u64_at(&head, 20)) else { return Ok(None) };
            let Some(start) = at.checked_add(HEAD).filter(|a| a.checked_add(long).is_some_and(|e| e <= size)) else { return Ok(None) };
            if !head.starts_with(b"7z\xbc\xaf\x27\x1c") || long > MOST {
                return Ok(None);
            }
            for before in BEFORE {
                let from = start.saturating_sub(before).max(HEAD);
                let tail = get(from, start + long - from)?;
                let place = Place::Far(Arc::new(Piece { at: from, head: head.clone(), tail }), size);
                if let Some(all) = readers::archive_entries_from(path, &place) {
                    return Ok(Some(all.iter().map(|e| (e.name.clone(), e.size)).collect()));
                }
                if from == HEAD {
                    break;
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// A zip with these files
    pub fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// The same as a .7z. `solid`: all in one block
    pub fn seven(files: &[(&str, &[u8])], solid: bool) -> Vec<u8> {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader};
        let mut all = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        if solid {
            all.push_archive_entries(files.iter().map(|f| ArchiveEntry::new_file(f.0)).collect(), files.iter().map(|f| SourceReader::new(f.1)).collect()).unwrap();
        } else {
            files.iter().for_each(|f| drop(all.push_archive_entry(ArchiveEntry::new_file(f.0), Some(f.1)).unwrap()));
        }
        all.finish().unwrap().into_inner()
    }

    /// Bytes that cannot be packed
    pub fn noise(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n).map(|_| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x as u8 }).collect()
    }

    fn listed(name: &str, data: &[u8]) -> (Option<Vec<(String, u64)>>, u64) {
        let mut read = 0;
        let all = list(Path::new(name), data.len() as u64, &mut |at, n| {
            read += n;
            Ok(data[at as usize..(at + n) as usize].to_vec())
        }).unwrap();
        (all, read)
    }

    #[test]
    fn lists() {
        let noise = noise(1 << 20, 7);
        let data = zip(&[("a/scph5501.bin", &noise), ("read me.txt", b"hello")]);
        let (all, read) = listed("x.zip", &data);
        assert_eq!(all.unwrap(), [("a/scph5501.bin".to_string(), 1 << 20), ("read me.txt".into(), 5)]);
        assert!(read < 70_000, "{read}");
        for solid in [true, false] {
            let (all, read) = listed("x.7z", &seven(&[("a/scph5501.bin", &noise), ("read me.txt", b"hello")], solid));
            assert_eq!(all.unwrap(), [("a/scph5501.bin".to_string(), 1 << 20), ("read me.txt".into(), 5)]);
            assert!(read < 70_000, "{read}");
        }
        // A list that is longer than the end that is read at first
        let names: Vec<String> = (0..3000).map(|i| format!("a folder with a name/and file number {i}.txt")).collect();
        let many: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
        assert_eq!(listed("x.zip", &zip(&many)).0.unwrap().len(), 3000);
        for broken in [&data[..data.len() - 1], &data[1..], b"", b"PK\x05\x06"] {
            assert_eq!(listed("x.zip", broken).0, None);
            assert_eq!(listed("x.7z", broken).0, None);
        }
    }
}
