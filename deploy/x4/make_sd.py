#!/usr/bin/env python3
"""Put the render pack and the reader's folder on a microSD card.

    python deploy/x4/make_sd.py E:            copy out/pack -> E:/quran, create E:/midad
    python deploy/x4/make_sd.py E: --pack out/pack_all

Only files whose contents differ are copied (size first, then a byte
compare), so re-running after a pack rebuild is quick. The card must be
FAT32/exFAT formatted as it came.
"""
import argparse
import filecmp
import os
import shutil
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


def copy_tree(src, dst):
    copied = 0
    for root, _dirs, files in os.walk(src):
        rel = os.path.relpath(root, src)
        out = os.path.join(dst, rel) if rel != "." else dst
        os.makedirs(out, exist_ok=True)
        for f in files:
            if f.endswith(".png"):
                continue
            s, d = os.path.join(root, f), os.path.join(out, f)
            # Same size is not same content (a rebuilt pack.idx keeps its
            # length): compare the bytes before leaving a file in place.
            if os.path.exists(d) and filecmp.cmp(s, d, shallow=False):
                continue
            shutil.copy2(s, d)
            copied += 1
    return copied


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("drive", help="card root, e.g. E: or /Volumes/XTEINK")
    ap.add_argument("--pack", default=os.path.join(REPO, "out", "pack"))
    a = ap.parse_args()
    root = a.drive if a.drive.endswith(("\\", "/")) else a.drive + os.sep
    if not os.path.isdir(root):
        sys.exit("%s is not a mounted drive" % root)
    if not os.path.exists(os.path.join(a.pack, "pack.idx")):
        sys.exit("%s has no pack.idx: run quran-build build first" % a.pack)
    n = copy_tree(a.pack, os.path.join(root, "quran"))
    print("quran/: %d files copied" % n)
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
