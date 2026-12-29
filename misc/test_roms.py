# /// script
# requires-python = ">=3.9"
# dependencies = ["msgpack", "pytest"]
# ///
"""Tests for identify_system.py / categorize.py on tiny synthetic ROMs and discs.

    uv run test_roms.py

Nothing is downloaded and the real index is not touched: each test builds its own
small database. CHD and 7z tests are skipped without `chdman` / `7z`.
"""
import hashlib
import os
import shutil
import sqlite3
import struct
import subprocess
import sys
import zipfile
import zlib

import pytest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import categorize as C  # noqa: E402
import identify_system as I  # noqa: E402

SYSTEMS = I.load_systems()
PCE, SCD, SAT = "NEC - PC Engine CD - TurboGrafx-CD", "Sega - Mega-CD - Sega CD", "Sega - Saturn"
NES = "Nintendo - Nintendo Entertainment System"
needs_chdman = pytest.mark.skipif(not shutil.which("chdman"), reason="chdman not installed")
needs_7z = pytest.mark.skipif(not shutil.which("7z"), reason="7z not installed")


@pytest.fixture(autouse=True)
def no_real_index(monkeypatch, tmp_path):
    monkeypatch.setattr(I, "INDEX_PATH", str(tmp_path / "no-index.sqlite"))


@pytest.fixture
def make_db(tmp_path):
    """make_db((system, name, {rom_name, size, serial, data, meta}), ...) -> categorize.DB"""
    def make(*records):
        path = tmp_path / "index.sqlite"
        con = sqlite3.connect(path)
        con.executescript(C.SCHEMA)
        ids = {}
        for rid, (system, name, f) in enumerate(records, 1):
            if system not in ids:
                ids[system] = len(ids)
                con.execute("INSERT INTO sys VALUES(?,?)", (ids[system], system))
            data = f.get("data")
            size = f.get("size", len(data) if data is not None else None)
            rom = f.get("rom_name", name + ".bin")
            con.execute("INSERT INTO rec VALUES(?,?,?,?,?,?,?)",
                        (rid, ids[system], name, rom, size, f.get("serial"), f.get("meta")))
            con.execute("INSERT INTO nm VALUES(?,?)", (rom.lower(), rid))
            if data is not None:
                con.execute("INSERT INTO h VALUES(?,0,?)", (struct.pack(">I", zlib.crc32(data)), rid))
                con.execute("INSERT INTO h VALUES(?,2,?)", (hashlib.sha1(data).digest(), rid))
            if f.get("serial"):
                con.execute("INSERT INTO ser VALUES(?,?)", (f["serial"].upper(), rid))
        con.commit()
        con.close()
        return C.DB(str(path))
    return make


def match(db, path):
    return C.categorize(db, str(path), 1 << 30, SYSTEMS)


def noise(n, seed=b"x"):
    out = b""
    while len(out) < n:
        seed = hashlib.sha256(seed).digest()
        out += seed * 64
    return out[:n]


# ---------------------------------------------------------------- image builders
def iso_image(files, system_area=b"", sectors=40):
    """Minimal ISO-9660 image; `files` maps 'NAME' or 'DIR/NAME' to contents."""
    img = bytearray(sectors * 2048)
    img[:len(system_area)] = system_area

    def rec(name, lba, size, isdir=False):
        n = name if isinstance(name, bytes) else name.encode()
        body = struct.pack("<BB", 0, 0)[1:] + struct.pack("<I", lba) + struct.pack(">I", lba) \
            + struct.pack("<I", size) + struct.pack(">I", size) + bytes(7) + bytes([2 if isdir else 0]) \
            + bytes(2) + struct.pack("<H", 1) + struct.pack(">H", 1) + bytes([len(n)]) + n
        body += bytes((len(body) + 1) % 2)
        return bytes([len(body) + 1]) + body

    root, nxt, dirs = b"", 22, {}
    for path, data in files.items():
        d, _, name = path.rpartition("/")
        img[nxt * 2048:nxt * 2048 + len(data)] = data
        entry = rec(name + ";1", nxt, len(data))
        nxt += (len(data) + 2047) // 2048
        if d:
            dirs[d] = dirs.get(d, b"") + entry
        else:
            root += entry
    for k, (d, body) in enumerate(dirs.items()):
        img[(19 + k) * 2048:(19 + k) * 2048 + len(body)] = body
        root += rec(d, 19 + k, 2048, True)
    img[18 * 2048:18 * 2048 + len(root)] = root
    pvd = b"\x01CD001\x01" + bytes(149) + rec(b"\x00", 18, 2048, True)
    img[16 * 2048:16 * 2048 + len(pvd)] = pvd
    return bytes(img)


def sfo(disc_id):
    key, val = b"DISC_ID\x00", disc_id.encode() + b"\x00"
    return b"\x00PSF" + struct.pack("<IIII", 0x101, 36, 44, 1) \
        + struct.pack("<HHIII", 0, 0x204, len(val), len(val), 0) + key + val


def segacd_area(product):
    a = bytearray(0x200)
    a[:16] = b"SEGADISCSYSTEM  "
    a[0x100:0x110] = b"SEGA GENESIS    "
    a[0x180:0x190] = f"GM {product} -00".ljust(16).encode()
    return bytes(a)


def pce_data(sectors=20):
    d = bytearray(noise(sectors * 2048, b"pce"))
    d[2048 + 32:2048 + 55] = b"PC Engine CD-ROM SYSTEM"
    return bytes(d)


def write(path, data):
    path.write_bytes(data)
    return path


# ---------------------------------------------------------------- cartridges
NES_ROM = noise(0x4000 + 0x2000, b"nes")
NES_HEAD = b"NES\x1a\x01\x01" + bytes(10)
GB_LOGO = bytes(0x104) + bytes.fromhex("CEED6666CC0D000B") + bytes(0x8000 - 0x10C)


@pytest.mark.parametrize("name,data,expected", [
    ("a.nes", NES_HEAD + NES_ROM, "nes"),
    ("a.gb", GB_LOGO, "gb"),
    ("a.gb", bytes(0x8000), None),
    ("a.md", bytes(0x100) + b"SEGA MEGA DRIVE " + bytes(0x400), "megadrive"),
    ("a.bin", bytes(0x100) + b"SEGA 32X" + bytes(0x400), "32x"),
    ("a.z64", b"\x80\x37\x12\x40" + bytes(64), "n64"),
    ("a.iso", bytes(28) + b"\xC2\x33\x9F\x3D" + bytes(64), "gc"),
    ("a.iso", bytes(24) + b"\x5D\x1C\x9E\xA3" + bytes(64), "wii"),
    ("a.xyz", bytes(64), None),
])
def test_identify_files(tmp_path, name, data, expected):
    assert I.identify(str(write(tmp_path / name, data)), SYSTEMS) == expected


@pytest.mark.parametrize("data", [
    NES_HEAD + NES_ROM,                                             # clean header
    NES_HEAD[:7] + b"DiskDude!" + NES_ROM,                          # dirty header
    NES_HEAD + NES_ROM + b"trailing junk",
    NES_HEAD[:6] + b"\x04" + NES_HEAD[7:] + bytes(512) + NES_ROM,   # trainer
])
def test_nes_matches_without_header(tmp_path, make_db, data):
    db = make_db((NES, "Game (USA)", {"data": NES_ROM}))
    m = match(db, write(tmp_path / "x.nes", data))
    assert (m["name"], m["matched_by"]) == ("Game (USA)", "sha1 (headerless)")


@pytest.mark.parametrize("archive", ["zip", pytest.param("7z", marks=needs_7z)])
def test_headered_rom_inside_archive(tmp_path, make_db, archive):
    db = make_db((NES, "Game (USA)", {"data": NES_ROM}))
    rom, out = write(tmp_path / "x.nes", NES_HEAD + NES_ROM), tmp_path / f"x.{archive}"
    if archive == "zip":
        with zipfile.ZipFile(out, "w") as z:
            z.write(rom, "x.nes")
    else:
        subprocess.run(["7z", "a", str(out), str(rom)], check=True, capture_output=True)
    m = match(db, out)
    assert (m["name"], m["archive_member"]) == ("Game (USA)", "x.nes")


def test_snes_copier_header_and_n64_byte_orders(tmp_path, make_db):
    snes, n64 = noise(0x8000, b"snes"), b"\x80\x37\x12\x40" + noise(0x1000 - 4, b"n64")
    db = make_db(("Nintendo - Super Nintendo Entertainment System", "S", {"data": snes}),
                 ("Nintendo - Nintendo 64", "N", {"data": n64}))
    assert match(db, write(tmp_path / "s.smc", bytes(512) + snes))["name"] == "S"
    v64 = b"".join(n64[i:i + 2][::-1] for i in range(0, len(n64), 2))
    le = b"".join(n64[i:i + 4][::-1] for i in range(0, len(n64), 4))
    assert match(db, write(tmp_path / "n.v64", v64))["name"] == "N"
    assert match(db, write(tmp_path / "n.n64", le))["name"] == "N"


def test_equal_hashes_prefer_system_then_region(tmp_path, make_db):
    db = make_db((NES, "Game (Europe)", {"data": NES_ROM, "meta": '{"genre":"x","users":4}'}),
                 (NES, "Game (USA)", {"data": NES_ROM}),
                 ("Uzebox", "Other (USA)", {"data": NES_ROM, "meta": '{"a":1,"b":2,"c":3}'}))
    assert match(db, write(tmp_path / "Game (U).nes", NES_HEAD + NES_ROM))["name"] == "Game (USA)"
    assert match(db, write(tmp_path / "Game.nes", NES_HEAD + NES_ROM))["name"] == "Game (Europe)"


def test_filename_fallback_stays_in_system(tmp_path, make_db):
    db = make_db(("Atari - 2600", "Tetris", {}))
    assert match(db, write(tmp_path / "Tetris.nes", NES_HEAD + NES_ROM)) is None
    assert match(db, write(tmp_path / "Tetris.a26", b"zz"))["matched_by"] == "filename"


# ---------------------------------------------------------------- arcade
def test_arcade_is_confirmed_by_the_index(tmp_path, make_db, monkeypatch):
    for n in ("known.zip", "unknown.zip"):
        with zipfile.ZipFile(tmp_path / n, "w") as z:
            z.writestr("chip.bin", noise(0x10000))  # must not be mistaken for a disc image
    known, unknown = str(tmp_path / "known.zip"), str(tmp_path / "unknown.zip")
    assert [I.identify(p, SYSTEMS) for p in (known, unknown)] == ["arcade", "arcade"]  # no index
    db = make_db(("MAME", "Known Game", {"rom_name": "known.zip"}))
    monkeypatch.setattr(I, "INDEX_PATH", str(tmp_path / "index.sqlite"))
    assert [I.identify(p, SYSTEMS) for p in (known, unknown)] == ["arcade", None]
    assert match(db, known)["matched_by"] == "archive name"


# ---------------------------------------------------------------- discs: serials
PSX_ISO = iso_image({"SYSTEM.CNF": b"BOOT = cdrom:\\SLUS_012.34;1\r\n"})
PS2_ISO = iso_image({"SYSTEM.CNF": b"BOOT2 = cdrom0:\\SLES_543.21;1\r\n"})
PSP_ISO = iso_image({"PSP_GAME/PARAM.SFO": sfo("ULUS10041")})
SATURN = b"SEGA SEGASATURN SEGA ENTERPRISESMK-81015  V1.000"
DREAMCAST = b"SEGA SEGAKATANA SEGA ENTERPRISES".ljust(0x40) + b"T-36805N  V1.000"


@pytest.mark.parametrize("iso,sid,system,serial", [
    (PSX_ISO, "psx", "Sony - PlayStation", "SLUS-01234"),
    (PS2_ISO, "ps2", "Sony - PlayStation 2", "SLES-54321"),
    (PSP_ISO, "psp", "Sony - PlayStation Portable", "ULUS-10041"),
    (iso_image({}, SATURN), "saturn", SAT, "81015"),
    (iso_image({}, segacd_area("MK-4407")), "segacd", SCD, "4407"),
    (iso_image({}, DREAMCAST), "dreamcast", "Sega - Dreamcast", "T-36805N"),
])
@pytest.mark.parametrize("packing", ["iso", "cue", "zip"])
def test_disc_serials(tmp_path, make_db, iso, sid, system, serial, packing):
    db = make_db((system, "Right", {"serial": serial}), ("Philips - CD-i", "Wrong", {"serial": serial}))
    p = write(tmp_path / "d.iso", iso)
    if packing == "cue":
        write(tmp_path / "d.bin", I.encode_mode1(iso, 0))
        p = write(tmp_path / "d.cue", b'FILE "D.BIN" BINARY\n TRACK 01 MODE1/2352\n  INDEX 01 00:00:00\n')
    elif packing == "zip":
        p = tmp_path / "d.zip"
        with zipfile.ZipFile(p, "w") as z:
            z.writestr("d.iso", iso)
    assert I.identify(str(p), SYSTEMS) == sid
    m = match(db, p)
    assert (m["name"], m["matched_by"]) == ("Right", "serial")


def test_3do_and_gamecube(tmp_path, make_db):
    assert I.identify(str(write(tmp_path / "3.iso", b"\x01ZZZZZ\x01" + bytes(40000))), SYSTEMS) == "3do"
    db = make_db(("Nintendo - GameCube", "Sims", {"serial": "G4OE69"}))
    gc = b"G4OE69" + bytes(22) + b"\xC2\x33\x9F\x3D" + bytes(40000)
    assert match(db, write(tmp_path / "g.iso", gc))["name"] == "Sims"


def test_serial_region(tmp_path, make_db):
    iso = iso_image({}, segacd_area("MK-4407"))
    db = make_db((SCD, "Sonic CD (Europe)", {"serial": "4407"}))
    assert match(db, write(tmp_path / "Sonic CD (USA).iso", iso))["region_mismatch"] is True
    assert "region_mismatch" not in match(db, write(tmp_path / "Sonic CD.iso", iso))


# ---------------------------------------------------------------- discs: track hashes
def test_encode_mode1():
    """Header/addressing and round trip. (EDC/ECC were checked against real Redump hashes.)"""
    sec = I.encode_mode1(bytes(2048), 0)
    assert len(sec) == 2352 and sec[:16] == I.SYNC + b"\x00\x02\x00\x01"
    data = noise(5 * 2048)
    raw = I.encode_mode1(data, 4498)  # crosses a minute boundary
    assert I.cook(raw, 2352) == data
    assert [raw[i * 2352 + 12:i * 2352 + 15].hex() for i in range(3)] == ["010173", "010174", "010200"]


def test_track_hash_beats_misleading_serial(tmp_path, make_db):
    """Silpheed (USA) really carries Double Switch's product code on the disc."""
    raw = I.encode_mode1(iso_image({}, segacd_area("MK-4419")), 0)
    db = make_db((SCD, "Double Switch (USA)", {"serial": "4419"}), (SCD, "Silpheed (USA)", {"data": raw}))
    # single .bin holding the data track and an audio track
    write(tmp_path / "s.bin", raw + noise(10 * 2352))
    cue = write(tmp_path / "s.cue", b'FILE "s.bin" BINARY\n TRACK 01 MODE1/2352\n  INDEX 01 00:00:00\n'
                                    b' TRACK 02 AUDIO\n  INDEX 00 00:00:40\n  INDEX 01 00:00:42\n')
    assert match(db, cue)["name"] == "Silpheed (USA)"
    with zipfile.ZipFile(tmp_path / "s.zip", "w") as z:
        z.write(cue, "s.cue")
        z.write(tmp_path / "s.bin", "s.bin")
    assert match(db, tmp_path / "s.zip")["name"] == "Silpheed (USA)"


def pce_rip(tmp_path, data, audio_frames=20):
    write(tmp_path / "t1.wav", bytes(44) + noise(audio_frames * 2352))
    write(tmp_path / "t2.iso", data)
    return write(tmp_path / "g.cue", b'FILE "t1.wav" WAVE\n TRACK 1 AUDIO\n  INDEX 01 00:00:00\n'
                 b'FILE "t2.iso" BINARY\n TRACK 2 MODE1/2048\n  PREGAP 00:03:00\n  INDEX 01 00:00:00\n')


def pce_redump(data, lba=20):
    return bytes(75 * 2352) + I.encode_mode1(bytes(150 * 2048), lba + 75) + I.encode_mode1(data, lba + 225)


def test_cooked_pce_rip_is_rebuilt(tmp_path, make_db):
    data = pce_data()
    db = make_db((PCE, "Dracula X (Japan)", {"data": pce_redump(data)}))
    cue = pce_rip(tmp_path, data)
    assert I.identify(str(cue), SYSTEMS) == "pce"
    assert match(db, cue)["matched_by"] == "sha1 (data track, rebuilt)"


def test_modified_pce_rip_matches_by_unique_size_only(tmp_path, make_db):
    data = pce_data()
    cue = pce_rip(tmp_path, data[:-1] + b"!")
    rec = (PCE, "Dracula X (Japan)", {"data": pce_redump(data)})
    assert match(make_db(rec), cue)["matched_by"] == "track size (unverified)"
    (tmp_path / "index.sqlite").unlink()
    assert match(make_db(rec, (PCE, "Other", {"size": (225 + 20) * 2352})), cue) is None


def test_cue_offsets_with_mixed_sector_sizes():
    t = I.cue_tracks('FILE "a" BINARY\nTRACK 01 MODE1/2048\nINDEX 01 00:00:00\n'
                     'TRACK 02 AUDIO\nINDEX 00 00:01:00\nINDEX 01 00:03:00\n', lambda n: n)
    assert (t[0]["end"], t[1]["file_start"], t[1]["start"]) == (75 * 2048, 75 * 2048, 75 * 2048 + 150 * 2352)


# ---------------------------------------------------------------- discs: CHD, GDI
def chd(kind, src, out):
    subprocess.run(["chdman", kind, "-f", "-i", str(src), "-o", str(out)], check=True, capture_output=True)
    return out


@needs_chdman
@pytest.mark.parametrize("pregap", ["INDEX 00 in file", "PREGAP", "none"])
def test_chd_data_track_after_audio(tmp_path, make_db, pregap):
    """21 audio frames: the data track starts after CHD's padding to a multiple of 4."""
    data, lba = pce_data(), 21
    full = pce_redump(data, lba)
    write(tmp_path / "1.bin", noise(21 * 2352))
    write(tmp_path / "2.bin", full if pregap.startswith("INDEX") else full[225 * 2352:])
    idx = {"INDEX 00 in file": "  INDEX 00 00:00:00\n  INDEX 01 00:03:00\n",
           "PREGAP": "  PREGAP 00:03:00\n  INDEX 01 00:00:00\n", "none": "  INDEX 01 00:00:00\n"}[pregap]
    cue = write(tmp_path / "g.cue", ('FILE "1.bin" BINARY\n  TRACK 01 AUDIO\n  INDEX 01 00:00:00\n'
                                     'FILE "2.bin" BINARY\n  TRACK 02 MODE1/2352\n' + idx).encode())
    db = make_db((PCE, "Dracula X (Japan)", {"data": full}))
    c = chd("createcd", cue, tmp_path / "g.chd")
    for p in (cue, c):
        assert I.identify(str(p), SYSTEMS) == "pce", p
        assert match(db, p)["matched_by"].startswith("sha1"), p


@needs_chdman
def test_chd_hash_spans_windows(tmp_path, make_db, monkeypatch):
    monkeypatch.setattr(I.ChdSrc, "HASH_WINDOW", 2448 * 8)
    raw = I.encode_mode1(iso_image({}, SATURN), 0)
    write(tmp_path / "s.bin", raw)
    cue = write(tmp_path / "s.cue", b'FILE "s.bin" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n')
    db = make_db((SAT, "Virtua Cop", {"data": raw}))
    assert match(db, chd("createcd", cue, tmp_path / "s.chd"))["matched_by"] == "sha1 (data track)"


@needs_chdman
def test_dvd_chd(tmp_path, make_db):
    c = chd("createdvd", write(tmp_path / "p.iso", PS2_ISO), tmp_path / "p.chd")
    assert I.identify(str(c), SYSTEMS) == "ps2"
    assert match(make_db(("Sony - PlayStation 2", "G", {"data": PS2_ISO})), c)["matched_by"] == "sha1 (disc image)"


def gdi(tmp_path):
    write(tmp_path / "t1.bin", I.encode_mode1(iso_image({}), 0))
    write(tmp_path / "t2.raw", noise(30 * 2352))
    hd = I.encode_mode1(iso_image({}, DREAMCAST), 45000)
    write(tmp_path / "t3.bin", hd)
    return hd, write(tmp_path / "g.gdi", b"3\n1 0 4 2352 t1.bin 0\n2 300 0 2352 t2.raw 0\n3 45000 4 2352 t3.bin 0\n")


@pytest.mark.parametrize("fmt", ["gdi", pytest.param("chd", marks=needs_chdman)])
def test_dreamcast(tmp_path, make_db, fmt):
    hd, p = gdi(tmp_path)
    assert I.walk_roms(str(tmp_path)) == ["g.gdi"]  # tracks belong to the .gdi
    if fmt == "chd":
        p = chd("createcd", p, tmp_path / "g.chd")
    assert I.identify(str(p), SYSTEMS) == "dreamcast"
    assert match(make_db(("Sega - Dreamcast", "Sword", {"serial": "T-36805N"})), p)["matched_by"] == "serial"
    (tmp_path / "index.sqlite").unlink()
    assert match(make_db(("Sega - Dreamcast", "Sword", {"data": hd})), p)["matched_by"] == "sha1 (data track)"


# ---------------------------------------------------------------- file walking
def test_walk_skips_tracks_saves_and_excluded_folders(tmp_path):
    for n in ("a.md", "a.srm", "downloads/b.nes", "sub/downloads/c.nes", "d/G.BIN"):
        (tmp_path / n).parent.mkdir(parents=True, exist_ok=True)
        write(tmp_path / n, b"x")
    write(tmp_path / "d/g.cue", b'FILE "g.bin" BINARY\n TRACK 01 MODE1/2352\n  INDEX 01 00:00:00\n')
    assert I.walk_roms(str(tmp_path), exclude=["downloads"]) == ["a.md", "d/g.cue", "sub/downloads/c.nes"]


if __name__ == "__main__":
    sys.exit(pytest.main([__file__, "-q", "-p", "no:cacheprovider", *sys.argv[1:]]))
