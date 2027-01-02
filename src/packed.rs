//! What is in archives of which only some of the bytes are to be had at once: those on servers. A zip's list of files is
//! read here, as libraries also want what is before each file; a .7z's by gamechecker.
//!
//! Also makes archives with only what is needed of another, always a zip. What is packed in a zip already is taken over as
//! it is. The new one's comment says how large the other was, as copies are told by that.
use crate::remote::Failure;
use gamechecker::readers::{self, Place, Source};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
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
    /// Where it is, with what is before and after its data
    at: u64,
    end: u64,
    encrypted: bool,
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
    let all: Option<Vec<Member>> = (0..count).map(|_| {
        let long = 46 + (u16_at(rest, 28)? + u16_at(rest, 30)? + u16_at(rest, 32)?) as usize;
        let record = rest.get(..long).filter(|r| r.starts_with(b"PK\x01\x02"))?;
        rest = &rest[long..];
        let name = String::from_utf8_lossy(&record[46..46 + u16_at(record, 28)? as usize]).into_owned();
        // Larger ones have their size elsewhere.
        let small = |at: usize| u32_at(record, at).filter(|n| *n != u32::MAX as u64);
        small(20)?;
        Some(Member { name, size: small(24)?, at: small(42)?, end: 0, encrypted: u16_at(record, 8)? & 1 == 1 })
    }).collect();
    Ok(all.map(|mut all| {
        // Each reaches to the next.
        let mut starts: Vec<u64> = all.iter().map(|m| m.at).chain([first]).collect();
        starts.sort();
        all.iter_mut().for_each(|m| m.end = starts.iter().find(|s| **s > m.at).copied().unwrap_or(m.at));
        all
    }))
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

/// What is needed of an archive
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Wish {
    /// All, as a core may read it itself
    #[default]
    Whole,
    /// What may be of use for playing it
    Game,
    /// These files
    Files(Vec<String>),
}

/// What is beside a game for people
const EXTRAS: [&str; 24] = [
    "txt", "nfo", "diz", "md5", "sfv", "url", "htm", "html", "pdf", "doc", "docx", "rtf", "epub", "jpg", "jpeg", "png", "gif", "bmp", "webp", "tif", "mp4", "avi", "mkv", "mov",
];

impl Wish {
    fn is_for(&self, name: &str) -> bool {
        match self {
            Wish::Whole => true,
            Wish::Game => !EXTRAS.contains(&readers::ext_of(name).as_str()),
            Wish::Files(all) => all.iter().any(|n| n == name),
        }
    }
}

/// How much of an archive there may be to what is needed of it, in hundredths, so that the rest is left out
const LARGEST_PART: u64 = 78;
/// Of smaller ones all is taken.
const SMALLEST: u64 = 256 << 10;

/// What to take of an archive
pub struct Choice {
    /// By their numbers in it
    files: Vec<usize>,
    /// The blocks of a .7z that they are in
    blocks: Vec<usize>,
    /// From where to where
    pub ranges: Vec<(u64, u64)>,
}

fn is_small_part(part: u64, of: u64) -> bool {
    (part as u128) * 100 < of as u128 * LARGEST_PART as u128
}

/// None: all of it. `get` puts what it gets into `file`, which has holes elsewhere.
pub fn choose(name: &Path, file: &Path, size: u64, wish: &Wish, get: Get) -> Result<Option<Choice>, Failure> {
    if size < SMALLEST || *wish == Wish::Whole {
        return Ok(None);
    }
    match readers::ext_of(&name.to_string_lossy()).as_str() {
        "zip" => {
            let Some(all) = members(size, get)? else { return Ok(None) };
            let files: Vec<usize> = (0..all.len()).filter(|i| !all[*i].name.ends_with('/') && wish.is_for(&all[*i].name)).collect();
            let mut names = std::collections::HashSet::new();
            let odd = all.iter().any(|m| m.encrypted || m.end <= m.at || !names.insert(&m.name));
            let part: u64 = files.iter().map(|i| all[*i].end - all[*i].at).sum();
            let ranges = files.iter().map(|i| (all[*i].at, all[*i].end)).collect();
            Ok((!odd && part > 0 && is_small_part(part, size)).then_some(Choice { files, blocks: Vec::new(), ranges }))
        }
        "7z" => {
            if list(name, size, get)?.is_none() {
                return Ok(None);
            }
            let Some(all) = File::open(file).ok().and_then(|f| sevenz_rust2::Archive::read(&mut BufReader::new(f), &sevenz_rust2::Password::empty()).ok()) else { return Ok(None) };
            let files: Vec<usize> = (0..all.files.len()).filter(|i| all.files[*i].has_stream && wish.is_for(&all.files[*i].name)).collect();
            let map = &all.stream_map;
            let block = |i: usize| map.file_block_index[i];
            let mut blocks: Vec<usize> = files.iter().filter_map(|i| block(*i)).collect();
            blocks.dedup();
            let (mut part, mut ranges) = (0, Vec::new());
            for b in &blocks {
                let first = map.block_first_pack_stream_index();
                let streams = first[*b]..first.get(b + 1).copied().unwrap_or(all.pack_sizes().len());
                let Some(sizes) = all.pack_sizes().get(streams.clone()) else { return Ok(None) };
                let from = 32 + all.pack_pos() + map.pack_stream_offsets()[streams.start];
                let packed: u64 = sizes.iter().sum();
                ranges.push((from, from + packed));
                // How much of a block is for which of its files is not known.
                let of = |needed: bool| (0..all.files.len()).filter(|i| block(*i) == Some(*b) && (!needed || files.contains(i))).map(|i| all.files[i].size as u128).sum::<u128>();
                part += (packed as u128 * of(true) / of(false).max(1)) as u64;
            }
            let odd = files.iter().any(|i| all.is_file_encrypted(*i)) || ranges.iter().any(|r| r.1 > size);
            Ok((!odd && part > 0 && is_small_part(part, size)).then_some(Choice { files, blocks, ranges }))
        }
        _ => Ok(None),
    }
}

/// Before the size of the archive that it is made of, at its end
const MARK: &str = "Only what rfe needs of an archive of this size: ";
/// After it, for a .7z
const SEVEN: &str = " (7z)";

/// The size of the archive that this zip is a part of, and whether that is a .7z
pub fn part_of(file: &Path) -> Option<(u64, bool)> {
    if readers::ext_of(&file.to_string_lossy()) != "zip" {
        return None;
    }
    let end = Place::File(file.into()).read_at(file.metadata().ok()?.len().saturating_sub(MARK.len() as u64 + 30), MARK.len() + 30);
    let at = end.windows(MARK.len()).rposition(|w| w == MARK.as_bytes())?;
    let size = std::str::from_utf8(&end[at + MARK.len()..]).ok()?;
    let other = size.strip_suffix(SEVEN);
    Some((other.unwrap_or(size).parse().ok()?, other.is_some()))
}

/// Makes the new one, and reads all of it to see that it is as it should be. `go_on` is asked now and then. `from` has what
/// was chosen, and is called `name`, and is so large.
pub fn build(choice: &Choice, name: &Path, from: &Path, size: u64, to: &Path, go_on: &dyn Fn() -> bool) -> std::io::Result<()> {
    use std::io::Error;
    let mut out = zip::ZipWriter::new(BufWriter::new(File::create(to)?));
    let is_zip = readers::ext_of(&name.to_string_lossy()) == "zip";
    let stopped = || if go_on() { Ok(()) } else { Err(Error::from(std::io::ErrorKind::Interrupted)) };
    if is_zip {
        let mut all = zip::ZipArchive::new(BufReader::new(File::open(from)?)).map_err(Error::other)?;
        for i in &choice.files {
            stopped()?;
            out.raw_copy_file(all.by_index_raw(*i).map_err(Error::other)?).map_err(Error::other)?;
        }
    } else {
        let (mut file, password) = (BufReader::new(File::open(from)?), sevenz_rust2::Password::empty());
        let all = sevenz_rust2::Archive::read(&mut file, &password).map_err(Error::other)?;
        for block in &choice.blocks {
            let mut i = all.stream_map.block_first_file_index[*block];
            let mut failed = None;
            sevenz_rust2::BlockDecoder::new(1, *block, &all, &password, &mut file).for_each_entries(&mut |e, r| {
                i += 1;
                if choice.files.contains(&(i - 1)) {
                    if let Err(e) = pack(&mut out, &e.name, e.size, r, &stopped) {
                        failed = Some(e);
                        return Ok(false);
                    }
                } else {
                    std::io::copy(r, &mut std::io::sink())?;
                }
                Ok(stopped().map_err(|e| failed = Some(e)).is_ok())
            }).map_err(Error::other)?;
            failed.map_or(Ok(()), Err)?;
        }
    }
    out.set_comment(format!("{MARK}{size}{}", if is_zip { "" } else { SEVEN })).map_err(Error::other)?;
    out.finish().map_err(Error::other)?.into_inner().map_err(|e| e.into_error())?;
    let mut new = zip::ZipArchive::new(BufReader::new(File::open(to)?)).map_err(Error::other)?;
    if new.len() != choice.files.len() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    for i in 0..new.len() {
        // At the end of each its checksum is looked at.
        std::io::copy(&mut new.by_index(i).map_err(Error::other)?, &mut std::io::sink())?;
        stopped()?;
    }
    Ok(())
}

/// Adds a file to a zip: packed, unless the start of it says that this is of no use.
fn pack<W: Write + std::io::Seek>(out: &mut zip::ZipWriter<W>, name: &str, size: u64, from: &mut dyn Read, stopped: &dyn Fn() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut buffer = Vec::new();
    from.take(1 << 20).read_to_end(&mut buffer)?;
    let mut sample = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    sample.write_all(&buffer)?;
    let method = if sample.finish()?.len() * 100 < buffer.len() * 98 { zip::CompressionMethod::Deflated } else { zip::CompressionMethod::Stored };
    let options = zip::write::SimpleFileOptions::default().compression_method(method).large_file(size > u32::MAX as u64 / 2);
    out.start_file(name, options).map_err(std::io::Error::other)?;
    while !buffer.is_empty() {
        out.write_all(&buffer)?;
        stopped()?;
        buffer.clear();
        from.take(1 << 20).read_to_end(&mut buffer)?;
    }
    Ok(())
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

    /// The same, as programs write it that cannot go back: sizes and checksums are after each file.
    pub fn streamed(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new_stream(Vec::new());
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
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
