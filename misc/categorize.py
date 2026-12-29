#!/usr/bin/env python3
# /// script
# requires-python = ">=3.9"
# dependencies = ["msgpack"]
# ///
"""Categorize ROMs the way RetroArch's content scanner does.

    uv run categorize.py DIR > matches.json     # {relative path: match | null}

Each ROM is matched against libretro's database (No-Intro / Redump / MAME ...
merged with the metadat: genre, developer, publisher, release year, franchise,
ratings ...) by, in order:

  * hash     SHA1/MD5/CRC32 of the file (iNES and copier headers stripped, N64
             byte-swapped images normalised), as the RDBs index them
  * archive  .zip/.7z members by CRC32+size (read from the archive directory);
             arcade romsets by zip name
  * disc     hash of the data track the way Redump dumps it, whatever the container
             (BIN/CUE, ISO, GDI, CHD, or packed in an archive); tracks stripped to
             2048 bytes/sector are rebuilt first. Only tried when the database has a
             track of exactly that size. Then the serial read from the disc:
             SYSTEM.CNF (PS1/PS2), IP.BIN (Saturn/Sega CD/Dreamcast), PARAM.SFO
             (PSP), the GC/Wii disc ID. PC Engine CD and 3DO have no serial, so a
             unique track size is accepted there ("track size (unverified)").
  * name     exact file-name match, only when unambiguous

identify_system.py says which system a file is for; that and the region in the
file name decide between records that match equally well. A serial match whose
region contradicts the file name is flagged with "region_mismatch".

Database: libretro's prebuilt RDBs (buildbot.libretro.com, ~54 MB download, no
thumbnails) are converted once into a compact SQLite index under
~/.cache/rom-categorize/ and the download is deleted, so disk use is just the
index (hard cap enforced below; see --refresh).
"""
import argparse
import hashlib
import json
import os
import re
import sqlite3
import struct
import sys
import urllib.request
import zipfile
import zlib

import msgpack

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import identify_system as I  # noqa: E402  (archive/disc readers shared with identify_system.py)

RDB_URL = "https://buildbot.libretro.com/assets/frontend/database-rdb.zip"
CACHE = os.path.expanduser("~/.cache/rom-categorize")
DB_PATH = os.path.join(CACHE, "libretro.sqlite")
DISK_CAP = 500 * 1024 * 1024
ARCADE_DBS = I.ARCADE_DBS
# identify_system.py ids -> database names
SYSTEM_DBS = {
    "nes": ("Nintendo - Nintendo Entertainment System",),
    "fds": ("Nintendo - Family Computer Disk System",),
    "gb": ("Nintendo - Game Boy", "Nintendo - Game Boy Color"),
    "gba": ("Nintendo - Game Boy Advance",),
    "nds": ("Nintendo - Nintendo DS", "Nintendo - Nintendo DSi"),
    "snes": ("Nintendo - Super Nintendo Entertainment System", "Nintendo - Satellaview",
             "Nintendo - Sufami Turbo"),
    "n64": ("Nintendo - Nintendo 64", "Nintendo - Nintendo 64DD"),
    "vb": ("Nintendo - Virtual Boy",),
    "pokemini": ("Nintendo - Pokemon Mini",),
    "gc": ("Nintendo - GameCube",),
    "wii": ("Nintendo - Wii", "Nintendo - Wii (Digital)"),
    "32x": ("Sega - 32X",),
    "megadrive": ("Sega - Mega Drive - Genesis", "Sega - PICO"),
    "sms": ("Sega - Master System - Mark III",),
    "gg": ("Sega - Game Gear",),
    "sg1000": ("Sega - SG-1000",),
    "a2600": ("Atari - 2600",),
    "a7800": ("Atari - 7800",),
    "lynx": ("Atari - Lynx",),
    "jaguar": ("Atari - Jaguar",),
    "ws": ("Bandai - WonderSwan", "Bandai - WonderSwan Color"),
    "ngp": ("SNK - Neo Geo Pocket", "SNK - Neo Geo Pocket Color"),
    "pce": ("NEC - PC Engine - TurboGrafx 16", "NEC - PC Engine SuperGrafx",
            "NEC - PC Engine CD - TurboGrafx-CD"),
    "psx": ("Sony - PlayStation",),
    "ps2": ("Sony - PlayStation 2",),
    "psp": ("Sony - PlayStation Portable", "Sony - PlayStation Portable (PSN)"),
    "saturn": ("Sega - Saturn",),
    "segacd": ("Sega - Mega-CD - Sega CD",),
    "dreamcast": ("Sega - Dreamcast",),
    "3do": ("The 3DO Company - 3DO",),
}
DISC_DBS = ("NEC - PC Engine CD - TurboGrafx-CD", "NEC - PC-FX", "SNK - Neo Geo CD", "Sega - Dreamcast",
            "Sega - Mega-CD - Sega CD", "Sega - Saturn", "Sony - PlayStation", "Sony - PlayStation 2",
            "Sony - PlayStation Portable", "The 3DO Company - 3DO", "Philips - CD-i", "Atari - Jaguar CD",
            "Commodore - CD32", "Commodore - CDTV", "Fujitsu - FM Towns")
NO_SERIAL = ("pce", "3do")  # discs of these systems carry no product code
REGIONS = ("USA", "Europe", "Japan", "World", "Korea", "China", "Asia", "Brazil", "Australia",
           "Germany", "France", "Spain", "Italy")
SKIP_FIELDS = {"name", "rom_name", "size", "crc", "md5", "sha1", "serial"}

SCHEMA = """
CREATE TABLE sys(id INTEGER PRIMARY KEY, name TEXT);
CREATE TABLE rec(id INTEGER PRIMARY KEY, sys INTEGER, name TEXT, rom_name TEXT,
                 size INTEGER, serial TEXT, meta TEXT);
CREATE TABLE h(v BLOB, k INTEGER, rec INTEGER, PRIMARY KEY(v,k,rec)) WITHOUT ROWID;
CREATE TABLE ser(v TEXT, rec INTEGER, PRIMARY KEY(v,rec)) WITHOUT ROWID;
CREATE TABLE nm(v TEXT, rec INTEGER, PRIMARY KEY(v,rec)) WITHOUT ROWID;
"""


# --------------------------------------------------------------------------
# database
# --------------------------------------------------------------------------
def parse_rdb(data):
    """RARCHDB: 'RARCHDB\\0' + u64 BE offset of the trailer, then msgpack maps."""
    if data[:7] != b"RARCHDB":
        raise ValueError("not an RDB")
    end = int.from_bytes(data[8:16], "big")
    up = msgpack.Unpacker(raw=False)
    up.feed(memoryview(data)[16:end])
    for rec in up:
        if isinstance(rec, dict):
            yield rec


def _text(v):
    return v.decode("latin-1") if isinstance(v, bytes) else v


def build_db(path):
    os.makedirs(CACHE, exist_ok=True)
    zpath, tmp = os.path.join(CACHE, "database-rdb.zip.part"), path + ".part"
    print(f"downloading {RDB_URL} ...", file=sys.stderr)
    req = urllib.request.Request(RDB_URL, headers={"User-Agent": "rom-categorize"})
    with urllib.request.urlopen(req, timeout=120) as r, open(zpath, "wb") as f:
        while chunk := r.read(1 << 20):
            f.write(chunk)
    if os.path.exists(tmp):
        os.remove(tmp)
    con = sqlite3.connect(tmp)
    con.executescript("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;" + SCHEMA)
    rid = 0
    with zipfile.ZipFile(zpath) as zf:
        for sid, info in enumerate(i for i in zf.infolist() if i.filename.endswith(".rdb")):
            sysname = os.path.splitext(os.path.basename(info.filename))[0]
            con.execute("INSERT INTO sys VALUES(?,?)", (sid, sysname))
            for r in parse_rdb(zf.read(info)):
                rid += 1
                name = r.get("name")
                rom = r.get("rom_name")
                serial = _text(r.get("serial"))
                meta = {k: _text(v) for k, v in r.items() if k not in SKIP_FIELDS}
                if "description" in meta and meta["description"] == name:
                    del meta["description"]
                con.execute("INSERT INTO rec VALUES(?,?,?,?,?,?,?)",
                            (rid, sid, name, rom, r.get("size"), serial,
                             json.dumps(meta, ensure_ascii=False, separators=(",", ":")) if meta else None))
                if r.get("crc"):
                    con.execute("INSERT OR IGNORE INTO h VALUES(?,0,?)", (r["crc"], rid))
                # md5 is only needed for records that have no sha1
                if r.get("sha1"):
                    con.execute("INSERT OR IGNORE INTO h VALUES(?,2,?)", (r["sha1"], rid))
                elif r.get("md5"):
                    con.execute("INSERT OR IGNORE INTO h VALUES(?,1,?)", (r["md5"], rid))
                if serial:
                    con.execute("INSERT OR IGNORE INTO ser VALUES(?,?)", (serial.upper(), rid))
                if rom:
                    con.execute("INSERT OR IGNORE INTO nm VALUES(?,?)", (rom.lower(), rid))
    con.commit()
    con.close()
    os.remove(zpath)  # keep only the index
    os.replace(tmp, path)
    size = os.path.getsize(path)
    print(f"index: {rid} entries, {size / 1e6:.0f} MB at {path}", file=sys.stderr)
    if size > DISK_CAP:
        os.remove(path)
        raise SystemExit(f"index is {size / 1e6:.0f} MB, over the {DISK_CAP // 2**20} MB budget; aborted")


class DB:
    def __init__(self, path, refresh=False):
        if refresh or not os.path.exists(path):
            build_db(path)
        self.con = sqlite3.connect(path)
        self.sysnames = dict(self.con.execute("SELECT id, name FROM sys"))
        self._sizes = None

    def track_sizes(self):
        """{size: [record id]} of every disc image / data track in the database."""
        if self._sizes is None:
            self._sizes = {}
            ids = [i for i, n in self.sysnames.items() if n in DISC_DBS]
            for rid, size in self.con.execute(
                    f"SELECT id, size FROM rec WHERE size IS NOT NULL AND sys IN ({','.join('?' * len(ids))})", ids):
                self._sizes.setdefault(size, []).append(rid)
        return self._sizes

    def by_track_size(self, size, dbs):
        recs = [r for i in self.track_sizes().get(size, ()) for r in self._recs("?", (i,))]
        return [r for r in recs if self.sysnames[r["sys"]] in dbs]

    def _recs(self, sql, args):
        return [dict(zip(("id", "sys", "name", "rom_name", "size", "serial", "meta"), row))
                for row in self.con.execute(
                    "SELECT rec.id, sys, name, rom_name, size, serial, meta FROM rec WHERE id IN (" + sql + ")", args)]

    def by_hash(self, kind, value, size=None):
        recs = self._recs("SELECT rec FROM h WHERE k=? AND v=?", (kind, value))
        if size is not None:
            recs = [r for r in recs if r["size"] in (None, size)]
        return recs

    def by_serial(self, serial):
        return self._recs("SELECT rec FROM ser WHERE v=?", (serial.upper(),))

    def by_romname(self, name):
        return self._recs("SELECT rec FROM nm WHERE v=?", (name.lower(),))


def present(db, rec, matched_by, others, **extra):
    out = {"matched_by": matched_by, "database": db.sysnames[rec["sys"]], "name": rec["name"],
           "rom_name": rec["rom_name"]}
    if rec["serial"]:
        out["serial"] = rec["serial"]
    out.update(json.loads(rec["meta"]) if rec["meta"] else {})
    out.update(extra)
    if others:
        out["also_matches"] = sorted({f"{db.sysnames[o['sys']]}: {o['name']}" for o in others})[:5]
    return out


def regions(text):
    """Region names in the (...) tags of a file or game name."""
    tags = {w.strip() for t in re.findall(r"\(([^)]*)\)", text or "") for w in t.split(",")}
    tags |= {{"U": "USA", "E": "Europe", "J": "Japan", "W": "World"}.get(t) for t in tags}
    return tags & set(REGIONS)


class Hint:
    """What is known about a file besides its content match: used to rank equal matches."""

    def __init__(self, db, path, sid):
        base = os.path.basename(path)
        self.sid, self.stem, self.regions = sid, os.path.splitext(base)[0], regions(base)
        self.dbs = SYSTEM_DBS.get(sid, ())
        self.db = db

    def in_system(self, recs):
        """Records of the identified system; all of them if the system is unknown."""
        return [r for r in recs if self.db.sysnames[r["sys"]] in self.dbs] if self.dbs else recs

    def mismatch(self, rec):
        got = regions(rec["name"])
        return bool(self.regions and got and "World" not in got | self.regions and not got & self.regions)


def best(recs, hint, ext=""):
    """Pick the right system, then region/name as in the file name, then the richest record."""
    def score(r):
        meta = json.loads(r["meta"]) if r["meta"] else {}
        rn = (r["rom_name"] or "").lower()
        return (hint.db.sysnames[r["sys"]] in hint.dbs, not hint.mismatch(r), r["name"] == hint.stem,
                len(meta), rn.endswith(ext) if ext else 0)
    recs = sorted(recs, key=score, reverse=True)
    return recs[0], recs[1:]


# --------------------------------------------------------------------------
# hashing
# --------------------------------------------------------------------------
HEADERED_EXTS = (".nes", ".fds", ".smc", ".sfc", ".swc", ".fig", ".lnx", ".a78", ".n64", ".v64")


def payload(data, ext):
    """(start, end) of the ROM proper, without the copier/emulator header (and, for
    iNES, trailing junk) that the DATs do not include."""
    head, size = data[:16], len(data)
    if head[:4] == b"NES\x1a":
        start = 16 + (512 if head[6] & 4 else 0)  # trainer
        end = start + head[4] * 16384 + head[5] * 8192
        return start, end if head[4] and head[7] & 0x0C != 8 and end <= size else size
    if head[:4] == b"FDS\x1a":
        return 16, size
    if head[:4] == b"LYNX":
        return 64, size
    if head[1:10] == b"ATARI7800":
        return 128, size
    if ext in (".smc", ".sfc", ".swc", ".fig") and size % 1024 == 512:
        return 512, size
    return 0, size


def _digest(label, data):
    return (label, struct.pack(">I", zlib.crc32(data)), hashlib.sha1(data).digest(),
            hashlib.md5(data).digest(), len(data))


def data_hashes(data, ext):
    """[(label, crc, sha1, md5, size)] for a ROM as-is, headerless and N64-normalised."""
    out = [_digest("", data)]
    start, end = payload(data, ext)
    if (start, end) != (0, len(data)):
        out.append(_digest("headerless", data[start:end]))
    if data[:4] in (b"\x37\x80\x40\x12", b"\x40\x12\x37\x80") and len(data) % 4 == 0:
        d = bytearray(data)
        if data[:1] == b"\x37":  # .v64: 16-bit byte-swapped
            d[0::2], d[1::2] = d[1::2], d[0::2]
        else:  # .n64: 32-bit little-endian
            d[0::4], d[1::4], d[2::4], d[3::4] = d[3::4], d[2::4], d[1::4], d[0::4]
        out.append(_digest("n64-normalised", bytes(d)))
    return out


def stream_hashes(label, chunks):
    crc, sha1, md5, n = 0, hashlib.sha1(), hashlib.md5(), 0
    for c in chunks:
        crc = zlib.crc32(c, crc)
        sha1.update(c)
        md5.update(c)
        n += len(c)
    return (label, struct.pack(">I", crc), sha1.digest(), md5.digest(), n)


def file_hashes(path, ext):
    size = os.path.getsize(path)
    if size > 128 << 20:  # larger than any cartridge: nothing to strip or normalise
        return [stream_hashes("", I.FileSrc(path).chunks(0, size))]
    with open(path, "rb") as f:
        return data_hashes(f.read(), ext)


def match_hashes(db, variants, ext, hint):
    for label, crc, sha1, md5, size in variants:
        for kind, val, how in ((2, sha1, "sha1"), (1, md5, "md5")):
            recs = db.by_hash(kind, val)
            if recs:
                r, others = best(recs, hint, ext)
                return present(db, r, how + (f" ({label})" if label else ""), others)
        recs = db.by_hash(0, crc, size)
        if recs:
            r, others = best(recs, hint, ext)
            return present(db, r, "crc32+size" + (f" ({label})" if label else ""), others)
    return None


# --------------------------------------------------------------------------
# disc serials
# --------------------------------------------------------------------------
def sfo_disc_id(sfo):
    if sfo[:4] != b"\x00PSF":
        return None
    key_off, data_off, n = struct.unpack("<III", sfo[8:20])
    for i in range(n):
        ko, fmt, ln, mx, do = struct.unpack("<HHIII", sfo[20 + i * 16:36 + i * 16])
        key = sfo[key_off + ko:sfo.index(b"\x00", key_off + ko)]
        if key == b"DISC_ID":
            return sfo[data_off + do:data_off + do + ln].split(b"\x00")[0].decode("ascii", "replace")
    return None


def disc_serials(disc):
    """Candidate serial strings for a disc, in the forms the RDBs use."""
    trk = disc.first("data")
    if not trk:
        return []
    out = []
    area = trk.sectors(0, 1)

    def sega(pn):  # DATs vary on Sega's own "MK-" prefix
        return [pn, pn.replace(" ", ""), pn.replace("MK-", "MK", 1), pn.replace("MK-", "", 1)]
    if area[:16] == b"SEGA SEGASATURN ":
        pn = area[0x20:0x2A].decode("ascii", "replace").strip()
        out += sega(pn)
    elif area[:15] == b"SEGA SEGAKATANA":
        out += sega(area[0x40:0x4A].decode("ascii", "replace").strip())
    elif area[:14] == b"SEGADISCSYSTEM":
        # IP header 0x180: "GM <product> -<ver>"; DATs use the product without version,
        # and drop Sega's own "MK-" prefix.
        m = re.match(rb"GM\s+(\S+?)\s*-(\d\d)(?!\d)", area[0x180:0x1A0])
        if m:
            prod = m[1].decode()
            out += [prod, prod.replace("MK-", "", 1), f"{prod}-{m[2].decode()}"]
    cnf = I.iso_read_file(trk, "SYSTEM.CNF", 4096)
    if cnf:
        m = re.search(rb"([A-Z]{4})[_\-](\d{3})\.(\d{2})", cnf)
        if m:
            out.append(f"{m[1].decode()}-{m[2].decode()}{m[3].decode()}")
    sfo = I.iso_read_file(trk, "PSP_GAME/PARAM.SFO", 1 << 16)
    if sfo:
        did = sfo_disc_id(sfo)
        if did:
            out.append(re.sub(r"^([A-Z]{4})(\d{5})$", r"\1-\2", did))
    return [s for s in dict.fromkeys(out) if s]


# --------------------------------------------------------------------------
# per-file driver
# --------------------------------------------------------------------------
def arcade_match(db, base, hint):
    # MAME romsets are identified by set name; their members are chips, not games.
    for name in (base, os.path.splitext(base)[0] + ".zip"):  # DATs always say .zip
        recs = [r for r in db.by_romname(name) if db.sysnames[r["sys"]].startswith(ARCADE_DBS)]
        if recs:
            r, others = best(recs, hint)
            return present(db, r, "archive name", others)
    return None


def archive_match(db, path, base, hint, max_hash):
    arcade = arcade_match(db, base, hint)
    if arcade and hint.sid in (None, "arcade"):
        return arcade
    entries = [e for e in (I.archive_entries(path) or []) if e.size]
    for e in entries:  # CRC32+size are in the archive directory: nothing is extracted
        if e.crc is None:
            continue
        recs = [r for r in db.by_hash(0, struct.pack(">I", e.crc), e.size)
                if not db.sysnames[r["sys"]].startswith(ARCADE_DBS)]
        if recs:
            r, others = best(recs, hint, os.path.splitext(e.name)[1].lower())
            return present(db, r, "crc32+size (archive member)", others, archive_member=e.name)
    for e in entries[:200]:  # headered / byte-swapped dumps have to be unpacked to be recognised
        ext = os.path.splitext(e.name)[1].lower()
        if ext in HEADERED_EXTS and e.size <= 128 << 20:
            m = match_hashes(db, data_hashes(e.read(e.size), ext)[1:], ext, hint)
            if m:
                m["matched_by"] += " (archive member)"
                return dict(m, archive_member=e.name)
    disc = I.open_archive_disc(entries)
    return (disc and disc_match(db, disc, hint, max_hash)) or arcade


def categorize(db, path, max_hash, systems):
    ext = os.path.splitext(path)[1].lower()
    base = os.path.basename(path)
    hint = Hint(db, path, I.identify(path, systems))

    if ext in (".zip", ".7z"):
        return archive_match(db, path, base, hint, max_hash) or by_name(db, base, hint)

    if ext not in (".cue", ".gdi", ".chd") and os.path.getsize(path) <= max_hash:
        m = match_hashes(db, file_hashes(path, ext), ext, hint)
        if m:
            return m
    if ext in I.DISC_EXTS:
        disc = I.open_disc(path)
        m = disc and disc_match(db, disc, hint, max_hash)
        if m:
            return m
    if ext in (".iso", ".gcm", ".ciso") and hint.sid in (None, "gc", "wii"):
        with open(path, "rb") as f:  # GameCube/Wii images start with a 6-char game ID
            gid = f.read(6)
        m = serial_match(db, [gid.decode()], hint) if re.fullmatch(rb"[A-Z0-9]{6}", gid) else None
        if m:
            return m
    return by_name(db, base, hint)


def rechunk(chunks, step):
    """Regroup a byte stream into pieces of exactly `step` bytes (the last may be shorter)."""
    buf = bytearray()
    for c in chunks:
        buf += c
        while len(buf) >= step:
            yield bytes(buf[:step])
            del buf[:step]
    if buf:
        yield bytes(buf)


def track_hashes(db, trk, max_hash):
    """Hash a data track as Redump's 'Track N.bin' (2352 B/sector, pregap included), for
    each plausible pregap that gives a size the database knows - so usually not at all."""
    if not trk.frames:
        return
    sizes, body = db.track_sizes(), trk.frames * trk.stride
    if trk.mode == "DVD":
        if body in sizes and body <= max_hash:
            yield stream_hashes("disc image", trk.src.chunks(0, body))
        return
    raw = trk.stride in (2352, 2448) and trk.src.read(trk.start, 12) == I.SYNC
    if not raw and (trk.stride == 2336 or not trk.mode.startswith("MODE1")):
        return  # MODE2 sectors cannot be rebuilt from their user data
    # Rips often drop the pregap; 2 s and 3 s (PC Engine) are the standard lengths.
    for gap in dict.fromkeys((trk.pregap, 0, 150, 225)):
        size = (gap + trk.frames) * 2352
        if size not in sizes or size > max_hash or (trk.lba is None and (gap or not raw)):
            continue

        def sectors():
            if gap:
                # After an audio track, only the last 2 s of a longer pregap are data sectors.
                silent = max(0, gap - 150)
                yield bytes(silent * 2352)
                yield I.encode_mode1(bytes((gap - silent) * 2048), trk.lba + silent)
            lba = (trk.lba or 0) + gap
            for part in rechunk(trk.src.chunks(trk.file_start, body), 2048 * trk.stride):
                if not raw:
                    yield I.encode_mode1(I.cook(part, trk.stride), lba)
                    lba += len(part) // trk.stride
                elif trk.stride == 2352:
                    yield part
                else:  # CHD: drop the 96 subcode bytes
                    yield b"".join(part[i:i + 2352] for i in range(0, len(part), trk.stride))
        yield stream_hashes("data track" if raw else "data track, rebuilt", sectors())


def serial_match(db, serials, hint):
    for s in serials:
        recs = hint.in_system(db.by_serial(s))
        if recs:
            r, others = best(recs, hint)
            return present(db, r, "serial", others, **({"region_mismatch": True} if hint.mismatch(r) else {}))
    return None


def disc_match(db, disc, hint, max_hash):
    tracks = [t for t in disc.tracks if t.kind == "data"]
    for t in tracks:
        for h in track_hashes(db, t, max_hash):
            m = match_hashes(db, [h], "", hint)
            if m:
                return m
    m = serial_match(db, disc_serials(disc), hint)
    if m or hint.sid not in NO_SERIAL:
        return m
    # Same length as exactly one game's data track: most likely that game, modified.
    for t in tracks[:1]:
        for gap in dict.fromkeys((t.pregap, 0, 150, 225)) if t.frames else ():
            recs = db.by_track_size((gap + t.frames) * 2352, hint.dbs)
            if recs and len({r["name"] for r in recs}) == 1:
                r, others = best(recs, hint)
                return present(db, r, "track size (unverified)", others)
    return None


def by_name(db, base, hint):
    """Last resort, like RetroArch's filename fallback: exact ROM file name, or the
    game name for `<name>.<ext>`. Refused when it would be ambiguous."""
    stem = os.path.splitext(base)[0]
    recs = hint.in_system(db.by_romname(base) or db._recs("SELECT id FROM rec WHERE name = ?", (stem,)))
    if not recs or len({r["name"] for r in recs}) > 1:
        return None
    r, others = best(recs, hint, os.path.splitext(base)[1].lower())
    return present(db, r, "filename", others)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("dir")
    ap.add_argument("--db", default=DB_PATH)
    ap.add_argument("--refresh", action="store_true", help="re-download libretro's database")
    ap.add_argument("--all", action="store_true", help="also try saves/images/docs")
    ap.add_argument("--exclude", action="append", default=[], metavar="SUBDIR",
                    help="skip this folder (relative to DIR; repeatable)")
    ap.add_argument("--max-hash-mb", type=int, default=1024, help="skip hashing files larger than this")
    a = ap.parse_args()
    db = DB(a.db, a.refresh)
    rels = I.walk_roms(a.dir, a.all, a.exclude)
    systems = I.load_systems()
    result = {}
    for i, rel in enumerate(rels, 1):
        print(f"\r[{i}/{len(rels)}] {rel[:60]:<60}", end="", file=sys.stderr)
        try:
            result[rel] = categorize(db, os.path.join(a.dir, rel), a.max_hash_mb << 20, systems)
        except Exception as e:  # never let one bad file kill the run
            print(f"\n{rel}: {type(e).__name__}: {e}", file=sys.stderr)
            result[rel] = None
    print(file=sys.stderr)
    json.dump(result, sys.stdout, indent=2, ensure_ascii=False)
    print()


if __name__ == "__main__":
    main()
