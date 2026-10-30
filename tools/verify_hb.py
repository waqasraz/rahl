#!/usr/bin/env -S uv run --quiet --with uharfbuzz --script
# /// script
# requires-python = ">=3.10"
# dependencies = ["uharfbuzz>=0.40"]
# ///
"""Cross-check rustybuzz shaping against real HarfBuzz.

    quran-build dump-shaping --pages 1-3 --out out/shaping.json
    uv run --with uharfbuzz tools/verify_hb.py out/shaping.json data

Each dumped item is reshaped with uharfbuzz (direction rtl, script Arab,
language ar, default features plus the item's `features`, e.g. `-kern`) and
glyph ids, clusters, advances and offsets are compared. Exit status 1 on any
mismatch.
"""
import json
import sys
from pathlib import Path

import uharfbuzz as hb


def hb_features(spec):
    """HarfBuzz feature strings (`-kern`, `+liga`, `kern=0`) -> uharfbuzz dict."""
    out = {}
    for f in spec:
        if f.startswith("-"):
            out[f[1:]] = False
        elif f.startswith("+"):
            out[f[1:]] = True
        elif "=" in f:
            k, v = f.split("=", 1)
            out[k] = int(v)
        else:
            out[f] = True
    return out


def hb_shape(font_cache, font_path: Path, text: str, features=()):
    font = font_cache.get(font_path)
    if font is None:
        blob = hb.Blob.from_file_path(str(font_path))
        face = hb.Face(blob, 0)
        font = hb.Font(face)
        font.scale = (face.upem, face.upem)
        font_cache[font_path] = font
    buf = hb.Buffer()
    buf.add_str(text)
    buf.direction = "rtl"
    buf.script = "Arab"
    buf.language = "ar"
    hb.shape(font, buf, hb_features(features))
    return [
        {
            "glyph_id": i.codepoint,
            "cluster": i.cluster,
            "x_advance": p.x_advance,
            "y_advance": p.y_advance,
            "x_offset": p.x_offset,
            "y_offset": p.y_offset,
        }
        for i, p in zip(buf.glyph_infos, buf.glyph_positions)
    ]


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    items = json.loads(Path(sys.argv[1]).read_text())
    data_dir = Path(sys.argv[2])
    cache = {}
    bad = 0
    glyphs = 0
    for it in items:
        ref = hb_shape(cache, data_dir / it["font"], it["text"], it.get("features", ()))
        got = it["glyphs"]
        glyphs += len(ref)
        if ref != got:
            bad += 1
            print(f"MISMATCH {it['label']} ({it['font']}): rustybuzz {len(got)} glyphs, harfbuzz {len(ref)}")
            for k, (a, b) in enumerate(zip(got, ref)):
                if a != b:
                    print(f"   #{k}: rustybuzz {a}\n        harfbuzz  {b}")
            if len(got) != len(ref):
                print(f"   length differs; tail rustybuzz={got[len(ref):]} harfbuzz={ref[len(got):]}")
    print(f"verify_hb: {len(items)} runs, {glyphs} glyphs, {bad} mismatching runs (harfbuzz {hb.__version__})")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
