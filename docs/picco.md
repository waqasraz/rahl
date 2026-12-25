# BOOX Picco

**Experimental: it compiles, but it has not run on a real Picco yet.**

**To install it**, open
[the Picco web installer](https://rahl-ota-production.up.railway.app/flash/picco)
in Chrome or Edge on a computer and follow its steps: connect, back up,
install, copy the Quran to the card. Updates are the same page again.
The rest of this page is for developers.

The Picco is an ESP32-S3 with 16 MB flash, 8 MB PSRAM and an 800x480 panel,
like the X4 Pro, so it runs the same reader (`crates/quran-x4`) and reads the
same card (`quran/`, the X4 pack). What differs:

| | X4 Pro | Picco |
|---|---|---|
| App slots | two; stock stays in the other | one (0xE0000): Raḥl replaces the BOOX reader |
| Updates | over the air | over the USB cable (the web installer) |
| Next / previous page | left / right side key | rocker down / up |
| Menu | Home pad, or tap the middle | tap the middle |
| USB drive at boot | hold the right side key | hold the rocker down |

The slide switch does nothing yet.

The build has its own SDK checkout, `firmware/freeink-sdk-picco` (upstream
FreeInk), because the Picco's drivers changed a lot after the version the X4
builds are tested with. Newer units need it: their touch controller is an
FT6336U, and some have an AW32001 charger that is off until it is set up.

## Build and install

```sh
git submodule update --init
(cd firmware && pio run -e picco)
python deploy/picco/flash.py info                    # reads only
python deploy/picco/flash.py install                 # full backup, then the app slot
```

The card is the X4's: build the pack as in [x4.md](x4.md#build), then
`python deploy/x4/make_sd.py E: --pack out/pack_all`.

The BOOX software hides the USB port. Switch the Picco off, then hold Power
and Up together while plugging the cable in, for about ten seconds.

`flash.py` writes 0xE0000 and nothing else, and refuses a device whose
partition table is not the Picco's. **Never write a merged ("factory")
image at 0x0**: it would erase BOOX's bootloader. The build deletes that
image, and `pio run -e picco -t upload` is refused. Never run `pio run -t
upload` without `-e picco` while a Picco is plugged in: that is the X4 Pro's
upload, and it writes the X4's bootloader and partition table.

### Back to the BOOX software

`python deploy/picco/flash.py restore`. It needs both files of the backup in
`out/picco/`, `picco-<mac>-<date>.bin` and the `.json` beside it: keep both.

## To check on the first device

Boot log (`pio device monitor`): panel, touch, front light, charger, RTC and
card lines. Then: picture the right way up, taps landing where they are made,
rocker direction, gray tones, front light, sleep and wake with one press on
battery, the clock face over a few minutes, charging, the USB drive.
