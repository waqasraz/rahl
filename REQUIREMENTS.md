# Quran Reader — Xteink X4 Pro firmware (Rust app, C drivers)

## 1. Goal

A personal, offline Quran reader whose **only job is correct, crisp, fast rendering of the Quran**.
No accounts, analytics or extras; the network is used only to set the clock and fetch firmware updates.

- **Device:** Xteink X4 Pro (ESP32-S3, 8 MB PSRAM, 4.3" 480×800 E Ink at 219 ppi,
  touchscreen + page buttons, warm/cool front light, microSD, 1100 mAh). Firmware is unlocked
  on units bought from the official Xteink store.
- **Language:** Rust for everything we write (build tool, core renderer, simulator, app).
  **Hardware drivers stay in C/C++** (from CrossPoint) behind a thin C API — no porting.
- **Development happens first on a desktop simulator** at 480×800, before the device arrives.

## 2. Non-negotiable quality bar

1. **Correct.** Every letter form, ligature, harakah, small letter, tanween form, sukun variant
   and waqf mark renders exactly as in the printed Madinah Mushaf. No mark collisions,
   no dotted circles, no .notdef boxes.
2. **Crisp.** Glyphs rasterized from vector TrueType outlines at the exact target pixel size.
   **No pre-rendered page images.** Anti-aliased to whatever gray levels the panel supports (6.5).
3. **Fast.** Page turn (input → new page visible) ≤ 400 ms on device including e-ink refresh;
   page rasterization ≤ 150 ms on device, ≤ 20 ms on desktop. Next page pre-rendered while idle.

## 3. Key architecture decision: shape offline, rasterize on device

- **All OpenType shaping happens on the PC** in the Rust build tool (`rustybuzz`).
- The tool emits a compact **render pack**: per line, a list of
  `(font_id, glyph_id, x_advance, x_offset, y_offset)` in font units.
- **The device only rasterizes glyph IDs at positions** — no shaping engine on device.
- Genuine vector-font rendering with HarfBuzz-equivalent correctness, cheap enough for ESP32-S3.
- The same pack and the same `quran-core` crate drive both the simulator and the firmware.

## 4. Rendering modes

### Mode A — Mushaf page mode (primary)
- 604 pages × 15 lines, identical to the Madinah Mushaf, **1441H print** (the latest
  King Fahd Complex edition; until 2026-10 the 1421H print with QPC V2 fonts).
- Fonts: **QPC V4 page fonts** (QUL, plain black; one font per page; each word is one
  pre-composed glyph). Look and feel of quran-ios's "Madani Mushaf (1441)".
- Data: per-word `code_v2`, `page_number` from quran.com API v4; the line of every
  word and which lines are centred from QUL's 1441H layout (layout 19).
- Build tool maps codes → glyph IDs via each page font's cmap and stores advances.
- Device lays each line out right-to-left and **justifies to the full line width** at runtime.
- Surah header lines: quran-ios's frame + سورة and the name (QUL V4 surah-name font).
  Basmalah lines from QUL's 1441H basmalah font. Ayah numbers in quran-ios's ring.
- Views: full page (default) and half page (lines 1–8 / 8–15) for larger text on 4.3".

### Mode B — Reflowable ayah mode (secondary)
- Font: **KFGQPC Uthmanic Script HAFS**, with its matching text encoding
  (quran.com `text_qpc_hafs` / QUL equivalent). Never mix Tanzil text with this font.
- Build tool shapes each ayah (RTL, script Arab, lang ar) and stores the glyph run plus
  word-boundary break opportunities.
- Device breaks lines at those opportunities, right-to-left, right-aligned or justified.
- Font size selectable; positions scale from font units.

## 5. Features (MVP)

- Boot straight into the last-read page (no launcher, no menus).
- Page turn: page buttons + left/right tap zones + swipe; RTL-aware, direction configurable.
- Go to: surah list, page number, juz.
- Bookmarks: toggle on current page, list, jump.
- Settings: mode A/B, view (full/half page), font size (B), front light brightness + warmth,
  full-refresh interval, page-turn direction.
- Deep sleep after inactivity; wake on button; current page stays on screen while asleep.

- Sleep screen: a hadith, a clock (local time, Hijri and Gregorian dates) or
  reading progress (the khatam, its finishing date at the reader's pace,
  the last seven days and the streak; review reading kept apart).
- Wi-Fi only on demand, for two things: setting the clock and signed
  over-the-air firmware updates published by CI (docs/ota.md).

Out of scope for now: audio, translations, tafsir, search, tajweed colours, Bluetooth.

## 6. Components

### 6.1 Cargo workspace layout
```
quran-reader/
  Cargo.toml                 # workspace (excludes firmware/, which has its own toolchain)
  crates/
    quran-pack/              # render-pack format: types, reader, writer. no_std + alloc
    quran-core/              # layout, justification, glyph cache, rasterizer. no_std + alloc
    quran-build/             # PC build tool (std): fetch data, shape, write pack, verify
    quran-sim/               # desktop simulator (std): 480×800 window, input emulation
  firmware/                  # ESP32-S3 app (std via esp-idf-svc), own rust-toolchain.toml
    components/x4_hal/       # C/C++ drivers from CrossPoint + C API header (ESP-IDF component)
  tools/verify_hb.py         # one-off cross-check of rustybuzz against real HarfBuzz
  docs/pack-format.md
```

### 6.2 `quran-build` (PC, Rust)
- `fetch` — downloads text/glyph data and fonts, cached locally.
- `build` — shapes with `rustybuzz`, reads fonts with `ttf-parser`, writes the render pack.
- `verify` — renders every page/ayah to PNG via `quran-core`; fails on .notdef glyphs;
  writes side-by-side contact sheets for visual checks.
- `tools/verify_hb.py` (Python `uharfbuzz`): shapes a sample of ayahs with real HarfBuzz and
  diffs glyph IDs/positions against `rustybuzz` output. Must match before trusting the pack.

### 6.3 Render pack (binary, on microSD)
```
/quran/
  pack.idx            # header, version, offsets for pages/lines/ayahs, surah & juz tables
  pages.bin           # Mode A: per page → lines → glyph runs
  ayahs.bin           # Mode B: per ayah → shaped glyph run + break opportunities
  fonts/qpc_v4/p001.ttf … p604.ttf
  fonts/qpc_v4_tajweed/pNNN.ttf   # only for pages whose plain V4 font lacks a glyph
  fonts/hafs.ttf
  fonts/surah_names_v4.ttf
  fonts/basmalah_v4.ttf
  fonts/ornaments.ttf          # header frame + ayah ring, traced from quran-ios
```
- Little-endian, fixed-size records, direct-seek offsets; zero-copy parsing where possible.
- Format documented in `docs/pack-format.md` and owned by `quran-pack`.

### 6.4 `quran-core` (shared, no_std + alloc)
- Inputs: a page's glyph runs + font bytes. Output: an 8-bit coverage framebuffer.
- Font parsing: `ttf-parser` (no_std). Rasterizer: `ab_glyph` / `ab_glyph_rasterizer` with
  `libm`, or another no_std rasterizer that renders **by glyph ID**.
- Glyph cache (LRU, keyed by font_id + glyph_id + pixel size), allocated in PSRAM on device.
- Font cache: current page font + neighbours only (never all 604).
- Output stage: 8-bit coverage → panel format via tunable gamma/contrast curve,
  with a 1-bit threshold path (see 6.5).
- No platform code, no `std`, no unsafe except where a dependency requires it.
- Unit tests run on the host (`cargo test -p quran-core`).

### 6.5 Display output — verify on arrival
- Determine whether the X4 Pro panel/driver supports **grayscale text (e.g. 4-level)** or only
  **1-bit**:
  - grayscale → anti-aliased glyphs with tuned gamma;
  - 1-bit → careful threshold + font-weight tuning (no dithering on text); prefer half-page view.
- **Research (2026-10-24, see `docs/eink-antialiasing.md`):** the panel does **4 tones**
  via a B/W base refresh plus a gray pass (two mask planes), as CrossPoint ships today.
  Controller varies by batch (SSD1677 / UC8179 / UC8279); query gray support at runtime.
  Still to verify on the device: band edges for Uthmani text and the page-turn cost.
- Fast partial refresh for page turns; full refresh every N pages (default 6).

### 6.6 `quran-sim` (desktop, Rust)
- 480×800 window (`embedded-graphics-simulator` or `minifb`), running `quran-core` with the
  same output stage as the device (gray and 1-bit modes switchable).
- Keyboard = page buttons; mouse = taps/swipes. Main dev loop until hardware arrives.
- Reads the pack from a local folder that mirrors the microSD layout.

### 6.7 `firmware/` (ESP32-S3)
- Rust std on ESP-IDF via `esp-idf-svc` / `esp-idf-hal`; toolchain installed with `espup`;
  flashed with `espflash`.
- **Drivers stay in C/C++.** Copy CrossPoint's display, touch, buttons, front light, battery
  and SD code into `components/x4_hal/` as an ESP-IDF component. If the sources are C++/Arduino,
  wrap them with `extern "C"` functions (and pull in arduino-esp32 as a component only if needed).
- Expose one header, `x4_hal.h`, and generate bindings through `esp-idf-sys`
  (`[[package.metadata.esp-idf-sys.extra_components]]` with `bindings_header`).
- Minimal C API (adjust names to what the drivers actually offer):
  ```c
  int  x4_display_init(void);
  void x4_display_write(const uint8_t *buf, int x, int y, int w, int h, int bpp);
  void x4_display_refresh(int mode);          // 0 = fast partial, 1 = full
  int  x4_display_gray_levels(void);          // 2 for 1-bit, 4/16 if supported
  int  x4_touch_read(int *x, int *y, int *pressed);
  uint32_t x4_buttons_read(void);             // bitmask
  void x4_frontlight_set(int brightness, int warmth);   // 0..100 each
  int  x4_battery_percent(void);
  int  x4_sd_mount(const char *mount_point);
  void x4_sleep(void);                        // deep sleep, wake on button
  ```
- Rust side: a safe wrapper module (`hal.rs`) over these bindings; all app logic, input handling,
  settings/bookmarks persistence (NVS or a file on SD) and rendering live in Rust.
- Until X4 Pro support lands in CrossPoint (Xteink is an official partner), start from the
  X4 driver code and adapt pins/peripherals once known. Document how to restore stock firmware.

## 7. Development order

1. `quran-pack` + `quran-build`: pack for pages 1–3; `verify` PNGs; `verify_hb.py` cross-check.
2. `quran-core` + `quran-sim`: page 1 at 480×800 in gray and 1-bit modes.
3. All 604 pages + navigation + bookmarks in the simulator; measure render time.
4. Mode B in the simulator.
5. Device bring-up: `x4_hal` component builds; display, buttons, touch, front light, SD, sleep
   tested from a tiny Rust test app.
6. Firmware app on device using `quran-core`; tune gamma/weight on the real panel;
   measure page-turn time.

## 8. Acceptance criteria

- [ ] `rustybuzz` output matches HarfBuzz (`verify_hb.py`) for the sample set.
- [ ] Pages 1, 2, 50, 255, 293, 377, 604 match the printed Madinah Mushaf (line breaks,
      word order, marks) side by side with quran.com.
- [ ] Spot checks: small alif (e.g. ٱلرَّحْمَٰنِ), sajda marks, iqlab meem, madd marks,
      sukun variants, waqf signs (ۖ ۗ ۚ ۛ ۘ).
- [ ] `verify` reports zero .notdef glyphs across all 604 pages and 6236 ayahs.
- [ ] Simulator page render ≤ 20 ms; device page render ≤ 150 ms; device page turn ≤ 400 ms.
- [ ] Boots into last page; bookmarks and settings survive power loss.
- [ ] Buttons, taps and swipes all turn pages; direction setting respected.
- [ ] Front light brightness and warmth adjustable in-app.

## 9. Licensing / sources

- Fonts: KFGQPC (King Fahd Glorious Quran Printing Complex) — personal, non-commercial use;
  do not modify font files.
- Data: quran.com API v4 / Tarteel QUL; Tanzil for cross-verification only.
- Drivers: keep the FreeInk SDK's licence and attribution (`firmware/freeink-sdk`).
- Raḥl's own code: PolyForm Noncommercial 1.0.0 (`LICENSE.md`): free for personal and
  other non-commercial use, no selling. Fonts and data keep their own terms; see
  `THIRD_PARTY.md`.
