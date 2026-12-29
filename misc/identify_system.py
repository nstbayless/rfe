#!/usr/bin/env python3
# /// script
# requires-python = ">=3.9"
# dependencies = []
# ///
"""Identify the *system* a ROM / disc image belongs to.

Python port of ai-retro's arret-debugger `backend/systems.cpp` (rules live in
systems.json next to this file), extended to look *inside* archives and to read
optical-disc images properly (BIN/CUE, ISO, CHD) instead of only checking a
magic header on the file as a whole.

    uv run identify_system.py DIR > systems.json   # {relative path: id | null}

Matching passes (same as arret):
  1. file rules   - filename glob + optional regex magic at an offset.
                    .zip/.7z are opened and each member is tried first.
  2. disc rules   - ISO-9660 `system` area magic, files inside the ISO
                    filesystem (e.g. SYSTEM.CNF), and `cdrom` sector magic.

Disc images are read through a small pure-python sector reader:
  .cue (multi-FILE ok), .gdi, bare .iso/.bin/.img (2048 or raw 2352), and .chd
  (CD, GD-ROM or DVD) via `chdman extractraw` (only small windows are extracted).
7z archives and CHD need the `7z` / `chdman` binaries; without them those
files are simply not inspectable (reported as null).

An archive that matches no other system is only called "arcade" if its name is a
known romset, when categorize.py's index exists; without it, it is assumed to be.
"""
import argparse
import fnmatch
import json
import os
import re
import shutil
import sqlite3
import struct
import subprocess
import sys
import tempfile
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
SYNC = b"\x00" + b"\xff" * 10 + b"\x00"
INDEX_PATH = os.path.expanduser("~/.cache/rom-categorize/libretro.sqlite")  # built by categorize.py
ARCADE_DBS = ("MAME", "FBNeo", "HBMAME", "Atomiswave", "Sega - Naomi", "Sega - Naomi 2")

# Files that are never ROMs / disc images (saves, screenshots, docs, ...).
SKIP_EXTS = {
    ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".ico", ".svg",
    ".txt", ".html", ".htm", ".pdf", ".log", ".csv", ".json", ".xml",
    ".state", ".srm", ".sav", ".sta", ".bp", ".rtc", ".nv", ".eep", ".fla",
    ".wav", ".mp3", ".ogg", ".flac", ".mid",
    ".ips", ".ups", ".bps", ".ppf", ".xdelta", ".cht", ".cfg", ".ini",
    ".py", ".sh", ".lua", ".c", ".h", ".asm", ".inc", ".s", ".bat",
    ".dll", ".exe", ".m3u", ".lpl", ".db", ".nfo", ".url", ".ds_store",
}
DISC_EXTS = {".cue", ".iso", ".img", ".bin", ".mdf", ".chd", ".gcm", ".gdi"}


# --------------------------------------------------------------------------
# rules
# --------------------------------------------------------------------------
def load_systems(path=None):
    path = path or os.environ.get("SYSTEMS_JSON") or os.path.join(HERE, "systems.json")
    with open(path, encoding="utf-8") as f:
        text = f.read()
    text = re.sub(r"^\s*//.*$", "", text, flags=re.M)  # arret's parser tolerates // lines
    return list(json.loads(text)["systems"].items())


def magic_matches(buf, offset, pattern):
    """Regex `pattern` must match at exactly `offset` of buf (bytes)."""
    if offset < 0 or offset > len(buf):
        return False
    pat = pattern.encode("latin-1", "replace")
    try:
        return re.compile(pat, re.DOTALL).match(buf, offset) is not None
    except re.error:  # arret falls back to a literal compare
        return buf[offset:offset + len(pat)] == pat


class Head:
    """Lazily read, cached head of some byte source (file / archive member)."""

    def __init__(self, reader):
        self.reader, self.buf = reader, b""

    def get(self, n):
        if len(self.buf) < n:
            self.buf = self.reader(n) or self.buf
        return self.buf


def file_head(path):
    def rd(n):
        try:
            with open(path, "rb") as f:
                return f.read(n)
        except OSError:
            return b""
    return Head(rd)


def match_file_rules(sysobj, name, head):
    base = os.path.basename(name).lower()
    for rule in sysobj.get("files", []):
        globs = rule.get("name", [])
        globs = [globs] if isinstance(globs, str) else globs
        if not any(fnmatch.fnmatchcase(base, g.lower()) for g in globs):
            continue
        magic = rule.get("magic")
        if not magic or not isinstance(magic.get("data"), str):
            return True  # name-only rule
        off = int(magic.get("offset", 0))
        if magic_matches(head.get(off + len(magic["data"]) + 4096), off, magic["data"]):
            return True
    return False


# --------------------------------------------------------------------------
# archives
# --------------------------------------------------------------------------
class Entry:
    """read(n) -> first n bytes; stream() -> generator over the whole member."""

    def __init__(self, name, size, crc, reader, streamer):
        self.name, self.size, self.crc, self.read, self.stream = name, size, crc, reader, streamer


def _drain(f, left, chunk=1 << 20):
    while left > 0 and (b := f.read(min(chunk, left))):
        left -= len(b)
        yield b


def archive_entries(path):
    """Members of a .zip/.7z as [Entry]; None if not an (openable) archive."""
    ext = os.path.splitext(path)[1].lower()
    if ext == ".zip":
        try:
            zf = zipfile.ZipFile(path)
        except (zipfile.BadZipFile, OSError):
            return None
        out = []
        for i in zf.infolist():
            if i.is_dir():
                continue
            def rd(n, i=i):
                try:
                    with zf.open(i) as f:
                        return f.read(n)
                except Exception:
                    return b""

            def st(i=i):
                with zf.open(i) as f:
                    yield from _drain(f, i.file_size)
            out.append(Entry(i.filename, i.file_size, i.CRC, rd, st))
        return out
    if ext == ".7z" and shutil.which("7z"):
        try:
            txt = subprocess.run(["7z", "l", "-slt", "-ba", "-sccUTF-8", path], capture_output=True,
                                 timeout=60).stdout.decode("utf-8", "replace")
        except Exception:
            return None
        out = []
        for block in re.split(r"\r?\n\r?\n", txt):
            kv = dict(l.split(" = ", 1) for l in block.splitlines() if " = " in l)
            if "Path" not in kv or kv.get("Folder") == "+" or kv.get("Attributes", "").startswith("D"):
                continue
            crc = int(kv["CRC"], 16) if kv.get("CRC") else None

            def rd(n, name=kv["Path"]):
                p = subprocess.Popen(["7z", "x", "-so", "-y", path, name],
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
                try:
                    return p.stdout.read(n)
                finally:
                    p.kill()
                    p.wait()

            def st(name=kv["Path"], size=int(kv.get("Size", 0) or 0)):
                p = subprocess.Popen(["7z", "x", "-so", "-y", path, name],
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
                try:
                    yield from _drain(p.stdout, size)
                finally:
                    p.stdout.close()
                    p.kill()
                    p.wait()
            out.append(Entry(kv["Path"], int(kv.get("Size", 0) or 0), crc, rd, st))
        return out
    return None


# --------------------------------------------------------------------------
# optical discs
# --------------------------------------------------------------------------
def cook(raw, stride):
    """Raw sector(s) of `stride` bytes -> 2048-byte user data each."""
    out = []
    for s in range(0, len(raw) - stride + 1, stride):
        sec = raw[s:s + stride]
        if stride in (2352, 2448) and sec[:12] == SYNC:
            off = 24 if sec[15] == 2 else 16  # MODE2 form1 has an 8-byte subheader
            out.append(sec[off:off + 2048])
        elif stride == 2336:
            out.append(sec[8:8 + 2048])
        else:
            out.append(sec[:2048])
    return b"".join(out)


def _gf_tables():
    f = bytes((i << 1) ^ (0x11D if i & 0x80 else 0) for i in range(256))
    b = bytearray(256)
    for i in range(256):
        b[i ^ f[i]] = i
    edc = []
    for i in range(256):
        for _ in range(8):
            i = (i >> 1) ^ (0xD8018001 if i & 1 else 0)
        edc.append(i)
    return f, bytes(b), [bytes((e >> sh) & 0xFF for e in edc) for sh in (0, 8, 16, 24)]


_F, _B, _EDC = _gf_tables()


def encode_mode1(data, lba):
    """Inverse of cook() for MODE1: 2048-byte sectors -> raw 2352-byte sectors (sync,
    header, EDC, ECC), the form Redump hashes. `lba` is the first sector's address.

    Works column-wise (byte k of every sector at once, as one big int) since a
    per-sector loop is far too slow in pure Python."""
    n = len(data) // 2048
    data = data[:n * 2048]
    num, raw = (lambda b: int.from_bytes(b, "little")), (lambda v: v.to_bytes(n, "little"))
    bcd = [(i // 10 << 4) | i % 10 for i in range(100)]
    msf = [divmod(lba + 150 + i, 75) for i in range(n)]
    col = [bytes([c]) * n for c in SYNC]
    col += [bytes(bcd[s // 60] for s, _ in msf), bytes(bcd[s % 60] for s, _ in msf),
            bytes(bcd[f] for _, f in msf), b"\x01" * n]
    col += [data[k::2048] for k in range(2048)]
    e0 = e1 = e2 = e3 = 0
    for c in col:
        idx = raw(e0 ^ num(c))
        t0, t1, t2, t3 = (num(idx.translate(t)) for t in _EDC)
        e0, e1, e2, e3 = e1 ^ t0, e2 ^ t1, e3 ^ t2, t3
    col += [raw(e) for e in (e0, e1, e2, e3)] + [bytes(n)] * 8
    for majors, minors, mult, inc in ((86, 24, 2, 86), (52, 43, 86, 88)):  # P, then Q parity
        size, first, second = majors * minors, [], []
        for major in range(majors):
            at, a, b = (major >> 1) * mult + (major & 1), 0, 0
            for _ in range(minors):
                v = num(col[12 + at])
                at = (at + inc) % size
                a, b = num(raw(a ^ v).translate(_F)), b ^ v
            a = num(raw(num(raw(a).translate(_F)) ^ b).translate(_B))
            first.append(raw(a))
            second.append(raw(a ^ b))
        col += first + second
    out = bytearray(n * 2352)
    for k, c in enumerate(col):
        out[k::2352] = c
    return bytes(out)


class FileSrc:
    def __init__(self, path):
        self.path = path

    def chunks(self, off, n):
        """Yield bytes [off, off+n) piecewise."""
        with open(self.path, "rb") as f:
            f.seek(off)
            yield from _drain(f, n)

    def read(self, off, n):
        try:
            with open(self.path, "rb") as f:
                f.seek(off)
                return f.read(n)
        except OSError:
            return b""


class ChdSrc:
    """Reads raw CD frames (2448 B each) out of a CHD with `chdman extractraw`."""
    WINDOW = 1 << 20
    HASH_WINDOW = 2448 * 2048 * 8  # ~40 MB: temp-file ceiling while hashing (disk budget)

    def __init__(self, path, size):
        self.path, self.size, self.woff, self.wbuf = path, size, -1, b""

    def chunks(self, off, n):
        end = min(off + n, self.size)
        while off < end:
            want = min(self.HASH_WINDOW, end - off)
            with tempfile.TemporaryDirectory() as td:
                out = os.path.join(td, "raw")
                subprocess.run(["chdman", "extractraw", "-f", "-i", self.path, "-o", out,
                                "-isb", str(off), "-ib", str(want)], capture_output=True, timeout=600)
                with open(out, "rb") as f:
                    yield from _drain(f, want)
            off += want

    def read(self, off, n):
        if self.woff >= 0 and self.woff <= off and off + n <= self.woff + len(self.wbuf):
            return self.wbuf[off - self.woff:off - self.woff + n]
        want = min(max(n, self.WINDOW), self.size - off)  # chdman rejects reads past the end
        if want <= 0:
            return b""
        with tempfile.TemporaryDirectory() as td:
            out = os.path.join(td, "raw")
            r = subprocess.run(["chdman", "extractraw", "-f", "-i", self.path, "-o", out,
                                "-isb", str(off), "-ib", str(want)],
                               capture_output=True, timeout=300)
            try:
                with open(out, "rb") as f:
                    self.wbuf = f.read()
            except OSError:
                self.wbuf = b""
        self.woff = off
        return self.wbuf[:n]


class ArchiveSrc:
    """A member of an archive used as a disc track (reads decompress up to off+n)."""

    def __init__(self, entry):
        self.entry = entry

    def read(self, off, n):
        return self.entry.read(off + n)[off:]

    def chunks(self, off, n):
        for b in self.entry.stream():
            if off >= len(b):
                off -= len(b)
                continue
            b = b[off:off + n]
            off, n = 0, n - len(b)
            yield b
            if n <= 0:
                return


class Track:
    """`start` is the byte offset of logical sector 0 (INDEX 01). The rest describes the
    track as dumped, for hashing: `frames` stored from byte `file_start` (INDEX 00 if it
    is in the file), preceded by `pregap` frames that are not stored; `lba` is the disc
    address of the first frame, stored or not (None = unknown)."""

    def __init__(self, kind, src, start, stride, frames=None, file_start=0, pregap=0, lba=None,
                 mode="MODE1"):
        self.kind, self.src, self.start, self.stride = kind, src, start, stride
        self.frames, self.file_start, self.pregap, self.lba, self.mode = frames, file_start, pregap, lba, mode

    def sectors(self, lsn, count=1):
        """Cooked (2048 B) logical sectors, or b'' if unreadable."""
        raw = self.src.read(self.start + lsn * self.stride, count * self.stride)
        return cook(raw, self.stride)


class Disc:
    def __init__(self, tracks):
        self.tracks = tracks
        self.main = None  # data track holding the game, when it is not the first (GD-ROM)

    def first(self, kind="data"):
        if kind == "data" and self.main:
            return self.main
        return next((t for t in self.tracks if t.kind == kind), None)


def resolve_ci(base_dir, name):
    """Cue FILE names are often wrong-cased / use backslashes."""
    name = name.replace("\\", "/")
    p = os.path.join(base_dir, name) if not os.path.isabs(name) else name
    if os.path.exists(p):
        return p
    d, b = os.path.split(p)
    try:
        for e in os.listdir(d or "."):
            if e.lower() == b.lower():
                return os.path.join(d, e)
    except OSError:
        pass
    return p


def parse_cue(path):
    """-> [(kind, file, stride, start_byte)] per track; also used for ownership."""
    try:
        text = open(path, encoding="utf-8", errors="replace").read()
    except OSError:
        return []
    base = os.path.dirname(path)
    return parse_cue_text(text, lambda n: resolve_ci(base, n))


def parse_cue_text(text, resolve):
    return [(t["kind"], t["file"], t["stride"], t["start"]) for t in cue_tracks(text, resolve)]


def cue_tracks(text, resolve):
    """Tracks of a cue sheet as dicts. Byte offsets accumulate with the stride of what
    precedes them, as one file may mix 2048-byte data and 2352-byte audio sectors."""
    tracks, cur_file, ftype, cur = [], None, "", None
    frame = byte = 0  # last INDEX seen in the current file
    stride = None     # sector size from there on

    def frames(m):
        mm, ss, ff = map(int, m.groups()[-3:])
        return (mm * 60 + ss) * 75 + ff

    for line in text.splitlines():
        m = re.match(r'\s*FILE\s+(?:"([^"]+)"|(\S+))\s*(\S*)', line, re.I)
        if m:
            cur_file, ftype = resolve(m.group(1) or m.group(2)), m.group(3).upper()
            frame = byte = 0
            stride = None
            continue
        m = re.match(r"\s*TRACK\s+\d+\s+(\S+)", line, re.I)
        if m:
            mode = m.group(1).upper()
            st = 2352 if "2352" in mode or mode == "AUDIO" else 2336 if "2336" in mode else 2048
            cur = {"kind": "audio" if mode == "AUDIO" else "data", "file": cur_file, "ftype": ftype,
                   "mode": mode, "stride": st, "start": 0, "file_start": None, "end": None,
                   "pregap": 0, "postgap": 0}
            tracks.append(cur)
            continue
        if cur is None:
            continue
        m = re.match(r"\s*(PREGAP|POSTGAP)\s+(\d+):(\d+):(\d+)", line, re.I)
        if m:
            cur[m.group(1).lower()] = frames(m)
            continue
        m = re.match(r"\s*INDEX\s+(\d+)\s+(\d+):(\d+):(\d+)", line, re.I)
        if m:
            at = frames(m)
            byte += (at - frame) * (stride or cur["stride"])
            frame, stride = at, cur["stride"]
            if cur["file_start"] is None:
                cur["file_start"] = byte
                if len(tracks) > 1 and tracks[-2]["file"] == cur_file and tracks[-2]["end"] is None:
                    tracks[-2]["end"] = byte
            if int(m.group(1)) == 1:
                cur["start"] = byte
    return tracks


def build_tracks(specs, source, size_of):
    """cue_tracks() dicts -> [Track], working out lengths and disc addresses."""
    out, lba = [], 0
    for t in specs:
        begin, n = t["file_start"] or 0, None
        if t["ftype"] in ("BINARY", "WAVE", "MOTOROLA", ""):  # MP3/OGG lengths are unknown
            end = t["end"] if t["end"] is not None else size_of(t["file"]) - (44 if t["ftype"] == "WAVE" else 0)
            n = max(0, end - begin) // t["stride"]
        out.append(Track(t["kind"], source(t["file"]), t["start"], t["stride"], n, begin,
                         t["pregap"], lba, t["mode"]))
        lba = None if lba is None or n is None else lba + t["pregap"] + n + t["postgap"]
    return out


def parse_gdi(path):
    """Dreamcast .gdi: 'number lba type sector_size file offset' lines -> [dict]."""
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            text = f.read(1 << 16)
    except OSError:
        return []
    out = []
    for m in re.finditer(r'^\s*\d+\s+(\d+)\s+([04])\s+(\d+)\s+(?:"([^"]+)"|(\S+))\s+(\d+)\s*$', text, re.M):
        out.append({"lba": int(m[1]), "kind": "data" if m[2] == "4" else "audio", "stride": int(m[3]),
                    "file": resolve_ci(os.path.dirname(path), m[4] or m[5]), "offset": int(m[6])})
    return out


def gd_disc(tracks):
    """A GD-ROM's game is in the high-density area: its first data track from LBA 45000."""
    disc = Disc(tracks)
    data = [t for t in tracks if t.kind == "data"]
    disc.main = data[1] if len(data) > 1 else None
    return disc


def open_chd(path):
    if not shutil.which("chdman"):
        return None
    try:
        txt = subprocess.run(["chdman", "info", "-v", "-i", path], capture_output=True,
                             timeout=60).stdout.decode("utf-8", "replace")
    except Exception:
        return None
    unit, size = (int(m[1].replace(",", "")) if m else 0 for m in
                  (re.search(rf"{k}:\s*([\d,]+)", txt, re.I) for k in ("Unit Size", "Logical size")))
    src, out, frame, lba = ChdSrc(path, size), [], 0, 0
    for m in re.finditer(r"TRACK:(\d+) TYPE:(\S+) SUBTYPE:\S+ FRAMES:(\d+) (?:PAD:\d+ )?"
                         r"PREGAP:(\d+) PGTYPE:(\S+)", txt):
        _, typ, frames, pregap, pgtype = m.groups()
        frames, pregap = int(frames), int(pregap)
        # PGTYPE V*: the pregap is stored and counted in FRAMES, so sector 0 (INDEX 01) is
        # `pregap` frames after where the track starts. Otherwise it is not in the CHD at all.
        stored = pregap if pgtype.startswith("V") else 0
        out.append(Track("audio" if typ == "AUDIO" else "data", src, (frame + stored) * 2448, 2448,
                         frames, frame * 2448, pregap - stored, lba, typ))
        lba += frames + pregap - stored
        frame += (frames + 3) // 4 * 4  # CHD pads every track to a multiple of 4 frames
    if out:
        return gd_disc(out) if "Tag='CHGD'" in txt or "GD-ROM" in txt else Disc(out)
    if unit == 2048:  # DVD image (PS2, PSP)
        return Disc([Track("data", src, 0, 2048, size // 2048, lba=0, mode="DVD")])
    return None


def open_disc(path):
    ext = os.path.splitext(path)[1].lower()
    if ext == ".cue":
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                text = f.read(1 << 20)
        except OSError:
            return None
        specs = cue_tracks(text, lambda n: resolve_ci(os.path.dirname(path), n))
        missing = [t for t in specs if not t["file"] or not os.path.exists(t["file"])]
        tr = build_tracks([t for t in specs if t not in missing], FileSrc, os.path.getsize)
        for t in tr if missing else ():
            t.lba = None  # addresses depend on every preceding track
        return Disc(tr) if tr else None
    if ext == ".gdi":
        tr = [Track(t["kind"], FileSrc(t["file"]), t["offset"], t["stride"],
                    (os.path.getsize(t["file"]) - t["offset"]) // t["stride"], t["offset"], 0, t["lba"])
              for t in parse_gdi(path) if os.path.exists(t["file"])]
        return gd_disc(tr) if tr else None
    if ext == ".chd":
        return open_chd(path)
    head = FileSrc(path).read(0, 16)
    if len(head) < 16:
        return None
    return Disc([bare_track(FileSrc(path), head, os.path.getsize(path))])


def bare_track(src, head, size):
    """A disc image without a cue sheet, taken as one data track starting at LBA 0."""
    stride = 2352 if head[:12] == SYNC else 2048
    return Track("data", src, 0, stride, size // stride, lba=0)


def looks_like_disc(head):
    """Raw sectors, an ISO-9660 volume descriptor, or a 3DO volume header."""
    return head[:12] == SYNC or head[0x8001:0x8006] == b"CD001" or head[:7] == b"\x01ZZZZZ\x01"


def open_archive_disc(entries):
    """Disc image stored inside an archive: a .cue (+ its tracks) or a bare .iso/.bin."""
    by_name = {e.name.replace("\\", "/").lower(): e for e in entries}
    by_base = {os.path.basename(k): e for k, e in by_name.items()}

    def find(n):
        n = n.replace("\\", "/").lower()
        return by_name.get(n) or by_base.get(os.path.basename(n))

    for e in entries:
        if e.name.lower().endswith(".cue"):
            text = e.read(1 << 20).decode("utf-8", "replace")
            specs = cue_tracks(text, find)
            found = [t for t in specs if t["file"] is not None]
            tr = build_tracks(found, ArchiveSrc, lambda f: f.size)
            for t in tr if len(found) < len(specs) else ():
                t.lba = None
            if tr:
                return Disc(tr)
    for e in entries:
        ext = os.path.splitext(e.name)[1].lower()
        if ext in (".iso", ".bin", ".img") and e.size >= 32768:
            head = e.read(0x8006)
            if ext == ".bin" and not looks_like_disc(head):
                continue  # arcade chips and cartridge dumps are called .bin too
            return Disc([bare_track(ArchiveSrc(e), head, e.size)])
    return None


def _dir_records(data):
    pos = 0
    while pos < len(data):
        ln = data[pos]
        if ln == 0:  # records never straddle sectors; skip padding
            pos = (pos // 2048 + 1) * 2048
            continue
        rec = data[pos:pos + ln]
        pos += ln
        if len(rec) < 34:
            continue
        idlen = rec[32]
        name = rec[33:33 + idlen]
        if name in (b"\x00", b"\x01"):
            continue
        extent, size = struct.unpack("<I", rec[2:6])[0], struct.unpack("<I", rec[10:14])[0]
        yield name.decode("latin-1").split(";")[0].rstrip("."), extent, size, bool(rec[25] & 2)


def iso_read_file(track, path, cap=1 << 20):
    """Read a file out of the ISO-9660 filesystem of a data track (<= cap bytes)."""
    pvd = track.sectors(16, 1)
    if len(pvd) < 2048 or pvd[0] != 1 or pvd[1:6] != b"CD001":
        return None
    extent, size = struct.unpack("<I", pvd[158:162])[0], struct.unpack("<I", pvd[166:170])[0]
    parts = [p for p in path.replace("\\", "/").split("/") if p]
    for i, part in enumerate(parts):
        data = track.sectors(extent, (min(size, 1 << 18) + 2047) // 2048)
        for name, e, s, isdir in _dir_records(data):
            if name.lower() == part.lower() and isdir == (i < len(parts) - 1):
                extent, size = e, s
                break
        else:
            return None
    n = min(size, cap)
    return track.sectors(extent, (n + 2047) // 2048)[:n]


def match_disc_rules(sysobj, disc):
    iso, cd = sysobj.get("iso"), sysobj.get("cdrom")
    data_trk = disc.first("data")
    if iso and data_trk:
        sr = iso.get("system")
        if sr and isinstance(sr.get("data"), str):
            area = data_trk.sectors(0, 16)
            if magic_matches(area, int(sr.get("offset", 0)), sr["data"]):
                return True
        for fr in iso.get("files", []):
            content = iso_read_file(data_trk, fr["name"]) if isinstance(fr.get("name"), str) else None
            if content is None:
                continue
            mg = fr.get("magic")
            if not mg or not isinstance(mg.get("data"), str):
                return True
            if magic_matches(content, int(mg.get("offset", 0)), mg["data"]):
                return True
    if cd and isinstance(cd.get("data"), str):
        trk = disc.first(cd.get("track", "data").lower())
        if trk:
            sec = trk.sectors(int(cd.get("sector", 0)), 1)
            if magic_matches(sec, int(cd.get("offset", 0)), cd["data"]):
                return True
    return False


# --------------------------------------------------------------------------
# top level
# --------------------------------------------------------------------------
def arcade_known(path, index=None):
    """Is this archive named like a known romset? None if there is no index to ask."""
    index = index or INDEX_PATH
    if not os.path.exists(index):
        return None
    name = os.path.splitext(os.path.basename(path))[0].lower() + ".zip"  # DATs always say .zip
    try:
        con = sqlite3.connect(index)
        try:
            rows = con.execute("SELECT DISTINCT sys.name FROM nm JOIN rec ON rec.id = nm.rec "
                               "JOIN sys ON sys.id = rec.sys WHERE nm.v = ?", (name,)).fetchall()
        finally:
            con.close()
    except sqlite3.Error:
        return None
    return any(n.startswith(ARCADE_DBS) for n, in rows)


def identify(path, systems):
    ext = os.path.splitext(path)[1].lower()
    # archives: look at the members first (arcade fallback only if nothing else fits)
    if ext in (".zip", ".7z"):
        entries = archive_entries(path) or []
        for e in entries[:200]:
            if e.size == 0:
                continue
            head = Head(e.read)
            for sid, s in systems:
                if match_file_rules(s, e.name, head):
                    return sid
        disc = open_archive_disc(entries)
        if disc:  # a packed disc image is never an arcade romset
            for sid, s in systems:
                if match_disc_rules(s, disc):
                    return sid
            return None
    head = file_head(path)
    for sid, s in systems:
        if match_file_rules(s, path, head):
            if sid == "arcade" and arcade_known(path) is False:
                return None
            return sid
    if ext in DISC_EXTS:
        disc = open_disc(path)
        if disc:
            for sid, s in systems:
                if match_disc_rules(s, disc):
                    return sid
    return None


def walk_roms(root, include_all=False, exclude=()):
    """Relative paths of candidate ROMs under root. Skips saves/images/docs and
    files owned by a .cue/.gdi sheet (its tracks are part of that disc), and the
    `exclude`d folders (paths relative to root)."""
    files = []
    skip = {os.path.normpath(os.path.join(root, e)) for e in exclude}
    for d, ds, fs in os.walk(root):
        ds[:] = [x for x in ds if os.path.normpath(os.path.join(d, x)) not in skip]
        for f in fs:
            files.append(os.path.join(d, f))
    owned = set()
    for p in files:
        if p.lower().endswith(".cue"):
            owned.update(os.path.normcase(os.path.abspath(f)) for _, f, _, _ in parse_cue(p) if f)
        elif p.lower().endswith(".gdi"):
            owned.update(os.path.normcase(os.path.abspath(t["file"])) for t in parse_gdi(p))
    out = []
    for p in sorted(files):
        if not include_all and os.path.splitext(p)[1].lower() in SKIP_EXTS:
            continue
        if os.path.normcase(os.path.abspath(p)) in owned:
            continue
        out.append(os.path.relpath(p, root))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("dir")
    ap.add_argument("--systems", help="systems.json (default: next to this script)")
    ap.add_argument("--all", action="store_true", help="also try saves/images/docs")
    ap.add_argument("--exclude", action="append", default=[], metavar="SUBDIR",
                    help="skip this folder (relative to DIR; repeatable)")
    a = ap.parse_args()
    systems = load_systems(a.systems)
    result = {}
    rels = walk_roms(a.dir, a.all, a.exclude)
    for i, rel in enumerate(rels, 1):
        print(f"\r[{i}/{len(rels)}] {rel[:60]:<60}", end="", file=sys.stderr)
        result[rel] = identify(os.path.join(a.dir, rel), systems)
    print(file=sys.stderr)
    json.dump(result, sys.stdout, indent=2, ensure_ascii=False)
    print()


if __name__ == "__main__":
    main()
