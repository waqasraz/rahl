#!/usr/bin/env python3
"""Put the render pack and the reader's folder on a microSD card.

    python deploy/x4/make_sd.py E:            copy out/pack -> E:/quran, create E:/rahl
    python deploy/x4/make_sd.py E: --pack out/pack_all

Only files whose contents differ are copied (size first, then a byte
compare), so re-running after a pack rebuild is quick. `quran/` then mirrors
the pack: files the pack no longer has (an older pack's fonts, say) are
removed, as are the 600x800 Kobo sleep cards when the pack has the X4's
480x800 ones, and macOS's `._*` metadata files; `--keep-extra` leaves them.
Only the files the pack lists are copied, whatever else its directory holds.
`rahl/` (settings, state, log) and the stock firmware's folders are never
touched. The card must be FAT32/exFAT formatted as it came.
"""
import argparse
import filecmp
import os
import shutil
import struct
import sys

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))

DEFAULT_CFG = """# Rahl on the Xteink X4 (see docs/x4.md). All keys optional.
# rotate=1            1 = 90 deg clockwise (default), 2 = counter-clockwise
# idle_sleep_min=10   0 disables the idle sleep
# usb_auto_s=20       seconds until a detected cable connects by itself (0 = ask only)
# antialias=1         0 = B/W page turns only
# cache_kib=3072      glyph bitmap cache budget (PSRAM)
# gamma=0.8 contrast=1.0 gray_start=64 threshold=110
# diffuse=1           4-tone text by error diffusion; 0 = fixed band edges (gray_start)
# sleep_card=1        0 = keep the page while asleep (Menu > Clock & sleep picks hadith or clock)
# touch_mirror_x=0 touch_mirror_y=0
# inset_top=10 inset_right=8 inset_bottom=4 inset_left=8   pixels the case hides at each edge
# update_server=https://midad-ota-production.up.railway.app   time zone and updates (docs/ota.md)
# log=1
# devlog=0            1 = the developer log on a test device (docs/x4.md); devlog_stall_ms=100
#
# Wi-Fi (used only to set the clock and fetch updates): Menu > Wi-Fi & updates,
# or a file rahl/wifi.txt with two lines:  ssid=NETWORK  and  password=SECRET
"""


# docs/pack-format.md: the header (64 bytes) and fixed-size tables.
MAGIC, VERSIONS = b"QRPK", (2, 3)
HEADER_SIZE, FONT_REC, SURAH_REC, JUZ_REC, PAGE_IDX, AYAH_IDX = 64, 48, 32, 8, 8, 16
PAGES, AYAHS, SURAHS, JUZS = 604, 6236, 114, 30


def check_index(src):
    """Raise ValueError unless `pack.idx` is a pack index this reader can
    open and agrees with `pages.bin` and `ayahs.bin`: magic and version, the
    fixed counts, every table inside the file, and every page and ayah record
    inside its data file. Run before the card is touched, so a truncated or
    mismatched pack is never installed (or its cleanup run)."""
    with open(os.path.join(src, "pack.idx"), "rb") as f:
        idx = f.read()
    if len(idx) < HEADER_SIZE or idx[:4] != MAGIC:
        raise ValueError("not a pack index (%d bytes)" % len(idx))
    version, _flags, pages, ayahs, surahs, juzs, fonts, _res, fonts_off, surahs_off, juzs_off, pages_off, ayahs_off = \
        struct.unpack_from("<HHHHHHHHIIIII", idx, 4)
    if version not in VERSIONS:
        raise ValueError("pack version %d (this reader takes %s)" % (version, VERSIONS))
    if (pages, ayahs, surahs, juzs) != (PAGES, AYAHS, SURAHS, JUZS) or fonts == 0:
        raise ValueError("counts %d pages, %d ayahs, %d surahs, %d juz, %d fonts" % (pages, ayahs, surahs, juzs, fonts))
    tables = (("font", fonts_off, fonts, FONT_REC), ("surah", surahs_off, surahs, SURAH_REC),
              ("juz", juzs_off, juzs, JUZ_REC), ("page", pages_off, pages, PAGE_IDX),
              ("ayah", ayahs_off, ayahs, AYAH_IDX))
    for name, off, n, size in tables:
        if off < HEADER_SIZE or off + n * size > len(idx):
            raise ValueError("%s table at %d (%d x %d bytes) is outside the %d-byte index" % (name, off, n, size, len(idx)))
    # Each table has its own bytes: [off, off + n * size) ranges may touch
    # but not intersect.
    spans = sorted((off, off + n * size, name) for name, off, n, size in tables)
    for (_, end, a), (start, _, b) in zip(spans, spans[1:]):
        if start < end:
            raise ValueError("%s and %s tables overlap" % (a, b))
    for name, off, n, size, data in (("pages.bin", pages_off, pages, PAGE_IDX, "pages.bin"),
                                     ("ayahs.bin", ayahs_off, ayahs, AYAH_IDX, "ayahs.bin")):
        have = os.path.getsize(os.path.join(src, data)) if os.path.isfile(os.path.join(src, data)) else 0
        for i in range(n):
            o, ln = struct.unpack_from("<II", idx, off + i * size)
            if ln and o + ln > have:
                raise ValueError("record %d reaches byte %d of %s, which has %d" % (i + 1, o + ln, name, have))


def pack_fonts(src):
    """Font paths `pack.idx` lists (docs/pack-format.md: header u16 font_count
    at 16, u32 fonts_off at 20; 48-byte records, NUL-padded path at 16)."""
    with open(os.path.join(src, "pack.idx"), "rb") as f:
        idx = f.read()
    count, = struct.unpack_from("<H", idx, 16)
    off, = struct.unpack_from("<I", idx, 20)
    paths = set()
    for i in range(count):
        raw = idx[off + i * 48 + 16: off + i * 48 + 48]
        rel = os.path.normpath(raw.split(b"\0", 1)[0].decode("utf-8"))
        # Paths are relative to the pack; one that is absolute or climbs out
        # (`../rahl/rahl.cfg`) would be written outside the card's quran/.
        if os.path.isabs(rel) or os.path.splitdrive(rel)[0] or rel == os.pardir or rel.startswith(os.pardir + os.sep):
            raise ValueError("pack.idx lists a font outside the pack: %r" % rel)
        paths.add(rel)
    return paths


def card_files(src):
    """What goes to the card's `quran/`, as paths relative to the pack: the
    pack's data files, every font `pack.idx` lists, and the sleep cards with
    their fonts. The one list drives the check, the copy and the cleanup, and
    names files directly, so a listed font is found below a symlinked folder
    too. Anything else in the directory (an older build's fonts, previews,
    macOS `._` files) is not part of the pack."""
    files = ["pack.idx", "pages.bin", "ayahs.bin", *sorted(pack_fonts(src))]
    # The X4 reads its own 480x800 cards; the generic ones are the Kobo's 600x800.
    for cards in ("hadith_480x800.bin", "hadith.bin"):
        if os.path.isfile(os.path.join(src, cards)):
            files.append(cards)
            break
    hadith = os.path.join(src, "hadith")  # fonts of the sleep cards
    for root, _dirs, names in os.walk(hadith, followlinks=True):
        for f in sorted(names):
            if not f.startswith("._"):
                files.append(os.path.normpath(os.path.relpath(os.path.join(root, f), src)))
    return files


def missing_files(src):
    """Files the pack needs that `src` lacks: its data files and every font
    `pack.idx` lists. The card is left alone unless this is empty, or the
    cleanup would remove a working installation's copies."""
    need = ["pages.bin", "ayahs.bin", *sorted(pack_fonts(src))]
    return [rel for rel in need if not os.path.isfile(os.path.join(src, rel))]


def inside(path, root):
    """Whether directory `path` is `root` or lies below it, by filesystem
    identity: on a case-insensitive card `QURAN/staged` is inside `quran`
    although the spellings differ."""
    if not os.path.exists(root):
        return False
    p = os.path.abspath(path)
    while True:
        if os.path.exists(p) and os.path.samefile(p, root):
            return True
        parent = os.path.dirname(p)
        if parent == p:
            return False
        p = parent


def overlap(a, b):
    """Whether one of two directories is, or lies inside, the other."""
    return inside(a, b) or inside(b, a)


def copy_tree(src, dst):
    copied = 0
    for rel in card_files(src):
        s, d = os.path.join(src, rel), os.path.join(dst, rel)
        os.makedirs(os.path.dirname(d), exist_ok=True)
        # Same size is not same content (a rebuilt pack.idx keeps its
        # length): compare the bytes before leaving a file in place.
        if os.path.exists(d) and filecmp.cmp(s, d, shallow=False):
            continue
        shutil.copy2(s, d)  # follows a symlinked source to its contents
        copied += 1
    return copied


def remove_extra(src, dst):
    """Delete what `dst` holds beyond `card_files(src)`; returns the removed
    paths, relative to `dst`."""
    keep = set(card_files(src))
    removed = []
    for root, dirs, files in os.walk(dst, topdown=False):
        rel_dir = os.path.relpath(root, dst)
        for f in files:
            rel = os.path.normpath(os.path.join(rel_dir, f))
            if rel not in keep:
                try:
                    os.remove(os.path.join(root, f))
                except FileNotFoundError:
                    # macOS deletes a file's `._` twin on FAT along with it.
                    continue
                removed.append(rel)
        for d in dirs:
            full = os.path.join(root, d)
            if not os.listdir(full):
                os.rmdir(full)
    return removed


def summarize(paths):
    """`fonts/qpc_v2/ (604 files), fonts/surah_names.ttf`: one entry per folder."""
    by_dir = {}
    for p in paths:
        by_dir.setdefault(os.path.dirname(p), []).append(p)
    out = []
    for d, ps in sorted(by_dir.items()):
        out += ps if len(ps) <= 3 else ["%s/ (%d files)" % (d, len(ps))]
    return ", ".join(out)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("drive", help="card root, e.g. E: or /Volumes/XTEINK")
    ap.add_argument("--pack", default=os.path.join(REPO, "out", "pack"))
    ap.add_argument("--keep-extra", action="store_true", help="leave files in quran/ that the pack does not have")
    a = ap.parse_args()
    root = a.drive if a.drive.endswith(("\\", "/")) else a.drive + os.sep
    if not os.path.isdir(root):
        sys.exit("%s is not a mounted drive" % root)
    if not os.path.exists(os.path.join(a.pack, "pack.idx")):
        sys.exit("%s has no pack.idx: run quran-build build first" % a.pack)
    # Check everything before the first write to the card.
    if overlap(a.pack, os.path.join(root, "quran")):
        sys.exit("%s and %s overlap: build the pack outside the card" % (a.pack, os.path.join(root, "quran")))
    try:
        missing = missing_files(a.pack)
        if not missing:
            check_index(a.pack)
    except (ValueError, struct.error, UnicodeDecodeError) as e:
        sys.exit("%s: bad pack.idx (%s): the card was not changed" % (a.pack, e))
    if missing:
        sys.exit("%s is incomplete (%d files missing, e.g. %s): the card was not changed" % (a.pack, len(missing), ", ".join(missing[:3])))
    n = copy_tree(a.pack, os.path.join(root, "quran"))
    print("quran/: %d files copied" % n)
    if not a.keep_extra:
        gone = remove_extra(a.pack, os.path.join(root, "quran"))
        print("quran/: %d files removed%s" % (len(gone), ": " + summarize(gone) if gone else ""))
    for f in os.listdir(os.path.join(root, "rahl")) if os.path.isdir(os.path.join(root, "rahl")) else []:
        if f.startswith("._"):  # macOS metadata next to rahl.cfg etc.
            try:
                os.remove(os.path.join(root, "rahl", f))
            except FileNotFoundError:
                pass
    rahl = os.path.join(root, "rahl")
    os.makedirs(rahl, exist_ok=True)
    # The project was called Midad: move an older card's midad/ (settings,
    # Wi-Fi, bookmarks, progress) into rahl/ as the firmware would.
    old = os.path.join(root, "midad")
    if os.path.isdir(old):
        names = {"midad.cfg": "rahl.cfg", "midad.log": "rahl.log", "midad.1.log": "rahl.1.log"}
        for f in os.listdir(old):
            to = os.path.join(rahl, names.get(f, f))
            if not os.path.exists(to):
                os.rename(os.path.join(old, f), to)
        try:
            os.rmdir(old)
            print("moved midad/ to rahl/")
        except OSError:
            print("moved midad/ into rahl/; entries rahl/ already had are left in midad/")
    cfg = os.path.join(rahl, "rahl.cfg")
    if not os.path.exists(cfg):
        with open(cfg, "w") as f:
            f.write(DEFAULT_CFG)
        print("wrote", cfg)
    print("done: eject the card properly before removing it")


if __name__ == "__main__":
    main()
