# Raḥl

An offline Quran reader for e-ink: the Xteink X4 Pro and Classic, and the
Kobo Mini and Glo HD, with experimental support for the BOOX Picco. It shows the Madinah Mushaf (the 1441H print), all
604 pages, crisp and fast; it keeps count of your daily reading; and it
helps you memorize, with reviews it schedules for you and a parent or
teacher listening. No account, and no internet needed to read.

<p align="center">
  <a href="docs/media/rahl-demo.mp4"><img src="docs/media/rahl-demo.gif" width="800" alt="Raḥl on the X4 Pro: reading a page, the sideways view, the daily goal and progress screen, then a Memorize review with a listener"></a>
</p>

<sub>Every frame is the X4 Pro's own panel, read back over USB with a developer build of the firmware.</sub>

**Install it yourself:** on an Xteink X4 Pro / Classic, open the
[web installer](https://rahl-ota-production.up.railway.app/flash) in Chrome or Edge.
On a BOOX Picco, use the
[Picco web installer](https://rahl-ota-production.up.railway.app/flash/picco)
(experimental: not yet tested on a real Picco, and it replaces the BOOX
software, after a full backup; see [docs/picco.md](docs/picco.md)).
Or download a build from the [Releases page](https://github.com/waqasraz/rahl/releases)
and follow [docs/flashing.md](docs/flashing.md) (X4, Kobo Mini / Glo HD).

**Contents:** [Reading](#reading) · [Reading progress](#reading-progress) ·
[Memorize](#memorize) · [Clock, Wi-Fi and updates](#clock-wi-fi-and-updates) ·
[Developing](#developing) · [License](#license)

## Reading

<img src="docs/images/x4/reading.png" width="240" alt="A page of the Madinah Mushaf on the X4 Pro"> <img src="docs/images/x4/sideways.png" width="400" alt="The sideways view: larger text, each page in three screens">

Pages are the Madinah Mushaf in four tones of gray on the X4. Turn the
reader on its side for text 71% larger, each page shown as three screens.
The menu takes you to a page, surah or juz, your bookmarks, Memorize and
Reading progress. The line at the top of the page can count the day's
pages toward your goal; see below.

## Reading progress

<img src="docs/images/x4/progress.png" width="240" alt="Reading progress: khatam percentage, today's goal, finish date, the week's pages and the streak"> <img src="docs/images/x4/progress-sideways.png" width="400" alt="The progress screen in the sideways view">

Menu → Reading progress follows the reading (`quran_core::progress`). A
page counts when the reader turns on from it after at least 20 seconds on
it, so flipping through to find a place does not. The khatam follows the
reader through the Quran in order: it begins when Al-Fatiha and the first
page of al-Baqarah are read one after the other (Al-Fatiha recited on its
own starts nothing), or by hand: "Continue khatam here" for one begun on
paper, "Start a new khatam". Reading its next page moves it on, and so
does a page or two past it reached by turning pages (a page turned twice
by mistake), never by a jump. Reading anywhere else, such as review or
al-Kahf on a Friday, counts toward the day's pages and the streak and
leaves the khatam where it is, unless the khatam has come to that very
page; the places card brings the reader back to it. A turn on from page
604 completes it.

A daily goal (Reading progress → Daily goal: none, or 1 to 40 pages a
day) is shown with how long the khatam would take at each choice and the
day it would be complete. Only khatam pages count toward it; review is
extra.

The page's running header has a small bar between the juz and the surah
name (Settings → Progress bar): the pages left in the surah, in the juz,
or the day's pages toward the goal ("3 of 5 today", then "goal met"). The
goal's bar shows the surah's while there is no goal, khatam or date to
count by.

Chosen as the sleep screen (Clock & sleep, or Reading progress → Sleep
screen), it shows the khatam as a ring of the 30 juz on the clock's star
lattice, the day's goal and the pages left in the current juz as bars,
the day the khatam will be complete at the goal (else at the pace of the
last two weeks; Gregorian and Hijri), the last seven days as bars (khatam
pages solid, review hollow, the goal as a dashed line) beside the streak,
and Sahih al-Bukhari 6464 on keeping to a deed. It is drawn once as the
reader goes to sleep and never woken for; the day's goal is named by its
weekday ("Tuesday's goal"), so it reads true the next morning too. The
daily upkeep redraws it, also when it sets the clock for the first time.
Without the clock set it shows the khatam and the totals. `cargo run -p
quran-sim --example progress_preview` renders its states for the X4 (also
sideways) and the Kobo.

## Memorize

<img src="docs/images/x4/memorize.png" width="180" alt="The Memorize dashboard"> <img src="docs/images/x4/memorize-map.png" width="180" alt="Memorize progress map: the surahs of Juz Amma as stones"> <img src="docs/images/x4/listen.png" width="180" alt="Review with a listener: a slipped word is boxed"> <img src="docs/images/x4/stamp.png" width="180" alt="After a listening review: confirm memorized, not yet, or don't count it">

Menu → Memorize helps a learner keep up hifz (`quran_core::hifz`, the
screens in `quran_core::app::hifz`). Settings & goals → What to memorize picks the
set and its order: Juz Amma from An-Nas back (the default, as most
children begin) or from An-Naba on, Juz 29-30, or the whole Quran from
Al-Baqarah on or from An-Nas back.

The dashboard keeps the lesson, Start next review, the surah/page library,
Choose / change lesson, Progress map, Next goal and Settings & goals in fixed
positions, the day's work first. Start next review shows the remaining
scheduled count; when none are scheduled, the same row opens the library
for optional practice. After a review the cursor waits on the next one, and
the day's last review ends on a "Done for today" screen. What is reviewed
today comes off the Daily review amount, so the day does finish even with a
backlog.

Next goal sets a near goal, where Finish by is for the whole set. It asks
how far to get from the first part not yet memorized (the next surah or
page, 2, 3, 5 or 10 of them, the rest of a long surah, the rest of the juz)
and then by when (a week to a year, only the days that suit the stretch,
each with the pace it asks for: "a surah every 4 days"). The dashboard row
shows the goal, its day and the count ("At-Takathur by Sat 21 Nov: 1 of 3
surahs"), a note under the rows says what is left and whether the learner is
on pace, and the Done for today and sleep screens carry it too. The stamp
that reaches the goal says so on the celebration screen (and how many days
early), and the next tap opens Next goal to choose another. It is the state
file's `hifz_target=start,end,surah,ayah,surah,ayah` line (the days, and the
first ayah of its first and last parts), or `hifz_target=off`.

Settings & goals → Reviews checked by says who checks the day's reviews: the
learner alone (the words hidden, an ayah shown at each tap, then "how did it
go?", the cursor waiting on the middle answer), or a listener (a parent or
teacher: Start next review opens the full text, and the slips tapped grade
the review).

The first time Memorize is opened it starts the Setup guide, a question a
screen: what to memorize, what is known already, a deadline (each with the
pace it needs), the review each day, the practice days, who checks the
reviews; it ends on the first lesson. The guide stays on the dashboard
(Setup guide) to go through again, and Back steps back.

To set up by hand in Settings & goals, choose What to memorize, optionally set Finish by, choose the
Daily review amount, Practice days per week and who checks the reviews, then
add anything Already memorized (what is memorized already stays ticked). Settings save immediately. Tap the left/right half of a setting
to step backward/forward; with buttons, use Up/Down to select and Prev/Next
to change. The selected setting has an explanation below the rows. The
weekly target counts practice days in the last seven days, not fixed weekdays.

The unit of review is a part: a whole surah when it is three pages long
or less (every surah of Juz Amma and Juz Tabarak), else one page of it,
as the long surahs are learned page by page (Al-Baqarah is its 48 pages,
cut by the pack's own pages). The review a day is counted in pages.

Each day's work follows the madrasa's three parts: the new lesson from
class (sabaq: Choose / change lesson sets the surah and ayat), the recent parts
(sabqi) and the older ones on a rotation (manzil), as many as the day's
review holds, most overdue first. Reviews are spaced on a ladder of 1, 2,
4, 7, 14, 30 and 60 days: a clean recitation moves a part up, a slip or two
keeps it where it is, needing help sends it back down.

Settings & goals → Already memorized enters what a learner knows from before:
the set's surahs to tick for Juz Amma or Juz 29-30, the 30 juz for a
whole-Quran set. They join the rotation as memorized, on the shortest
rung (a week at least) whose interval holds them at the day's review, and
their first reviews are spread over it, so a learner who knows ten juz is
not handed ten juz on the first day. Memorized parts outside the set are
reviewed all the same.

- Practice runs on the page itself. Recite from memory hides the surah's
  words (a line where each was, the ayah rings left as anchors, the rest
  of the page faint); each tap shows the next ayah to check against and
  the page follows the surah. Recite with hints leaves each ayah's first
  word as a prompt; Read it shows the part with everything else faint.
  The band at the top ends it, then the learner says how it went.
- Review with a listener is for a parent or teacher: the full text, and a tap on
  each word that slips boxes it. Done → stamp it memorized (or not yet).
  Only a stamp makes a surah memorized; the learner's own "I know it" makes
  it ready to be heard. Caught words are kept per surah as words to watch:
  thinly boxed on the page wherever they show in practice and at the next
  listening. With more than two slips, "Not yet" is the answer offered first.
- I prayed with it today keeps a surah fresh without moving it up.
- The mountain shows the set as stones climbed in learning order, each in
  the gray its freshness has: black just reviewed, then dark gray, then an
  outline as it fades. A set of more than 64 parts (the whole Quran) is
  drawn as its juz, each filling as its pages are memorized; a tap on one
  lists its pages. Chosen as the sleep screen (Settings & goals, or Clock &
  sleep) it shows the lesson, completed and remaining reviews, the next review's
  surah/ayat/page, the near goal (else the whole set's deadline and required
  weekly pace), a labeled
  progress map, the week (days with work
  against a target of days a week, so a missed day does not break
  anything) and the next reward.
- Settings & goals → Name & rewards sets the learner's name and the rewards
  with the on-screen keyboard; a reward's row moves the count it is earned
  at (below 1 takes it off). They are the state file's
  `hifz_reward=5,Bike ride with Baba` and `hifz_name=Yusuf` lines.

`cargo run -p quran-sim --example hifz_preview` renders the sleep screen
for the X4, the Mini and the Glo HD; `--demo-screens` includes the
Memorize screens.

## Clock, Wi-Fi and updates

Every sleep screen (hadith, clock, reading progress, Memorize) shows the
battery level as the device went to sleep, when the device reports one.

The sleep screen can show a clock instead of a hadith (Menu → Clock &
sleep): the time inside a pointed arch on a tiled wall of eight-pointed
stars, the day in Arabic and English, the Hijri date (Umm al-Qura, with a
±2 day correction) in Arabic and English, the Gregorian date and a dhikr
for the day. Its type is shaped on the PC from Amiri and Aref Ruqaa (SIL
OFL) by `quran-build clock-assets` and embedded in the firmware
(`crates/quran-core/assets/clock.bin`), so the X4 redraws it once a minute
without the card. `cargo run -p quran-sim --example clock_preview` renders
it for the X4 and the Kobo.

Wi-Fi is switched on only to set the clock and to fetch updates (Menu →
Wi-Fi & updates; also for a few seconds once a day while the reader
sleeps, and not again for six hours when that fails). Every merge
to `main` is tested, built, signed and published by CI; the readers check
the signature, the build and the pack version before they install
anything. docs/ota.md has the details, including the first install over USB.

## Developing

Firmware: a Rust app with C drivers, whose only job is correct, crisp,
fast rendering of the Madinah Mushaf. `REQUIREMENTS.md` has the
requirements.

### Repository layout

```
crates/quran-pack    render-pack format: records, zero-copy reader, writer (no_std + alloc)
crates/quran-core    layout, justification, reflow, rasterizer, output stage (no_std + alloc)
crates/quran-build   PC tool: fetch data + fonts, shape with rustybuzz, write pack, verify
crates/quran-sim     desktop simulator: 480×800 window running quran-core on a pack
crates/quran-kobo    Kobo kiosk frontend (framebuffer, e-ink refresh, touch); see docs/kobo.md
crates/quran-x4      Xteink X4 family frontend as a C static library (no_std); see docs/x4.md
crates/rahl-ota     signed update manifests (Ed25519), build identity, `rahl-release` signing tool
crates/rahl-net     HTTPS (pure-Rust TLS), SNTP and the update server's API for the Kobo and the simulator
firmware/            PlatformIO project: FreeInk SDK (submodule) + C++ glue around quran-x4
server/              the update server (Rust, on Railway); see server/README.md
.github/workflows    CI: tests and builds on every pull request; on main, signs and publishes the builds
                     to the update server and makes a GitHub release (tools/release_notes.sh)
deploy/kobo          launcher, boot-script patch and KoboRoot.tgz builder
deploy/picco         flash.py for the BOOX Picco (backup / install / restore over USB)
deploy/x4            flash.py (backup / install / restore over USB), make_sd.py (card layout)
tools/verify_hb.py   cross-check rustybuzz against real HarfBuzz (uharfbuzz)
tools/check_text.py  cross-check our text, letters and harakat, against Tanzil
docs/pack-format.md  pack format reference
docs/eink-antialiasing.md  how gray text works on the X4 panel (from CrossPoint) and what to change
docs/kobo.md         building, installing and restoring the Kobo kiosk
docs/x4.md           building, installing (without bricking) and restoring on the Xteink X4 family
docs/picco.md        the BOOX Picco: installing, what differs, what is still to check
docs/flashing.md     installing a release by cable, for people who do not build the firmware
docs/porting.md      lessons from the Kobo port as a checklist for the X4 Pro and other devices
docs/ota.md          Wi-Fi, the clock and over-the-air updates: releases, keys, server, devices
```

### Build a pack and verify it

```sh
cargo run --release -p quran-build -- fetch --pages 1-3      # cached under data/
cargo run --release -p quran-build -- build --pages 1-3      # → out/pack (mirrors the microSD /quran dir)
cargo run --release -p quran-build -- verify                 # → out/verify/*.png, fails on .notdef
cargo run --release -p quran-build -- hadith --out out/pack --previews out/hadith   # Kobo sleep-screen cards (Sahih al-Bukhari)
cargo run --release -p quran-build -- dump-shaping --pages 1-3
uv run --with uharfbuzz tools/verify_hb.py out/shaping.json data
python3 tools/check_text.py data                             # text vs Tanzil (letters + harakat)
cargo run --release -p quran-build -- audit --pack out/pack_all   # needs a full pack
cargo run --release -p quran-build -- clock-assets                # the sleep clock's type (committed)
```

`--pages all` builds all 604 pages (one 50–170 KB font per page is downloaded
and cached; `tools/pipeline_all.sh` runs fetch → build → verify → HarfBuzz
check → text check → audit for everything).

#### The 1441H Mushaf

Pages follow the King Fahd Complex's 1441H print, with the look of
quran-ios's "Madani Mushaf (1441)" reading (the Quran.com iOS app draws it
from KFGQPC line images; here everything is vector):

- text: QPC V4 page fonts (`QCF4xxx_X`, the 1441H calligraphy, plain black),
  one per page, using the same glyph codes as the API's `code_v2`. QUL's
  plain set lacks two glyphs: الذين in 24:19 (page 351) and U+FCD9 on page
  307, the 1421H data's waqf mark after يأتوننا (19:38), which no 1441H font
  draws (the tajweed V4 glyph is empty, quran-qcf4 has none).
  `fetch` notices and also downloads those pages' tajweed V4 fonts, and
  `build` draws the missing glyph from there (its colour layers, in black;
  pack font id 1000+page);
- lines: QUL's "KFGQPC V4 layout (1441H print)" (layout 19). The 1441H
  print keeps every page's words but breaks lines differently from 1421H
  on 375 pages (ayah numbers end the line rather than starting the next,
  and 79 pages are re-set), so words go to the line QUL shows their glyphs
  on, and the lines QUL centres are centred;
- surah headers: سورة and the name from QUL's V4 surah-name font, in the
  frame quran-ios draws (traced into `crates/quran-build/assets/ornaments.ttf`
  by `tools/make_ornaments.py`, see `assets/NOTICE`);
- basmalah: the 1441H basmalah, four glyphs from QUL's V4 basmalah font;
- ayah numbers: quran-ios's ring with the number in Arabic-Indic digits
  (`MarkerStyle::Ring`; `MarkerStyle::Font` keeps the print's medallion).
  Frame and rings are drawn in `chrome_ink` (dark gray), as quran-ios tints
  them green; `quran-sim --chrome-ink 255 --font-markers` shows the
  alternatives.

The V4 glyphs carry the print's word spacing, so a page needs only 2% extra
(stored per page, `word_gap`); version 2 packs (1421H, V2 fonts) still render.

Source-data quirks handled by `fetch`/`build`: the `by_page` endpoint lists
some ayahs under the wrong page around boundaries (words carry the true page
number, so pages are assembled from P−1..P+1 and filtered per word), words
with a rub-el-hizb marker contain a space the page fonts cannot render, the
word objects repeat `line_number`, the `/juzs` list is duplicated, and a
surah header may sit on the last line of the previous page. The API's
`line_number` is the 1421H print's (and wrong for a few words); the build
ignores it and takes each word's line from QUL's 1441H layout by glyph code,
failing if a code is missing or a word's glyphs fall on two lines.

`audit` checks a full pack for what the other checks cannot see: every word
of all 6236 ayahs exactly once and in reading order; 114 surah headers,
each followed by its basmalah (not 1 and 9) and its first word; every line's
glyphs identical to QUL's 1441H layout (fetched into `data/qul_v4/`), and
every line starting and ending where the independent quran-qcf4 data has it
(`data/qcf4/`); Mode B complete with no dotted circles; surah and juz
tables; no glyph off screen. It also reports margin overhang, lines
whose ink touches, and how small marks fare in 4-tone and 1-bit output
(crops in `out/audit/`). `check_text.py` compares our KFGQPC text with the
independent Tanzil Uthmani text: letters must match except three reviewed
spelling conventions, and harakat must match except reviewed encoding
differences.

`verify` writes, per page, `pNNN_gray.png` (16 gray levels), `pNNN_1bit.png`
(thresholded) and `pNNN_sheet.png` (both side by side), plus `ayahs_NNN.png`
sheets of the Mode B reflow.

### Simulator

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
| Z | sleep (clock, reading progress or hadith); any key wakes |

Mouse: left third of the page turns forward, right third back, the middle
opens the menu; drag horizontally to swipe; tap list rows and keypad keys.
Double-click a line to magnify it; then clicks on the upper / lower half,
the arrow keys and swipes move it a line, and Esc or another double-click
ends it. `--events dtap:X:Y,tap:X:Y` does the same headless.
The title bar shows the page, render time, glyph cache size and loaded fonts.

### Tests

```sh
cargo test
cargo check -p quran-core --no-default-features --target thumbv7em-none-eabi   # no_std check
```

### Data and fonts

- Words and `code_v2` glyph codes: quran.com API v4
  `verses/by_page/{n}?words=true&word_fields=code_v2,line_number,page_number,text_qpc_hafs`.
- Lines: QUL layout 19, `https://qul.tarteel.ai/mushaf_layouts/19?page_number={n}`
  (HTML; words carry `data-location`, lines `data-line`, centred lines
  `line--center`).
- QPC V4 page fonts (1441H): `https://static-cdn.tarteel.ai/qul/fonts/quran_fonts/v4/ttf/p{n}.ttf`;
  tajweed set (complete; only fetched where the plain font is not):
  `https://static-cdn.tarteel.ai/qul/fonts/quran_fonts/v4-tajweed/ttf/p{n}.ttf`.
- KFGQPC Uthmanic Script HAFS v18: `https://quran.com/fonts/quran/hafs/uthmanic_hafs/UthmanicHafs1Ver18.ttf`
  (must be paired with `text_qpc_hafs`).
- Surah names (1441H): `https://static-cdn.tarteel.ai/qul/fonts/surah-names/v4/surah-name-v4.ttf`;
  surah *n* is at `0xE000 + n`, the word سورة at U+E000.
- Basmalah (1441H): `https://static-cdn.tarteel.ai/qul/fonts/quran_fonts/bismillah_color/QCF_Bismillah_COLOR-Regular.ttf`
  (U+FCAA U+FCAB U+FCAE U+FCB4; the base glyphs carry the black outline).
- Cross-check only: quran-qcf4 page data (MIT),
  `https://cdn.jsdelivr.net/npm/quran-qcf4@1.1.0/pages/{nnn}.json`.
- Header frame and ayah ring: quran-ios artwork (Apache 2.0), traced into
  `crates/quran-build/assets/ornaments.ttf`.

Fonts are KFGQPC property for personal, non-commercial use and are never
modified (the V4 fonts' notice: not for sale, charitable use only, no
printing or publishing without the Complex's permission). Personal use
only; not for redistribution.

## License

Raḥl is free for non-commercial use under the
[PolyForm Noncommercial License 1.0.0](LICENSE.md). You may install it on
your own devices, share it, study it, change it, and use it at home, in a
school, a masjid or a charity.

**You may not sell it or use it commercially.** That includes selling
devices with Raḥl installed, charging for installing it, and bundling it
with a product. For commercial use, ask the copyright holder for a separate
licence.

It is provided as is, without warranty of any kind; see the licence's
"No Liability" section.

The Quran fonts and data in the pack are not ours and keep their own terms;
see [THIRD_PARTY.md](THIRD_PARTY.md).

