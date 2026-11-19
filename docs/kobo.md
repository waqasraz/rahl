# Kobo kiosk build

The Kobo Mini (N705, firmware 3.19.5761, kernel 2.6.35, i.MX507 Cortex-A8,
600×800 Pearl panel with 16 gray levels at 200 ppi) runs Midād as a kiosk:
the device boots straight into the reader, the stock software never starts
unless the reader fails or is disabled. Nothing is flashed: the device's own
update mechanism (`.kobo/KoboRoot.tgz`) installs four files over the root
file system, and the stock boot script is kept alongside for restore.

Crate: `crates/quran-kobo` (binary `midad`). It drives `quran_core::app::App`
exactly like the simulator and adds the platform: framebuffer + EPDC refresh
(`fb.rs`), evdev touch and power switch (`input.rs`), suspend, config, log,
power-supply sysfs and Kobo's hardware-status FIFO (`sys.rs`). The sleep
screen shows a hadith from Sahih al-Bukhari, pre-shaped on the PC
(`quran_core::hadith`, `quran-build hadith`).

## Build

Host prerequisites on Windows without admin rights: the `stable-x86_64-pc-windows-gnu`
toolchain (`rustup toolchain install stable-x86_64-pc-windows-gnu`) and mingw-w64
(`scoop install mingw`); the repo pins the GNU toolchain through a rustup
override. The ARM build uses the linker bundled with Rust, so no cross
toolchain is needed:

```sh
rustup target add armv7-unknown-linux-musleabihf
cargo build --profile kiosk --target armv7-unknown-linux-musleabihf -p quran-kobo
cargo run --release -p quran-build -- hadith --out out/pack --previews out/hadith
python deploy/kobo/build_koboroot.py --official path/to/kobo-update-3.19.5761.zip
```

Outputs in `out/kobo/`:

| File | Use |
|---|---|
| `KoboRoot.tgz` | update for a device already on firmware 3.19.5761 (350 KB) |
| `full/` | official 3.19.5761 update with Midād folded in, plus its `manifest.md5sum` and `upgrade/` kernel folder: for a device on any older firmware, e.g. fresh from a factory reset (which puts the Mini back on 2.1.2) |
| `restore-KoboRoot.tgz` | stock boot script only (back to the stock reader) |

`.cargo/config.toml` sets `rust-lld`, static musl and `target-cpu=cortex-a8`.
The `kiosk` profile is fat-LTO, one codegen unit, `panic = "abort"`, stripped:
about 670 KB, no shared libraries. The official firmware zip comes from
`download.kobobooks.com/firmwares/kobo3/january2016/kobo-update-3.19.5761.zip`.

`quran-build hadith` downloads the Arabic text and English translation of
Sahih al-Bukhari (fawazahmed0's hadith-api mirror of sunnah.com) and the
Amiri typeface (SIL OFL), shapes every hadith with rustybuzz, breaks and
justifies lines for the 600×800 screen, and writes `out/pack/hadith.bin`
(about 5100 cards that fit on one screen, 20 MB) and `out/pack/hadith/`
(font + license). The device reads one card from disk per sleep. The
mirror's English texts arrive without their final full stop and closing
quote and without the space after the narrator's name; the build puts
them back (`repair_english`), so a card that ends mid-sentence means a
`hadith.bin` from before 2026-10-25: copy `out/pack/hadith.bin` to
`.adds/midad/quran/` again.

## Install

With the device mounted as a USB drive (volume `KOBOeReader`):

1. Copy the pack: `out/pack/*` → `.adds/midad/quran/` (about 150 MB with the
   hadith cards; the 1421H pack was about 240 MB).
2. Copy `deploy/kobo/midad.cfg` → `.adds/midad/midad.cfg` (all defaults
   commented; keys documented inside).
3. Device already on 3.19.5761: copy `out/kobo/KoboRoot.tgz` → `.kobo/KoboRoot.tgz`.
   Any older firmware: copy everything inside `out/kobo/full/` into `.kobo/`
   (`KoboRoot.tgz`, `manifest.md5sum`, `upgrade/`).
4. Eject and unplug. The stock reader notices the file and reboots; the boot
   script extracts it (a few minutes for the full package), reboots again,
   and the device comes up in the reader. The first screen may take a moment
   while fonts load.

What the Midād part of the tarball contains:

| Path on device | Purpose |
|---|---|
| `/usr/local/midad/midad` | the reader |
| `/usr/local/midad/start.sh` | launcher: kills the boot animation, runs the reader, restarts it after a USB session, falls back to the stock reader otherwise |
| `/etc/init.d/rcS` | stock boot script with one line changed: it starts `start.sh` instead of `nickel` |
| `/etc/init.d/rcS.stock` | untouched original, for reference |

## Kobo Glo HD

The same binary runs on the Glo HD (N437 "alyssum", Mark 6: i.MX6
SoloLite, 1072×1448 Carta panel at 300 ppi, firmware 4.38). The reader
tells the model from rcS's `PRODUCT` (else the device id ending
`.kobo/version`: 371 Glo HD, 340 Mini; else the panel size) and logs
`model GloHd` at start. What differs, and how it is handled:

- Layout: `LayoutConfig::kobo_glohd`, the Mini's scaled by the width
  (×1.79); the glyph cache defaults to 32 MB (`cache_kib`). Menus are
  still drawn at the Mini's pixel sizes (rows stretch, text does not).
- Sleep cards: `hadith_1072x1448.bin` next to `hadith.bin` (`cargo run
  --release -p quran-build -- hadith --out out/pack_all --width 1072
  --height 1448`); cards of another size are refused, as on the X4.
- Touch: a zForce IR panel speaking multi-touch protocol A, a
  SYN_MT_REPORT after each finger. Only the first finger counts; only
  SYN_REPORT ends a report. Coordinates are pixels of the landscape
  panel, so `touch=swapxy,mirrorx` (the default) holds here too. After a
  resume the IR grid is woken through `neocmd` on i2c bus 1 (bus 0 on
  early boards; both are tried).
- Power button: press and release (the Mini has a slide switch); sleep
  comes on the release either way. The sleep cover's sensor is `KEY_F1`:
  closing it sleeps, opening it wakes.
- Front light: Settings → Front light (0-100 %, no warmth), set with
  ioctl 241 on `/dev/ntx_io`. The kernel neither reports the level nor
  restores it after a suspend: the reader turns it off for sleep and sets
  it again on waking.
- USB: the export script is told product `0x4223` (the Mini's is
  `0x4183`).
- Firmware 4.38: rcS exports `PLATFORM=mx6sl-ntx`, `INTERFACE`,
  `WIFI_MODULE` as before; wpa_supplicant is 2.9 (still `-D wext`), and
  rcS starts nickel as `LIBC_FATAL_STDERR_=1 /usr/local/Kobo/nickel …`,
  the line the build patches.

### Install on the Glo HD

1. Build the kiosk binary as above, then the Glo HD packages from its
   firmware's rcS (`deploy/kobo/rcS.4.38.23852`, md5 `6a5530…`) and the
   official update (`https://ereaderfiles.kobo.com/firmwares/kobo6/Oct2026/kobo-update-4.38.23852.zip`,
   kept in `out/kobo-firmware/`):
   `python deploy/kobo/build_koboroot.py --rcs deploy/kobo/rcS.4.38.23852 --out out/kobo/glohd --official out/kobo-firmware/kobo-update-4.38.23852.zip`
2. Read the device's firmware (Settings → Device information, or the
   third field of `.kobo/version`). On 4.38.23852: copy
   `out/kobo/glohd/KoboRoot.tgz` to `.kobo/`. On anything else: copy
   everything inside `out/kobo/glohd/full/` into `.kobo/` (the official
   update with Midād folded in, kernel folder included).
3. Pack and settings: `out/pack_all/*` → `.adds/midad/quran/` (with
   `hadith_1072x1448.bin`), `deploy/kobo/midad.cfg` → `.adds/midad/`.
   Put `devlog=1` in it for the first days.
4. Eject and unplug; the device unpacks the update and reboots into the
   reader.

On 4.x the boot script unpacks `KoboRoot.tgz` only when `pickel
can-upgrade` agrees (its rules are not documented), and an update cut
short boots to recovery. A device fresh from the box first wants Kobo's
setup; whether its "connect to a computer" step exposes the drive is to
be seen on the device.

### First boot on the Glo HD: what to check

- `midad.log`: `model GloHd`; the `fb` line should end `-> logical
  1072x1448 rotation None` (driver rotate 3, stride 2176 at 16 bpp).
- Touch: with `devlog=1` every tap is logged; tap near each corner and
  check the page turns the right way (else `touch=` in `midad.cfg`).
- Settings → Front light: the slider changes the light.
- Sleep with the button: the light goes off, the card shows; the button
  wakes it with the light back. Then the cover, if the unit has one
  (`sleep cover closed` in the log).
- Wi-Fi & updates: join, set the clock.
- USB cable: the prompt, then the computer sees `KOBOeReader`.
- If anything goes wrong: `.adds/midad/disabled` boots the stock reader;
  `out/kobo/glohd/restore-KoboRoot.tgz` puts its rcS back.

## Using it

- Tap zones and swipes as in the simulator: left third forward (reading is
  right-to-left), right third back, middle opens the menu. In the menu,
  settings and lists, tap the title band (marked `< BACK`) to return to the
  page; on the go-to-page keypad tap outside the keypad. Long lists (surahs,
  juz, bookmarks) page with a vertical or horizontal swipe, or the
  `< PREV` / `NEXT >` footer.
- Double tap a line to magnify it in place. Taps then move it a line at a
  time (upper half of the screen back, lower half on, across pages), and a
  double tap ends it. A single tap on the page waits 300 ms for a second
  one; `double_tap_ms` in `midad.cfg` changes that (0 = no double taps).
- Settings on this device: View (full / half page), Rendering (grayscale /
  1-bit), Direction (swap the tap zones), Full refresh (every N turns),
  Frame and Ink. Front light and warmth are not offered: the Mini has no
  light.
- Settings → Ink: `normal`, `dark` (default: steeper tone curve, the gray
  edge pixels of every stroke go darker) or `bold` (dark plus a half-pixel
  dilation of every stroke). The Pearl panel's black is a dark gray and its
  white a light gray, so `dark` is the honest default there; `bold` is for
  reading at arm's length. The base curve (`gamma`, `contrast` in
  `midad.cfg`) sits under both.
- Settings → Frame: `off` (default) gives the text the whole panel, as
  quran-ios shows its 1441 pages; `plain` is a double rule; `ornate` draws a
  mushaf-style border, a lozenge band with a heavy and a thin rule, and puts
  the juz, surah name and page number in cartouches.
- Power switch: slide once to sleep. The screen shows a hadith (Arabic with
  the English translation and its reference) and stays on it, drawing no
  power. Slide again to wake; the page comes back. Automatic sleep after
  `idle_sleep_min` (default 10). Cards come in a fixed shuffled order that
  continues across restarts (`.adds/midad/sleep.seq`). If the kernel refuses
  to suspend (logged), the reader dozes on the card, ignores touch, retries
  every 30 s and wakes on the switch. Every resume logs `irqs over
  suspend:` with the interrupt lines that fired, because this kernel never
  says what woke it; on this Mini every suspend so far has come back by
  itself about a second in, and that line is how the cause gets named.
- The daily upkeep (clock, update check; docs/ota.md) runs behind the sleep
  screen when the clock was last set 20 hours ago or more. A slide of the
  switch (after the first two seconds, which belong to the slide that asked
  for sleep), a cable or a charger stops it between steps, switches Wi-Fi
  off and brings the page back. One that fails or is stopped waits six
  hours before the next try.
- USB cable: a prompt appears (from Kobo's udev hook, or from the battery
  reporting a charger when that hook is missed). Tap the top half to connect
  now, the bottom half to keep reading; after `usb_auto_s` seconds (default
  20) it connects by itself. Connected means Kobo's own export script runs,
  so the computer sees the usual `KOBOeReader` drive. On unplug the reader
  re-mounts, and restarts itself (or exits so the launcher reboots the
  device when a new `KoboRoot.tgz` or an empty `.adds/midad/reboot` was
  dropped).
- Every page turn is logged to `.adds/midad/midad.log` with render and blit
  times, and each start logs the kernel, power supplies, input devices and
  mounts. Expected on this CPU: render well under the 150 ms budget, panel
  refresh (GC16) 400–600 ms.
- The reader keeps the frames of the current page and both neighbours, so
  a turn either way, a turn back, and the page coming back after a menu or
  sleep cost a copy and the panel refresh. The neighbours are made while
  the reader is idle, in slices of at most 12 ms with the input read
  between them: first their fonts, one a slice (a page drawn on a turn
  loads only its own), then each frame a few glyphs at a time. A turn onto
  a page still half made finishes it rather than starting again. Each
  finished frame logs `prefetch page N Full: 95.0 ms of work in 12 slices,
  …`; a turn's render time is followed by `(prefetched)` when its frame was
  kept, `(prefetch finished)` when it finished a half-made one. The gray
  levels come from a 256-entry table, built again only when the curve, the
  ink or the 1-bit setting changes.
- Hang watchdog, three layers. (1) The reader notes which blocking step it
  is in (device open, sysfs, font read from the card, file read, render,
  panel wait or update, log, state write, sync, external command, network).
  If one lasts `watchdog_s` (default 20; a network step gets three minutes,
  as setting the clock on a dead network takes about two) the panel
  shows `MIDAD / STUCK n S IN <step> / RESTARTING`, the log gets a
  `watchdog:` line naming the step, and the reader exits with code 13 so
  the launcher starts it again; no pinhole reset needed (a restart also
  switches off Wi-Fi the last run left on). A step over a quarter of its
  budget is logged as `watchdog: slow:` and the reader carries on.
  Waiting for input, suspend and the USB export are never counted.
  (2) The same thread watches the
  main thread's CPU time: a loop that spins for most of a budget, in any
  phase, is reported as `BUSY LOOP IN <step>` and restarted the same way.
  (3) The thread writes a heartbeat to `/tmp/midad.alive` (RAM) every half
  second while the main thread looks healthy; the launcher reboots the
  device (`reboot -f`, the same thing as the pinhole) after the heartbeat
  has been stale for a minute, which is the one case nothing inside the
  process can end: the main thread stuck inside the kernel. The launcher
  also logs every exit with its run time, reboots after three quick
  watchdog restarts in a row (`wd_reboots` counts them) and goes to the
  stock reader after three such reboots, so USB stays reachable.
  Separately, a wait for the panel controller gives up after 4 s and logs
  `panel update N not finished`, so a controller that stops answering
  slows the reader instead of freezing it. The startup diagnostics now
  also say whether `/dev/watchdog` exists; the hardware watchdog is not
  used (on i.MX it cannot be stopped once started, and whether it keeps
  counting through suspend on this kernel is unknown).
- Reboots (an update was dropped, or the watchdog gave up) are done by the
  launcher in steps, each shown on the panel by `midad message` and logged
  while the card is still mounted: unmount, forced reset (`reboot -f`),
  SysRq reset, power off. The panel keeps its last message through a
  kernel hang, so a device sitting on `REBOOT / STEP n ...` names the step
  that hung: note it before holding the power switch. The stock `reboot`
  through init is not used, because init kills the launcher first and
  nothing would survive to try the next step; it is also why earlier
  hangs after an update left no trace in the log.

## Developer log (test devices)

`devlog=1` in `.adds/midad/midad.cfg` turns `midad.log` into a developer
log for a few days of use on a test device; the default leaves the ordinary
log as it is. With it on:

- Every line starts with the local date and time (`10-31 14:32:05.123`, in
  the zone the clock screen uses) ahead of the uptime, once the clock is set.
- `touch: Tap { x: 120, y: 640 } after 90 ms down`, `power switch value 1`:
  every gesture the touch panel produced and every power-switch event, as
  they arrive.
- `latency: 612.4 ms from the input to the panel update (events 1.2, render
  480.1, blit 30.0, refresh 101.1)`: from the poll that saw the input to the
  panel update handed to the driver (which then takes 400 to 600 ms to show
  it); `refresh` includes waiting for the previous update to finish.
- `watchdog: slow: font read for 0.7 s`: any armed step over half a second
  (a quarter of the budget, 5 s, without the developer log); network steps
  keep the quarter.
- `vitals (awake): rss 48120 KiB, free 150200 KiB, load 0.31, battery 84%
  3912 mV, powered no, up 3120 s`: once a minute while awake, at start and
  at sleep.
- `slept 25920 s: battery 84% -> 81%` after each sleep, `upkeep: done after
  12.3 s` and `SyncTime: 4.1 s` for each network request.

Always on: `clock: moved by +1800 ms against the RTC` at every sync (the
RTC's drift since the last one). The file is capped at 4 MB with the
developer log (1 MB without); past that it moves to `midad.1.log`,
replacing the one before. `python3 tools/devlog.py midad.log` summarises
either device's log (docs/x4.md, "Developer log").

## Getting the drive back, whatever the reader does

Plug the cable in, press the reset pinhole on the back with a paper clip,
wait. The reader sees the cable at start-up, shows the USB prompt and
connects by itself 20 s later, so the drive appears without any touch
input. From there any file can be fixed or replaced. If the reader cannot
even start, the launcher falls back to the stock reader, whose USB mode
works as usual.

While the drive is exported the reader writes nothing to it, and in normal
use it flushes its writes within a couple of seconds, because a hard reset
in the middle of a write can leave the FAT partition in a state the stock
boot script's `dosfsck` cannot repair. That is what shows the factory-reset
screen: the reset rewrites the root file system from the recovery partition
(firmware 2.1.2 on this Mini) and wipes the user partition, so after one,
install again with `out/kobo/full/` and copy the pack back.

## Escape hatches and restore

- Fresh-install safety net: until the reader has refreshed the panel and seen
  a touch once (it then writes `.adds/midad/ok`), the launcher lets only two
  unconfirmed boots in a row run the reader; the third boots the stock reader,
  where USB works, so `midad.cfg` can be fixed or `disabled` created. Reboot
  again to retry the reader.
- `.adds/midad/disabled` (empty file): boot into the stock reader instead.
- `.adds/midad/probe` (empty file): on next boot run a 30 s diagnostic first
  (gray ramp, tap markers; raw touch/key events in `midad.log`). Use it to
  verify the `touch=` mapping and `rotate=` setting.
- If the reader exits, the launcher restarts it after a USB session or a
  watchdog restart (exit codes 11 and 13), reboots the device for an update
  (12), and starts the stock reader for anything else, so the device never
  stays blank.
- Restore the stock boot: copy `out/kobo/restore-KoboRoot.tgz` to
  `.kobo/KoboRoot.tgz` (during any USB session) and unplug. The official
  package restores everything.

## Wi-Fi, clock and updates

Menu → Wi-Fi & updates joins a network (scan, password on the keyboard),
sets the clock, checks for and installs updates; Menu → Clock & sleep picks
the sleep screen (hadith, clock or reading progress), 12/24-hour time, digits, the time zone
and a Hijri correction. docs/ota.md has the whole picture; Kobo specifics
(`crates/quran-kobo/src/net.rs`, findings from Kobo's 3.19 firmware and
KOReader):

- Wi-Fi: `insmod /drivers/$PLATFORM/wifi/sdio_wifi_pwr.ko`, then the
  `dhd` driver, `wlarm_le up`, the stock `wpa_supplicant` (0.7.1, `-D
  wext`) on a private config driven through its control socket, `udhcpc`
  with Kobo's script (then `dhcpcd`); afterwards everything is undone and
  the modules removed: suspending with the driver loaded can hang the
  kernel. A reader restarted mid-request (the watchdog) removes what the
  last one left at start, and the sleep loop dozes rather than suspends
  while the driver is loaded. The network is saved in
  `.adds/midad/wifi.txt`.
- The clock: set by NTP (or the update server's clock), written to the
  RTC with `RTC_SET_TIME`. While the clock shows, each suspend arms the RTC
  for the next minute (`RTC_WKALM_SET` against the RTC's own time: the
  Mini's MSP430 counts the alarm down in 16 bits; only `RTC_AIE_OFF`
  disarms it). The alarm is armed at least 10 s ahead (the suspend itself
  takes a few seconds, and an alarm that expires before it is lost);
  closer to the minute the reader stays up for it. On the alarm's wake the
  system clock is re-read from the RTC, the time box is redrawn with the
  fast two-level waveform (the whole face with GC16 on the hour), and the
  device suspends again. The power key press the kernel reports at every
  resume is not taken for the user's; whether a wake was the alarm comes
  from NTX's wake flag where the kernel has it, else from the RTC being
  within 5 s of the alarm. When suspend fails or no alarm can be set, the
  reader dozes and redraws on the minute instead. The log gets a line an
  hour while the clock runs.
- Updates: the signed `KoboRoot.tgz` is downloaded to `.kobo/` and the
  reader exits with code 12, so the launcher reboots and rcS installs it.
  After an update found during sleep the reader goes back to sleep once
  the boot's USB events have passed (8 s), without offering USB first.

## Panel specifics handled

- Framebuffer may be 8, 16 (RGB565) or 32 bpp and may report landscape with a
  `rotate` field; `rotate=auto` tries the driver first and falls back to
  software rotation (`cw`/`ccw` to force).
- EPDC `MXCFB_SEND_UPDATE` in both the NTX (68-byte) and mainline (64-byte)
  layouts; the first `EINVAL` switches to the second. `GC16` waveform, partial
  for ordinary turns, full flash every `full_refresh_every` turns (app setting).
- Touch coordinates are scaled from the reported axis ranges, then
  `swapxy`/`mirrorx`/`mirrory` per `touch=` (default matches the Mini/Touch
  generation as KOReader maps them).
