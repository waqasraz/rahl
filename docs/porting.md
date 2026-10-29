# Porting notes: what the Kobo port taught, device by device

The Kobo Mini port (`docs/kobo.md`) was the first time the reader ran on
real hardware. Most of what went wrong there is not Kobo-specific. This is
the checklist for the next frontend: the Xteink X4 Pro (ESP32-S3, 480×800,
touch, front light, microSD), the LilyGO T5 S3, an Android reader, or any
other e-ink device. Each item says what happened, why, and what the new
port must do. The core (`quran-core`) already handles the items marked
*core*; a frontend only has to feed it the right events and capabilities.

## Input

- **Lists must page on touch.** *core.* The surah and juz lists could not be
  scrolled: the only paging event was a horizontal swipe, and a vertical
  drag was read as a tap on the row where the finger stopped. Now a
  vertical swipe (`Event::Scroll`), a horizontal swipe or the
  `< PREV / NEXT >` footer pages the list. A frontend must emit `Scroll`
  for vertical drags (threshold height/10) and `Swipe` for horizontal ones
  (width/8); the simulator and the Kobo frontend use the same thresholds.
- **Every screen needs a touch route back.** *core.* The settings screen
  trapped the user on the first build. Tapping the title band (`< BACK`),
  swiping, or tapping outside the keypad now goes back everywhere. The older
  X4 has a physical Back button; the X4 Pro uses a touch Back gesture, so
  keep the touch routes on both.
- **Power button: act on release, with a press fallback.** The stock
  readers and KOReader sleep on the slider's release; sleeping on the
  press means the release arrives while the device is already going down
  and can abort it. A press without a release within a second still
  counts, for drivers that report only one edge.
- **Debounce around wake-up.** The press that wakes the device arrives as
  an input event after resume; ignore power events for 1.5 s after a wake
  and drain the input queues before resuming normal handling. Only a
  *press* may end a sleep wait; a late release must not.
- **Open every input device.** On the Kobo the power switch and the touch
  panel are separate evdev nodes. Opening all `/dev/input/event*` except
  the touch node, and logging their kernel names at start-up, avoided
  guessing. On the ESP32 the equivalent is logging which GPIOs and I2C
  touch controller are in use at boot.

## Sleep and power

- **The kernel may resume by itself.** The Kobo kernel came straight back
  from suspend about one second in, with nothing having happened. KOReader
  guards against exactly this. After a resume, wait 1.5 s for a reason
  (power press, USB event, external power change); with none, sleep
  again, backing off 2/4/8/15/60 s. Keep the sleep screen on the panel
  throughout so the device looks asleep. An ESP32 deep sleep has the same
  class of problem with spurious wake sources (touch interrupt, RTC
  timer): check the wake cause before treating a wake as real.
- **The thing that wakes the device may be the only way out.** While
  dozing between retries, watch the power button, the USB cable and
  external power at every stage, or a cable plugged in while asleep is
  never noticed and the device looks stuck.
- **FPU state across suspend (old Linux kernels).** Kernel 2.6.35 does not
  save the live VFP state before suspend (fixed upstream in 3.0), so the
  thread that writes `mem` comes back with garbage FPU registers; timings
  printed as NaN. Triggering the suspend from a helper thread that touches
  the FPU first forces the kernel to save the main thread's state. Not an
  ESP32 concern; relevant to any Linux reader on a pre-3.0 kernel.
- **Never reboot from inside the reader.** Rebooting with the framebuffer
  mapped and the input devices open hung the Kobo kernel with a black
  panel until a hard reset. The reader exits with a code and the launcher
  reboots after it has gone. That hung too (black panel, LED on, until the
  switch was held), and a `reboot` through init kills the launcher before
  any fallback runs, so the launcher now reboots in announced steps
  (unmount, `reboot -f`, SysRq, power off) with each step on the panel.
- **Show something while asleep.** The hadith card (`quran_core::hadith`)
  is pre-shaped on the PC and read one card at a time, so the sleep screen
  costs one file read and a glyph pass. Any device can use the same
  `hadith.bin`; only the card geometry (600×800 now) is device-specific,
  and `quran-build hadith` takes a geometry.

## Storage and crashes

- **A hard reset mid-write can brick the boot.** Kobo's boot script runs
  `dosfsck` four times on the user partition and shows the factory-reset
  screen if it still fails. That reset put the device back on factory
  firmware 2.1.2 and wiped the user partition. Mitigations now in the
  reader: flush writes within two seconds of idle, flush before every
  suspend and before exporting storage, and keep the log small. On the X4
  the microSD has the same exposure: write state and logs sparingly and
  flush before sleep.
- **Nothing may write to storage while the host owns it.** During USB
  export the log is paused and the first-boot confirmation is skipped.
  Kobo's export uses a lazy unmount, so a write from the reader would land
  on a filesystem the PC is also writing. The X4 (USB mass storage over the
  ESP32) has the same rule.
- **Untrusted files, bounded allocations.** Lengths read from file headers
  (card index, card spans) are checked against the file size before any
  buffer is allocated; a corrupt file disables the feature instead of
  aborting the reader.
- **Proof-read the data on the device, not in the JSON.** Every sleep
  card's translation ended mid-sentence ("...when he promises") because
  the hadith-api mirror drops the last full stop and closing quote of
  each English text and the space after the narrator's colon; the Arabic
  is intact. Nothing in the pipeline could notice: the words were all
  there and the layout fitted. The build now repairs the endings, and
  the previews written by `quran-build hadith` are the check. Any text
  source for the X4 (translations, tafsir) deserves the same first look
  at the ends of a few entries before it is baked into a pack.
- **A freeze is not a crash, and the log must say where.** The Mini froze
  once after a page turn: the launcher logged no exit, so the process was
  alive and blocked, and the log ended on the `page 444` line with the
  `prefetch` line that always follows it missing. Everything the reader
  does after a turn goes through either the card (the next page's font) or
  the panel controller (the wait for the previous update), and the log
  could not tell which. The fix is structural: the main thread notes the
  blocking step it is in, a watchdog thread restarts the reader when one
  lasts too long and shows the step on the panel (the one channel that
  does not depend on the card), and the panel wait runs on a helper thread
  with a budget so a controller that stops answering cannot block the
  reader. The X4 needs the same: a task watchdog with a named phase, a
  bounded wait on the EPD driver, and a message on the panel before any
  reset, because a frozen kiosk gets a hard reset from its user and the
  hard reset is what corrupts the card.
- **One watchdog is three.** A named-phase timeout catches a step that
  blocks; it misses a loop that spins (every iteration re-enters the idle
  phase) and a thread stuck inside the kernel (the process cannot exit
  while one of its threads is in an uninterruptible wait). The Kobo port
  therefore also samples the main thread's CPU time (80 % of a 20 s window
  is a busy loop, whatever the phase says) and writes a heartbeat to RAM
  that the launcher checks, rebooting when it stops; the launcher counts
  quick restarts and escalates (restart, reboot, stock reader) so a fault
  that survives one remedy gets the next. Phases cover every device open
  and sysfs read as well as the card and the panel, because on this board
  a power-supply read is an I2C transaction that can time out. On the
  ESP32 the equivalents are the task watchdog with a named phase, a
  high-priority task that checks the main task's run counter, and the
  hardware RTC watchdog as the last resort, fed only by the healthy path.
- **A dead input descriptor is a busy loop.** `poll` returns at once, for
  ever, for a descriptor with `POLLERR`/`POLLHUP`, and a loop that reads
  nothing from it never reaches its idle work (prefetch, log flush, idle
  sleep) and looks frozen. Check those bits and reopen or drop the device.

## USB and recovery

- **Detect the cable from more than one source.** The udev hook is
  primary; polling the power supply every 2 s fills in a missed event.
  Note the charger reports `online=3`, not 1, on a USB connection; test
  for non-zero. A power-detection guard taken on review without checking
  the sysfs semantics suppressed the prompt entirely on the first build.
- **Cable at boot means "offer the drive now".** With the cable already in
  at start, the USB prompt appears immediately and connects by itself
  after 20 s. Together with the reset pinhole this is the recovery path
  that needs no working touch input. The X4 needs an equivalent: a button
  held at boot, or the cable present at boot, must give the host the
  microSD without any UI interaction.
- **Updates ride on the device's own mechanism.** Kobo extracts
  `.kobo/KoboRoot.tgz` at boot; after a factory reset a full package
  (official firmware with the reader folded in) brings any version back in
  one step. For the X4, plan the same two artefacts from day one: a small
  update and a full image, both installable by copying to the card.

## Display

- **Framebuffer ioctl layouts differ, and errors are ambiguous.** The NTX
  EPDC update struct is 68 bytes, mainline's 64; an unknown ioctl number is
  `ENOTTY` on most drivers but `EINVAL` on Freescale's EPDC, and `EINVAL` is
  also what a bad waveform gets. Try the other layout on either error, but
  switch to it permanently only if that call succeeds.
- **Full refresh when leaving a menu.** *core.* Partial updates leave the
  menu ghosting behind the page; leaving any navigation screen for the
  page forces a full flash.
- **Rotation is the driver's business first.** Probe the driver's rotate
  values before rotating in software; the Kobo reports 608×1792 virtual at
  rotate=3 and gives a clean 600×800 logical panel.
- **Anti-aliased text reads thin on e-ink.** *core.* The Pearl panel's black
  is a dark gray and its white a light gray, so the gray edge pixels of a
  stroke make the page look lighter than the same render on an LCD. The
  `Ink` setting (normal / dark / bold) steepens the tone curve and, for
  bold, dilates strokes by half a pixel. Default `dark` on the Kobo; judge
  the X4's Carta-class panel on the device, not in the simulator.
- **Decorative frame is procedural.** *core.* `Frame::Ornate` draws the
  lozenge band, rules and cartouches from the page size and puts surah,
  juz and page number into the band like the print. It scales to 480×800
  without changes; the text area shrinks and the type scales with it.

## Settings

- **Show only what the device can do.** *core.* Front light and warmth
  were listed on a device with no light, and Mode (reflow) toggles a
  renderer nobody has wired up. `App::caps` filters the list; the X4
  frontend sets `frontlight: true`, and `reflow: true` only once it draws
  Mode B.

## Build and packaging

- **Static ARM Linux binary without a cross toolchain.** `rust-lld`,
  `link-self-contained=yes`, `+crt-static`, musl: 680 KB, no shared
  libraries, runs on a 2011 kernel with a glibc-free root. Windows without
  admin rights: `stable-x86_64-pc-windows-gnu` plus scoop's mingw.
- **Check `no_std` in CI, not only on the host.** `cargo check -p
  quran-core --no-default-features --target thumbv7em-none-eabi` caught a
  `f32::round` that the host tests never saw; use `libm` in the core.
- **Diagnostics at start-up, every boot.** Kernel version, power supplies,
  input devices with names, mounts, and where the touch re-arm knob lives.
  Every hardware question in this port was answered from that block of
  the log rather than by guessing. Do the same on the X4: chip revision,
  panel id, touch controller, card size, battery, wake cause.

## Still open

- On-device confirmation that the suspend guard holds sleep until the
  switch, cable or charger ends it (log shows the kernel's wake reason).
- The cause of the freeze after a page turn (2026-10-25, page 443 → 444,
  about 100 s after a run of aborted suspends): the watchdog build will
  name the step the next time it happens.
- Suspend never holds on the Mini: every logged attempt resumes by itself
  about a second after `mem`, with the kernel's synthetic power-key press,
  and the panel power chip (TPS65185) times out on I2C at each resume.
  The reader backs off and dozes awake on the card, so a long "sleep" is
  mostly an awake device cycling suspend once a minute. The `/proc/
  interrupts` difference now logged on each resume is to name the wake
  source; the RTC alarm (disabled by rcS) and Wi-Fi (not loaded) are out.
- The reboot after a USB session with an update dropped leaves the Mini
  black with the LED on until the power switch is held (2026-10-26); the
  stepwise launcher reboot will show which step hangs.
- Wi-Fi over-the-air updates (Railway server) for the Kobo; parked.
- Mode B (reflow) rendering in a frontend.
- X4 frontend: running on an X4 Pro since 2026-10-29 (`x4.md` has the
  first session's numbers). Lesson for any ESP32-S3 port: TinyUSB leaves
  the internal USB PHY routed to OTG in RTC-domain registers, so a
  software restart after a mass-storage session leaves the unit invisible
  on USB until the PHY is handed back to Serial/JTAG (or the battery is
  cut). Hand it back at boot, unconditionally. Still to settle on the
  panel: rotation direction, touch axis mapping, gray band edges.
