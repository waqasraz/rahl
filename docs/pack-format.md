# Render pack format (version 2)

Owned by the `quran-pack` crate. Produced by `quran-build build`, consumed by
`quran-core` on the simulator and the device. Lives at `/quran/` on the microSD:

```
/quran/
  pack.idx            header, font/surah/juz tables, page + ayah offset tables
  pages.bin           Mode A: per page → 15 lines → glyph runs
  ayahs.bin           Mode B: per ayah → shaped glyph run with break flags
  fonts/qpc_v2/p001.ttf … p604.ttf
  fonts/hafs.ttf      KFGQPC Uthmanic Script HAFS (v18)
  fonts/surah_names.ttf
```

All integers are little-endian. Records are fixed size so a reader seeks
directly to `base + i * size` and parses in place; nothing is compressed.
Everything on the device is a slice view over the bytes (`PackIndex`,
`PageData`, `AyahData`), no allocation needed beyond the file buffers.

## Font ids

| id        | font                              | path                         |
|-----------|-----------------------------------|------------------------------|
| 0         | HAFS Unicode font (Mode B, basmalah) | `fonts/hafs.ttf`          |
| 1..=604   | QPC V2 page font for that page    | `fonts/qpc_v2/pNNN.ttf`      |
| 605       | surah names                       | `fonts/surah_names.ttf`      |

## pack.idx

### Header (64 bytes)

| off | type   | field          |
|-----|--------|----------------|
| 0   | [u8;4] | magic `QRPK`   |
| 4   | u16    | version = 2    |
| 6   | u16    | flags (0)      |
| 8   | u16    | page_count (604; the page table always has 604 slots) |
| 10  | u16    | ayah_count (6236; the ayah table always has 6236 slots) |
| 12  | u16    | surah_count (114) |
| 14  | u16    | juz_count (30) |
| 16  | u16    | font_count     |
| 18  | u16    | reserved       |
| 20  | u32    | fonts_off      |
| 24  | u32    | surahs_off     |
| 28  | u32    | juzs_off       |
| 32  | u32    | pages_off      |
| 36  | u32    | ayahs_off      |
| 40  | —      | reserved to 64 |

### FontRec (48 bytes) × font_count

| off | type | field |
|-----|------|-------|
| 0   | u16  | id |
| 2   | u8   | kind: 0 page, 1 hafs, 2 surah names |
| 3   | u8   | pad |
| 4   | u16  | units_per_em |
| 6   | i16  | ascender |
| 8   | i16  | descender |
| 10  | i16  | line_gap |
| 12  | [u8;4] | reserved |
| 16  | [u8;32] | path, UTF-8, NUL padded, relative to the pack directory |

### SurahRec (32 bytes) × 114

| off | type | field |
|-----|------|-------|
| 0   | u16  | id (1-based) |
| 2   | u16  | first_page |
| 4   | u16  | last_page |
| 6   | u16  | first_ayah (global 0-based ayah index) |
| 8   | u16  | ayah_count |
| 10  | u16  | name_glyph (glyph id in the surah-names font, 0 = none) |
| 12  | u8   | bismillah_pre (1 = a basmalah line precedes the surah) |
| 13  | u8   | pad |
| 14  | [u8;18] | transliterated name, ASCII, NUL padded (e.g. `Al-Baqarah`) |

### JuzRec (8 bytes) × 30

`id u16, first_page u16, first_ayah u16, pad u16`. `first_page` is 0 if the
pack was built without that page.

### PageIdx (8 bytes) × 604

`offset u32, len u32` into `pages.bin`. `len == 0` means the page is not in
this pack (partial builds during development).

### AyahIdx (16 bytes) × 6236

`offset u32, len u32, surah u8, pad u8, ayah u16 (1-based), page u16, pad u16`.
`len == 0` means the ayah is not in this pack.

## pages.bin — one PageRec per page, 16-byte aligned

```
PageHeader (16 bytes): page u16, font_id u16, line_count u8, pad u8, glyph_count u16, reserved [8]
LineRec   (16 bytes) × line_count (always 15)
GlyphRec  (16 bytes) × glyph_count
```

### LineRec

| off | type | field |
|-----|------|-------|
| 0   | u8   | kind: 0 Ayah, 1 SurahHeader, 2 Basmalah, 3 Empty |
| 1   | u8   | align: 0 Justify, 1 Center |
| 2   | u16  | surah (for header / basmalah lines, else 0) |
| 4   | u16  | glyph_start (index into the page's glyph array) |
| 6   | u16  | glyph_count |
| 8   | i32  | advance: Σ x_advance of the line, in `font_id` units |
| 12  | u16  | font_id of the line's glyphs |
| 14  | u16  | pad |

Line kinds are inferred at build time: a surah whose first word is on line
*n* gets a header on line *n−1* (or *n−2* plus a basmalah on *n−1* when
`bismillah_pre`). Surah 1 and 9 have no basmalah line. Lines of the Mushaf
that carry no words and are not headers are `Empty` (pages 1–2 and the last
lines of short pages).

The ayah line that ends a surah (last word is the final ayah marker of its
surah) is `Center`; every other ayah line is `Justify`.

### GlyphRec (16 bytes) — logical (reading) order

| off | type | field |
|-----|------|-------|
| 0   | u16  | font_id |
| 2   | u16  | glyph_id |
| 4   | i16  | x_advance (font units) |
| 6   | i16  | x_offset |
| 8   | i16  | y_offset |
| 10  | u16  | flags |
| 12  | u16  | ayah: global 0-based ayah index, or 0xFFFF |
| 14  | u16  | cluster: Mode A word position (1-based) / Mode B char index |

Flags: bit0 `WORD_START`, bit1 `AYAH_END` (ayah-number glyph), bit2 `SPACE`
(Mode B inter-word space; dropped at line ends), bit3 `BREAK_BEFORE` (Mode B
line-break opportunity).

Runs are stored in **logical order** (reversed from HarfBuzz's visual
output). Layout right-to-left is then:

```
pen = right_margin
for g in glyphs:               # optionally pen -= gap before WORD_START glyphs when justifying
    pen -= g.x_advance * scale
    draw(g, x = pen + g.x_offset * scale, y = baseline - g.y_offset * scale)
```

which is identical to HarfBuzz's left-to-right accumulation of the visual run.

## ayahs.bin — one AyahRec per ayah, 16-byte aligned

```
AyahHeader (8 bytes): glyph_count u16, reserved u16, advance i32 (Σ x_advance, HAFS units)
GlyphRec   (16 bytes) × glyph_count   (font_id is always 0 = HAFS)
```

The text shaped is quran.com's `text_qpc_hafs` for the ayah, including the
trailing ayah number, with the KFGQPC HAFS font (the font and the text
encoding must always be this pair).

## Shaping provenance

All runs are produced by `rustybuzz` (direction RTL, script `Arab`, language
`ar`, default features). `tools/verify_hb.py` reshapes a dump of the same
inputs with real HarfBuzz (`uharfbuzz`) and must report zero mismatches
before a pack is trusted. Mode A lines are shaped as one run per line of
`code_v2` characters so the page fonts' GPOS kerning between word glyphs is
applied.
