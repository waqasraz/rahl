# Anti-aliased text on the X4 Pro (research notes, 2026-10-24)

What we know about gray text on e-ink, mostly from reading CrossPoint Reader
and its FreeInk SDK (both MIT), which already ship anti-aliased text on the X4.
Checked against `daveallie/crosspoint-reader` @ `f771653` (2026-10-24) with
`freeink-sdk` @ `37d272d`. Use it to finish REQUIREMENTS.md section 6.5.

## Answer to the 6.5 question: 4 tones, not 16

- The X4 Pro glass is a B/W panel, but the controller can show **4 tones**
  (black, dark gray, light gray, white) through a second waveform pass. That
  is 2 bits per pixel. There is no 16-level path.
- The controller **varies by production batch**: SSD1677 (original units),
  UC8179 or UC8279. Same glass and pins. The SDK picks the driver at boot from
  the OEM NVS value `hw_calib/screenType`. All three support 4-tone output.
- The SDK exposes `grayscaleCapabilities(mode)`. Query it at runtime and fall
  back to 1-bit when it reports no support (also the case while the display
  is inverted). Re-query after changing inversion.
- Native scan is 800×480 landscape; we draw 480×800 portrait and rotate.

Source: `freeink-sdk/docs/grayscale-capabilities.md`,
`freeink-sdk/docs/xteink-x4pro-support.md`.

## How CrossPoint draws an anti-aliased page

Two modes exist. CrossPoint uses **Overlay** for text and **Absolute** for
images.

**Overlay (text):**
1. Draw the page in pure B/W. Every glyph pixel with *any* gray level
   (≥ 25 % coverage) becomes black. Show it with a fast refresh (or a half
   refresh every N pages). The page is readable at this point.
2. Save the B/W buffer, then render the page twice more into two mask planes:
   - LSB plane: set for **dark gray** pixels.
   - MSB plane: set for **dark and light gray** pixels.
   Encoding (LSB, MSB): dark = (1,1), light = (0,1), B/W = (0,0).
3. Run the gray waveform, which lightens the masked pixels from black to
   their gray. Restore the B/W buffer.

**Absolute (images):** two full planes describe every pixel:
black (0,0), dark (1,0), light (0,1), white (1,1). One activation, no B/W
intermediate.

The cost: the user guide says anti-aliasing "slows down page turns slightly".
It is a setting, on by default. Code: `src/activities/reader/ReaderUtils.h`
(`renderAntiAliased`), `lib/GfxRenderer/BitmapHelpers.h` (`grayPlanePixel`).

## How they quantize glyphs

From `lib/EpdFont/TtfEpdFont.cpp` and `scripts/fontconvert.py`:

| Coverage | Level |
|---|---|
| < 25 % | white |
| 25–50 % | light gray |
| 50–75 % | dark gray |
| ≥ 75 % | black |

Plain floor thresholds, no gamma. Starting the ink at 25 % (not 50 %) was a
deliberate choice: at 50 %, strokes printed visibly thinner.

They also turn on FreeType **full auto-hinting plus stem darkening**. Their
reason: the B/W pass inks at a threshold, so without hinting the same stem
prints 1 px or 2 px wide depending on where it lands, and letter weights look
uneven. Stem darkening pushes borderline-thin strokes over the threshold.

## How our output stage compares

`quran-core/src/output.rs` with the default tone curve (gamma 0.8) and
`to_gray(levels = 4)` gives:

| Coverage | Ours | CrossPoint |
|---|---|---|
| white | 0–11 % | 0–25 % |
| light gray | 11–42 % | 25–50 % |
| dark gray | 42–80 % | 50–75 % |
| black | 80–100 % | 75–100 % |

Ours inks faint edge pixels much earlier (from 11 %). On a 4-tone panel that
may read as a gray halo around Uthmani glyphs rather than sharper edges. That
needs checking on the panel; don't assume either is right for Arabic.

## What to change

Status 2026-10-24: items 1, 2, 3 and 5 are done (`quran-core/src/output.rs`:
`ToneBands`, `to_tones`, `to_planes`, `Planes`; simulator `--preview x4`).
First look at page 2: 4-tone is close to 16-gray and the harakat survive;
the B/W base pass is visibly bolder and fills in the ayah medallion, but it
only shows for a moment. Preview gray levels are a guess (`TONE_LUM`) until
measured on the panel.

1. **Output planes.** Add an output that emits the three buffers the panel
   wants: a 1 bpp B/W base, plus LSB and MSB masks (Overlay encoding). Keep
   `to_1bit` for panels or modes without gray.
2. **Configurable band edges.** Replace round-to-nearest in `to_gray` with
   explicit thresholds (default 25/50/75 % to match CrossPoint), still after
   the tone curve, so both can be tuned in the simulator.
3. **Base-pass threshold.** The B/W pass must ink at the same edge as the
   lightest gray band, or the gray pass reveals pixels the base never drew.
4. **No hinting in our pipeline.** `ab_glyph` doesn't hint, and the Quran
   fonts carry little hinting anyway. Watch for uneven stems in the B/W pass.
   Our `contrast` multiplier is the stand-in for stem darkening, and it matters
   most for the thin harakat, which must survive the 25 % cut.
5. **Simulator.** Add a "X4 4-tone" preview that shows the B/W base first and
   then the gray pass, with the band edges as live settings.
6. **HAL API.** Replace `x4_display_write(..., bpp)` in REQUIREMENTS.md 6.7
   with calls that match the SDK: `x4_display_gray_caps()`, base write +
   refresh, then `x4_display_write_gray_planes(lsb, msb)` + gray activation.
7. **Settings.** An anti-aliasing toggle (on by default), because it costs
   page-turn time against our 400 ms budget. Measure on device.
8. **Sunlight fading.** White X4 units can fade in direct sunlight; CrossPoint
   has an opt-in software fix (`fadingFix`), which also disables async base
   refresh. Keep in mind when measuring page turns.

## Striped alifs and lams: error diffusion (2026-10-29)

First reading on the X4 Pro (page 417, ink=normal): the alifs and lams looked
striped, as if built from short segments with a gray notch between them.

Cause: at the X4's text size these stems are only ~1.1 px wide and they lean
(an alif drifts about 1 px in 12 rows, the lam of lam-alif 1 px in 5). Rows
where the stem lands on one pixel come out as one black pixel; rows where it
straddles two come out as a gray pair (dark + dark, or black + light). With
fixed band edges every pixel is rounded on its own, so the stem alternates
between a thin black segment and a wider gray one every few rows. The
gamma 0.8 curve makes it worse: the straddling rows get ~1.33 px of ink
against 1.0 px for the aligned ones. That periodic change of weight and
position, at a period the eye is most sensitive to (~0.5 mm), is the stripe.
It is ordinary aliasing ("jaggies"), made coarse by having only four tones.

Fix (`quran_core::output::diffuse_planes`, the default; `diffuse=0` in
`midad.cfg` goes back to the bands): Floyd–Steinberg error diffusion,
serpentine, run on the ink after the tone curve. Each ink pixel takes the
tone nearest its ink plus the error its neighbours gave it, and passes its
own rounding error to its ink neighbours only (shares renormalised among
them), so nothing leaks onto the paper around a glyph. The error a pixel
takes is clamped to 26/255 so a flat dark-gray mark (the ayah rings, the
header frame, drawn at `CHROME_INK`) never gains a black pixel.

Measured on eight pages (2, 50, 187, 300, 417, 453, 520, 600) against the
256-level rendering, after a Gaussian blur standing in for the eye at reading
distance (RMS error ×1000, ink=normal):

| | blur σ 1.0 px | blur σ 1.5 px | black px in the rings |
|---|---|---|---|
| bands 64/128/192 | 21.3 | 14.4 | 0 |
| error diffusion | 12.4 | 6.5 | 0 |

The gain holds for every stroke direction (near-vertical, near-horizontal,
diagonal, curves). Variants tried and dropped: error pushed only along the
row (perfect stem weight, but it shifts stems sideways and dithers flat
edges), across-stroke diffusion by the local gradient, wider kernels
(Jarvis–Judice–Ninke, Sierra), a dead zone instead of the clamp. Plain
round-to-nearest bands sit in between (15.5 / 9.9).

The error is computed against the panel's two grays (`GrayLevels`), which
start as an evenly spaced guess; measuring them sharpens the diffusion.

## Measuring the two grays (2026-11-03)

`gray_light` / `gray_dark` in `midad.cfg` (ink %, defaults 81 / 93 since the measurement below; 33 / 67 before) set the
levels the diffusion rounds against (`quran_core::output::GrayLevels`; the
simulator takes `--gray-light` / `--gray-dark`). To measure them, put
`gray_test=1` in `midad.cfg`: Settings then ends with a **Gray test** row.
The screen is drawn in exact tones, with no curve and no diffusion
(`App::raw_tones`, `output::raw_planes`):

- four large patches, white / light / dark / black, to photograph;
- two ladders, each rung the gray on the left and black-and-white Bayer
  dither of a known ink % on the right (light 40–85, dark 55–100; first
  15–60 and 45–90, which the X4 Pro's grays turned out to lie beyond).

Either reading works:

1. **Photo** (preferred). Even, diffuse light, no glare, phone square to
   the screen, exposure locked on the white patch. From the image, decode
   sRGB to linear and take
   `ink = (L_white - L_patch) / (L_white - L_black)` for light and dark.
2. **By eye.** At reading distance, the rung where both halves look the
   same. One-pixel dither spreads a little on e-ink (dot gain), so the
   dither reads somewhat darker than its number; by-eye readings run a few
   percent low against the photo.

Then set `gray_light` / `gray_dark` (and, once settled, the defaults in
`GrayLevels`, so readers updating over the air get them too).

**Result, X4 Pro (2026-11-03).** One photo (phone, daylight), each patch
divided by the paper right beside it to cancel the uneven light (the paper
varied ±10 % across the screen): **light gray ≈ 81 % ink, dark gray ≈ 93 %**.
Both sit near black; the light patch is darker than the 60 % rung of its
ladder (the dither ladders, after dot gain, read 16–80 % and 51–94 %). These
are now the defaults (`GrayLevels::default`, `gray_light=81 gray_dark=93`).

What it changes (`--example gray_levels`, eight pages, ink=dark, tones shown
at the measured levels against the ink the curve asks for, blur σ 1 px):

| rounding against | blur RMS ×1000 | ink shown | faint edge px (< 30 %) inked |
|---|---|---|---|
| the old guess 33 / 67 % | 76.0 | 120 % | 50 % |
| the measured 81 / 93 % | 22.8 | 100 % | 0 % |

With the guess, every edge pixel the diffusion made "light" showed at 81 %,
so text came out about a fifth heavier than its coverage. Now faint edge
pixels go to paper and their ink moves into the stroke. Raising
`DIFFUSE_CLAMP` (tried 26–1000) changes the error by under 10 %, so it stays.
The ayah rings and header frame (`CHROME_INK`) now come out as solid light
gray (81 %), a step lighter than the text, instead of dark gray (93 %).

## Bold (2026-11-03)

Bold used to dilate the whole canvas (every pixel ≥ 60 % of its darkest
neighbour) and steepen the curve to gamma ×0.6, contrast ×1.4. That
thickened the ayah rings, the header frame and the menus along with the text,
and filled the narrow gaps between harakat and their letters and inside
small loops (و, ه, ص, the صلى sign). Now the glyph cache thickens each text
glyph on its own as it is rasterized (`GlyphCache::set_bold`,
`canvas::embolden`): every pixel grows to 60 % of its darkest 4-neighbour,
except a paper pixel with stroke within two pixels on both opposite sides,
which is a narrow gap and stays paper. Bold uses Dark's curve. Marks drawn
lighter than the text (`CHROME_INK`) and anything drawn outside the cache
keep their weight.

Measured on eight pages (`cargo run --release -p quran-sim --example
bold_weight`), X4 tones, against Normal. The example rounds against
`GrayLevels::default()`; the first columns are from before the panel was
measured (evenly spaced 33 / 67 %), the last are what it prints now (81 /
93 %):

| | ink, 33/67 | gaps filled, 33/67 | ink, 81/93 | gaps filled, 81/93 |
|---|---|---|---|---|
| dark | 130 % | 0.4 % | 130 % | 0.0 % |
| old bold | 247 % | 79 % | 247 % | 76 % |
| new bold | 205 % | 10 % | 205 % | 0.7 % |

## Subpixel glyph placement (2026-11-03)

The glyph cache used to floor x to a quarter pixel (up to 1/4 px off,
always leftwards) and round y to a whole pixel (up to 1/2 px). Marks sit at
fractional heights over their letters, so the y rounding moved harakat up to
half a pixel against their base. Now both snap to the nearest quarter pixel
(`cache::X_PHASES`, `Y_PHASES`). Against an exact (uncached) render of eight
pages (`--example glyph_phases`), RMS ×1000 over ink:

| | coverage | X4 tones, blur σ 1 | cache entries | KiB |
|---|---|---|---|---|
| x floor /4, y whole px (old) | 120.0 | 45.0 | 1065 | 1688 |
| x nearest /4, y whole px | 112.8 | 42.3 | 1065 | 1702 |
| x nearest /4, y /4 (now) | 76.0 | 28.6 | 1132 | 1780 |
| x nearest /8, y /2 | 84.5 | 31.6 | 1138 | 1758 |

The device's cache budget (3 MiB) holds this easily.

## Other prior art

- **Foulad eInk** (MIT, fork of CrossPoint, X4/X3): Arabic-first firmware
  with the full Quran in Uthmani script, ayah markers and RTL layout. It
  reflows with a general Arabic font; it is not a page-exact Mushaf. It needs
  a `--reposition-marks` font conversion step to place harakat correctly.
  Worth flashing for a side-by-side comparison.
  https://github.com/sfoulad/foulad-eink
- **Kindle / Kobo:** old MobileRead threads show stock Kindles breaking
  vowel-marked Arabic, and KOReader shaping it correctly. Nothing published on
  grayscale vs 1-bit for Quran text.
- **FreeInk SDK also documents the LilyGO T5 S3**
  (`freeink-sdk/docs/lilygo-t5s3-support.md`), our second ESP32 target.

## Sources

- CrossPoint Reader: https://github.com/daveallie/crosspoint-reader
- CrossInk fork: https://github.com/uxjulia/crossink
- Foulad eInk: https://github.com/sfoulad/foulad-eink
- MobileRead, Kindle Arabic diacritics (2015): https://www.mobileread.com/forums/showthread.php?p=3064773
- MobileRead, KOReader Arabic (2022): https://www.mobileread.com/forums/showthread.php?p=4214796
