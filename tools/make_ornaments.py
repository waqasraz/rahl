#!/usr/bin/env python3
"""Build the ornaments font used by the 1441 Mushaf pages.

Two glyphs, traced from the artwork quran-ios draws over its "Madani Mushaf
(1441)" line pages (both are template images there: the alpha channel is the
shape, tinted with the chrome colour):

  U+E000  surah header frame   UI/NoorUI/.../sura_header.imageset/sura_header2.png
  U+E001  ayah number ring     UI/NoorUI/.../ayah-end-marker.imageset/ayah-end@1x.png

The device then rasterizes them from outlines at whatever size the panel
needs, like any other glyph. The artwork is from quran-ios
(https://github.com/quran/quran-ios), Apache License 2.0; see
crates/quran-build/assets/NOTICE.

Usage (the result is committed; rerun only to change the artwork):

  uv run --with fonttools --with potracer --with numpy --with pillow \\
      tools/make_ornaments.py ~/Documents/quran-ios crates/quran-build/assets/ornaments.ttf
"""

import sys
from pathlib import Path

import numpy as np
import potrace
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from PIL import Image

IMAGES = "UI/NoorUI/Sources/Images/Images.xcassets"
ART = {
    "frame": (0xE000, f"{IMAGES}/sura_header.imageset/sura_header2.png"),
    "ring": (0xE001, f"{IMAGES}/ayah-end-marker.imageset/ayah-end@1x.png"),
}
# Font units per source pixel: half-pixel precision after rounding to integers.
UNITS_PER_PX = 2
UPM = 2048


def trace(png: Path):
    """Outline of the image's alpha channel (alpha > 50% is ink)."""
    im = Image.open(png).convert("RGBA")
    ink = np.array(im)[..., 3] >= 128
    # potracer fills the dark (False) pixels, like potrace on a black-on-white scan.
    curves = potrace.Bitmap(~ink).trace(turdsize=4, alphamax=1.0, opticurve=True, opttolerance=0.2)
    return im.size, curves


def glyph(size, curves):
    w, h = size

    def pt(p):
        # Image y grows down, font y grows up. Mirroring flips every contour's
        # direction; potrace already alternates outer / hole directions, so
        # the non-zero fill stays correct.
        return (p.x * UNITS_PER_PX, (h - p.y) * UNITS_PER_PX)

    tt = TTGlyphPen(None)
    pen = Cu2QuPen(tt, max_err=0.5, reverse_direction=False)
    for c in curves:
        pen.moveTo(pt(c.start_point))
        for s in c.segments:
            if s.is_corner:
                pen.lineTo(pt(s.c))
                pen.lineTo(pt(s.end_point))
            else:
                pen.curveTo(pt(s.c1), pt(s.c2), pt(s.end_point))
        pen.closePath()
    return tt.glyph(), w * UNITS_PER_PX


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    ios, out = Path(sys.argv[1]), Path(sys.argv[2])
    order = [".notdef"] + list(ART)
    glyphs = {".notdef": TTGlyphPen(None).glyph()}
    metrics = {".notdef": (UPM // 2, 0)}
    cmap = {}
    for name, (cp, rel) in ART.items():
        size, curves = trace(ios / rel)
        g, adv = glyph(size, curves)
        glyphs[name] = g
        metrics[name] = (adv, 0)
        cmap[cp] = name
        print(f"{name}: {size[0]}x{size[1]} px, {len(curves)} contours")

    fb = FontBuilder(UPM, isTTF=True)
    fb.setupGlyphOrder(order)
    fb.setupCharacterMap(cmap)
    fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    fb.setupNameTable(
        {
            "familyName": "Midad Ornaments",
            "styleName": "Regular",
            "copyright": "Artwork from quran-ios (github.com/quran/quran-ios), Apache License 2.0",
            "description": "Surah header frame (U+E000) and ayah number ring (U+E001), traced from quran-ios",
        }
    )
    fb.setupPost()
    # Recompute bounding boxes so readers can rely on them.
    fb.font["head"].flags |= 1 << 1
    out.parent.mkdir(parents=True, exist_ok=True)
    fb.save(out)
    print(f"wrote {out} ({out.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
