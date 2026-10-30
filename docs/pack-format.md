# Render pack format (version 3)

Owned by the `quran-pack` crate. Produced by `quran-build build`, consumed by
`quran-core` on the simulator and the device. Lives at `/quran/` on the microSD:

```
/quran/
  pack.idx            header, font/surah/juz tables, page + ayah offset tables
  pages.bin           Mode A: per page → 15 lines → glyph runs
  ayahs.bin           Mode B: per ayah → shaped glyph run with break flags
  fonts/qpc_v4/p001.ttf … p604.ttf   QPC V4 page fonts (1441H print)
  fonts/hafs.ttf      KFGQPC Uthmanic Script HAFS (v18)
  fonts/surah_names_v4.ttf
  fonts/basmalah_v4.ttf
  fonts/ornaments.ttf  surah header frame + ayah ring (from this repository)
```

Version 3 (the 1441H Mushaf) added the basmalah, ornaments and page-companion
fonts, font kinds 3 to 5, and the page header's `word_gap`; the records are otherwise
those of version 2 (1421H, `fonts/qpc_v2/`, one surah-name glyph per header,
HAFS basmalah), which readers still accept.

All integers are little-endian. Records are fixed size so a reader seeks
directly to `base + i * size` and parses in place; nothing is compressed.
Everything on the device is a slice view over the bytes (`PackIndex`,
`PageData`, `AyahData`), no allocation needed beyond the file buffers.

## Font ids

| id        | font                              | path                         |
|-----------|-----------------------------------|------------------------------|
| 0         | HAFS Unicode font (Mode B, ayah-ring digits) | `fonts/hafs.ttf`  |
| 1..=604   | QPC V4 page font for that page    | `fonts/qpc_v4/pNNN.ttf`      |
| 605       | surah names (V4: name of surah n at U+E000+n, سورة at U+E000) | `fonts/surah_names_v4.ttf` |
| 606       | basmalah (1441H, four word glyphs) | `fonts/basmalah_v4.ttf`     |
| 607       | ornaments: U+E000 header frame, U+E001 ayah ring | `fonts/ornaments.ttf` |
| 1000+p    | page *p*'s companion: its QUL V4 tajweed font, only where the plain page font lacks a glyph (pages 307 and 351); its colour glyphs are stored as their layer glyphs, drawn black | `fonts/qpc_v4_tajweed/pNNN.ttf` |

## pack.idx

### Header (64 bytes)

| off | type   | field          |
|-----|--------|----------------|
| 0   | [u8;4] | magic `QRPK`   |
| 4   | u16    | version = 3 (2 is still read) |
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
| 2   | u8   | kind: 0 page, 1 hafs, 2 surah names, 3 basmalah, 4 ornaments, 5 page companion |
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
PageHeader (16 bytes): page u16, font_id u16, line_count u8, pad u8, glyph_count u16, word_gap u16, reserved [6]
LineRec   (16 bytes) × line_count (always 15)
GlyphRec  (16 bytes) × glyph_count
```

`word_gap`: share of the text width, in thousandths, left for inter-word
gaps on the page's widest line (the rest sets the font size). 20 for the V4
fonts, which carry the print's word spacing in their glyphs; 0 (version 2)
means the reader's default, 14% for the V2 fonts.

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

Ayah lines QUL's 1441H layout centres (`line--center`: pages 1–2, and lines
the print sets short, such as most surah endings) are `Center`; every other
ayah line is `Justify`. A centred line's words are spaced like the page's
justified lines.

A surah header line holds two glyphs of the surah-names font, سورة then the
name, placed by their ink boxes so the line's advance is its ink width; the
reader draws the ornaments font's frame (U+E000) around them. A basmalah
line holds the four glyphs of the basmalah font at the page fonts' scale.

Ayah-end glyphs (`AYAH_END`) are the page font's own medallion; a reader
may draw instead the ornaments font's ring (U+E001) over the glyph's ink box
with the ayah number in Arabic-Indic digits from the HAFS font, taking the
number from the glyph's global ayah index (`quran_pack::ayah_number`).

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
`code_v2` characters with `kern` off: every QPC page font carries the same
six kerning pairs from its first word glyph to the next five (a font-tool
template, -229 to -851 units), which would pull a page's second word into
its first.
