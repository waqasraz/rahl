#!/usr/bin/env python3
"""Put the render pack and the reader's folder on a microSD card.

    python deploy/x4/make_sd.py E:            copy out/pack -> E:/quran, create E:/midad
    python deploy/x4/make_sd.py E: --pack out/pack_all

Only files whose contents differ are copied (size first, then a byte
compare), so re-running after a pack rebuild is quick. `quran/` then mirrors
the pack: files the pack no longer has (an older pack's fonts, say) are
removed, as are the 600x800 Kobo sleep cards when the pack has the X4's
480x800 ones, and macOS's `._*` metadata files; `--keep-extra` leaves them.
Only the files the pack lists are copied, whatever else its directory holds.
`midad/` (settings, state, log) and the stock firmware's folders are never
touched. The card must be FAT32/exFAT formatted as it came.
"""
import argparse
import filecmp
import os
import shutil
import struct
import sys

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))

DEFAULT_CFG = """# Midad on the Xteink X4 (see docs/x4.md). All keys optional.
# rotate=1            1 = 90 deg clockwise (default), 2 = counter-clockwise
# idle_sleep_min=10   0 disables the idle sleep
# usb_auto_s=20       seconds until a detected cable connects by itself (0 = ask only)
# antialias=1         0 = B/W page turns only
# cache_kib=3072      glyph bitmap cache budget (PSRAM)
# gamma=0.8 contrast=1.0 gray_start=64 threshold=110
# sleep_card=1        0 = keep the page while asleep
# touch_mirror_x=0 touch_mirror_y=0
# inset_top=10 inset_right=8 inset_bottom=4 inset_left=8   pixels the case hides at each edge
# log=1
"""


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
        paths.add(os.path.normpath(raw.split(b"\0", 1)[0].decode("utf-8")))
    return paths


def missing_files(src):
    """Files the pack needs that `src` lacks: its data files and every font
    `pack.idx` lists. The card is left alone unless this is empty, or the
    cleanup would remove a working installation's copies."""
    need = ["pages.bin", "ayahs.bin"] + sorted(pack_fonts(src))
    return [rel for rel in need if not os.path.isfile(os.path.join(src, rel))]


def overlap(a, b):
    """Whether one of two directories is, or lies inside, the other."""
    a, b = os.path.realpath(a), os.path.realpath(b)
    return a == b or a.startswith(b.rstrip(os.sep) + os.sep) or b.startswith(a.rstrip(os.sep) + os.sep)


def wanted(src, rel, fonts):
    """Whether pack-directory file `rel` belongs on an X4 card: the pack's
    own files and the fonts it lists, and the sleep cards with their fonts.
    Anything else in the directory (an older build's fonts, previews) is not."""
    if os.path.basename(rel).startswith("._") or rel.endswith(".png"):
        return False
    if rel in ("pack.idx", "pages.bin", "ayahs.bin", "hadith_480x800.bin") or rel in fonts:
        return True
    if rel.startswith("hadith" + os.sep):  # fonts of the sleep cards
        return True
    # The generic sleep cards are the Kobo's 600x800 ones; the X4 reads its own.
    return rel == "hadith.bin" and not os.path.exists(os.path.join(src, "hadith_480x800.bin"))


def copy_tree(src, dst):
    fonts = pack_fonts(src)
    copied = 0
    for root, _dirs, files in os.walk(src):
        rel = os.path.relpath(root, src)
        out = os.path.join(dst, rel) if rel != "." else dst
        os.makedirs(out, exist_ok=True)
        for f in files:
            if not wanted(src, os.path.normpath(os.path.join(rel, f)), fonts):
                continue
            s, d = os.path.join(root, f), os.path.join(out, f)
            # Same size is not same content (a rebuilt pack.idx keeps its
            # length): compare the bytes before leaving a file in place.
            if os.path.exists(d) and filecmp.cmp(s, d, shallow=False):
                continue
            shutil.copy2(s, d)
            copied += 1
    return copied


def remove_extra(src, dst):
    """Delete what `dst` holds beyond the wanted files of `src`; returns the
    removed paths, relative to `dst`."""
    fonts = pack_fonts(src)
    removed = []
    for root, dirs, files in os.walk(dst, topdown=False):
        rel_dir = os.path.relpath(root, dst)
        for f in files:
            rel = os.path.normpath(os.path.join(rel_dir, f))
            if not (os.path.isfile(os.path.join(src, rel)) and wanted(src, rel, fonts)):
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
    missing = missing_files(a.pack)
    if missing:
        sys.exit("%s is incomplete (%d files missing, e.g. %s): the card was not changed" % (a.pack, len(missing), ", ".join(missing[:3])))
    n = copy_tree(a.pack, os.path.join(root, "quran"))
    print("quran/: %d files copied" % n)
    if not a.keep_extra:
        gone = remove_extra(a.pack, os.path.join(root, "quran"))
        print("quran/: %d files removed%s" % (len(gone), ": " + summarize(gone) if gone else ""))
    for f in os.listdir(os.path.join(root, "midad")) if os.path.isdir(os.path.join(root, "midad")) else []:
        if f.startswith("._"):  # macOS metadata next to midad.cfg etc.
            try:
                os.remove(os.path.join(root, "midad", f))
            except FileNotFoundError:
                pass
    midad = os.path.join(root, "midad")
    os.makedirs(midad, exist_ok=True)
    cfg = os.path.join(midad, "midad.cfg")
    if not os.path.exists(cfg):
        with open(cfg, "w") as f:
            f.write(DEFAULT_CFG)
        print("wrote", cfg)
    print("done: eject the card properly before removing it")


if __name__ == "__main__":
    main()
