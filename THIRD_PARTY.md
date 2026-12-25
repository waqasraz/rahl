# Third-party code and content

Raḥl's own code is licensed under the PolyForm Noncommercial License 1.0.0
(`LICENSE.md`): free for non-commercial use, no selling. That licence covers
what this repository's authors wrote. The third-party parts below keep their
own terms, which anyone redistributing Raḥl has to follow too.

## Content in the Quran pack (not covered by Raḥl's licence)

The pack (`quran/` on the card, `rahl-pack-*.zip` in releases) is built from
material Raḥl does not own:

| Content | Source | Terms |
|---|---|---|
| Quran page fonts (QPC V4, V2, tajweed companions), surah-name and basmalah fonts | King Fahd Glorious Quran Printing Complex (KFGQPC), via Tarteel's QUL | Free for personal, non-commercial use; the font files may not be modified. **Commercial use, such as preloading them on devices you sell, needs KFGQPC's permission.** |
| Page layout, line and word data | quran.com API v4 and Tarteel QUL | The terms of quran.com / QUL |
| Hadith texts (Sahih al-Bukhari, Arabic and English) on the sleep screen | fawazahmed0's hadith-api (a mirror of sunnah.com) | The terms of that project and its sources |
| Amiri typeface (hadith cards) | Khaled Hosny, amirifont.org | SIL Open Font License 1.1 (shipped next to the cards) |
| Surah header frame and ayah ring (`crates/quran-build/assets/ornaments.ttf`) | Traced from quran-ios images | Apache-2.0 (see `crates/quran-build/assets/NOTICE`) |

Raḥl's own licence already rules out commercial use, so the fonts' terms
and Raḥl's agree.

## Code

| Component | Where | Licence |
|---|---|---|
| FreeInk SDK (X4 drivers), with code derived from the OpenX4 community SDK | `firmware/freeink-sdk`, `firmware/freeink-sdk-picco` (submodules) | MIT (its `LICENSE` and `NOTICE`) |
| ESP-IDF / Arduino-ESP32 (via PlatformIO) | linked into the X4 firmware | Apache-2.0 and the licences of their components |
| Rust crates | `Cargo.lock`, `server/Cargo.lock` | Permissive (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, MPL-2.0). Run `cargo metadata` to list them. |
| esptool-js 0.7.0, fflate 0.8.2, spark-md5 3.0.2 (web installer) | `server/src/flash/` | Apache-2.0, MIT, WTFPL (see `server/src/flash/NOTICE`) |
| Kobo boot scripts (`deploy/kobo/rcS.*`) | from Kobo's official firmware updates | Kobo's; only patched for installation |
