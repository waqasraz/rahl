# Midād — Quran reader for the Xteink X4 Pro (and Kobo)

Offline Quran reader firmware (Rust app, C drivers) whose only job is correct,
crisp, fast rendering of the Madinah Mushaf. See `REQUIREMENTS.md`.

## Layout

```
crates/quran-pack    render-pack format: records, zero-copy reader, writer (no_std + alloc)
crates/quran-core    layout, justification, reflow, rasterizer, output stage (no_std + alloc)
crates/quran-build   PC tool: fetch data + fonts, shape with rustybuzz, write pack, verify
crates/quran-sim     desktop simulator: 480×800 window running quran-core on a pack
crates/quran-kobo    Kobo kiosk frontend (framebuffer, e-ink refresh, touch); see docs/kobo.md
crates/quran-x4      Xteink X4 family frontend as a C static library (no_std); see docs/x4.md
firmware/            PlatformIO project: FreeInk SDK (submodule) + C++ glue around quran-x4
deploy/kobo          launcher, boot-script patch and KoboRoot.tgz builder
deploy/x4            flash.py (backup / install / restore over USB), make_sd.py (card layout)
tools/verify_hb.py   cross-check rustybuzz against real HarfBuzz (uharfbuzz)
tools/check_text.py  cross-check our text, letters and harakat, against Tanzil
docs/pack-format.md  pack format reference
docs/hardware-sourcing.md  device / supplier research for bulk branding
docs/eink-antialiasing.md  how gray text works on the X4 panel (from CrossPoint) and what to change
docs/kobo.md         building, installing and restoring the Kobo kiosk
docs/x4.md           building, installing (without bricking) and restoring on the Xteink X4 family
docs/porting.md      lessons from the Kobo port as a checklist for the X4 Pro and other devices
```

## Build a pack and verify it

```sh
cargo run --release -p quran-build -- fetch --pages 1-3      # cached under data/
cargo run --release -p quran-build -- build --pages 1-3      # → out/pack (mirrors the microSD /quran dir)
cargo run --release -p quran-build -- verify                 # → out/verify/*.png, fails on .notdef
cargo run --release -p quran-build -- hadith --out out/pack --previews out/hadith   # Kobo sleep-screen cards (Sahih al-Bukhari)
cargo run --release -p quran-build -- dump-shaping --pages 1-3
uv run --with uharfbuzz tools/verify_hb.py out/shaping.json data
python3 tools/check_text.py data                             # text vs Tanzil (letters + harakat)
cargo run --release -p quran-build -- audit --pack out/pack_all   # needs a full pack
```

`--pages all` builds all 604 pages (one ~600 KB font per page is downloaded
and cached; `tools/pipeline_all.sh` runs fetch → build → verify → HarfBuzz
check → text check → audit for everything).

Source-data quirks handled by `fetch`/`build`: the `by_page` endpoint lists
some ayahs under the wrong page around boundaries (words carry the true page
number, so pages are assembled from P−1..P+1 and filtered per word), words
with a rub-el-hizb marker contain a space the page fonts cannot render, the
word objects repeat `line_number`, the `/juzs` list is duplicated, and a
surah header may sit on the last line of the previous page. A few words
carry the wrong `line_number` (an ayah-end marker in 84:21 above its own
ayah, words at the edge of a line, and بَعۡدَ مَا in 13:37, which the API keeps
as one word although the Mushaf breaks the line inside it); `LINE_FIXES` in
`crates/quran-build/src/data.rs` corrects them.

`audit` checks a full pack for what the other checks cannot see: every word
of all 6236 ayahs exactly once and in reading order; 114 surah headers,
each followed by its basmalah (not 1 and 9) and its first word; every line's
glyphs identical to QUL's "Mushaf Al Madinah V2 (1421H print)" layout
(fetched into `data/qul_v2/`); Mode B complete with no dotted circles; surah
and juz tables; no glyph off screen. It also reports margin overhang, lines
whose ink touches, and how small marks fare in 4-tone and 1-bit output
(crops in `out/audit/`). `check_text.py` compares our KFGQPC text with the
independent Tanzil Uthmani text: letters must match except three reviewed
spelling conventions, and harakat must match except reviewed encoding
differences.

`verify` writes, per page, `pNNN_gray.png` (16 gray levels), `pNNN_1bit.png`
(thresholded) and `pNNN_sheet.png` (both side by side), plus `ayahs_NNN.png`
sheets of the Mode B reflow.

## Simulator

```sh
cargo run --release -p quran-sim                                # opens out/pack_all (or out/pack) at the saved page
cargo run --release -p quran-sim -- --page 3 --screenshot out/p3.png     # headless
cargo run --release -p quran-sim -- --demo-screens out/screens           # every UI screen as PNG
```

The simulator runs the same code the firmware will: `quran_core::app::App`
(reading position, menu, go-to-page keypad, surah / juz / bookmark lists,
settings, persistence as `key=value` text in `<pack>/state.txt`), a bounded
font store holding the current page font and its neighbours, and the glyph
bitmap cache.

| Key | Action |
|---|---|
| ← / PageDown / Space | next page (reading is right-to-left, so ← is forward) |
| → / PageUp / Backspace | previous page |
| ↑ ↓ Enter Esc | move in lists, select, back |
| M | menu |
| B | toggle bookmark on the current page |
| 0–9 | go to page |
| G | toggle 16-gray / 1-bit |
| H | cycle full / top half / bottom half |
| S | save `out/sim_shotN.png` |

Mouse: left third of the page turns forward, right third back, the middle
opens the menu; drag horizontally to swipe; tap list rows and keypad keys.
The title bar shows the page, render time, glyph cache size and loaded fonts.

## Tests
## Tests

```sh
cargo test
cargo check -p quran-core --no-default-features --target thumbv7em-none-eabi   # no_std check
```

## Data and fonts

- Words, line numbers and `code_v2` glyph codes: quran.com API v4
  `verses/by_page/{n}?words=true&word_fields=code_v2,line_number,page_number,text_qpc_hafs`.
- QPC V2 page fonts: `https://quran.com/fonts/quran/hafs/v2/ttf/p{n}.ttf`.
- KFGQPC Uthmanic Script HAFS v18: `https://quran.com/fonts/quran/hafs/uthmanic_hafs/UthmanicHafs1Ver18.ttf`
  (must be paired with `text_qpc_hafs`).
- Surah names: quran.com `surah-names/v2/sura_names.ttf`; surah *n* is at
  codepoint `0xE000 + hex(n as three decimal digits)`.

Fonts are KFGQPC property for personal, non-commercial use and are never
modified. Personal use only; not for redistribution.
