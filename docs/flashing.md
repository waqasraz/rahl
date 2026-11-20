# Installing Raḥl from a release

Every merge to `main` becomes a release on the
[Releases page](https://github.com/waqasraz/rahl/releases): the firmware for
each device, the install tools, and a list of what changed. This guide
installs a release by cable. A device that already runs Raḥl doesn't need
it: Menu → Wi-Fi & updates → Check for updates installs new builds over the
air (see [ota.md](ota.md)).

> **Install at your own risk.** Raḥl is an independent, unofficial project.
> It isn't made, endorsed or supported by Xteink or Kobo, and installing it
> may affect your warranty. The tools are careful: they back up the whole
> device first, never erase it, keep the stock firmware, and don't touch the
> bootloader. Things can still go wrong, though: a cable that drops out, the
> battery dying mid-write, or a unit unlike the ones they were tested on.
> Keep the battery charged and keep your backup. The software is provided as
> is, without warranty of any kind, and you're responsible for what you
> install on your device.

**The easiest way (X4 Pro / X4 Classic):** open
[the web installer](https://rahl-ota-production.up.railway.app/flash) in
Chrome or Edge on a computer, plug the X4 in, and follow its four steps:
connect, back up, install, copy the Quran to the card. It downloads
everything itself and keeps the same safety rules as `flash.py` below
(full backup first, stock firmware kept, restore button). The rest of this
guide is the manual way, and the only way for a Kobo.

You need two downloads from the same release, the **firmware** and the
**Quran pack** (the pages, fonts and sleep cards), and a USB data cable.
Some cables only charge; those won't work.

| Your device | Download |
|---|---|
| Xteink X4 Pro (touch screen and front light) | `rahl-x4pro-<version>.bin`, `rahl-pack-x4-<version>.zip`, `flash.py` (and `make_sd.py` for card updates) |
| Xteink X4 Classic (buttons only) | `rahl-x4c-<version>.bin`, `rahl-pack-x4-<version>.zip`, `flash.py` (and `make_sd.py` for card updates) |
| Kobo Mini on firmware 3.19.5761 | `rahl-kobo-mini-3.19.5761-KoboRoot.tgz`, `rahl-pack-kobo-<version>.zip` |
| Kobo Glo HD on firmware 4.38.23852 | `rahl-kobo-glohd-4.38.23852-KoboRoot.tgz`, `rahl-pack-kobo-<version>.zip` |
| Any Kobo that already runs Raḥl | `rahl-kobo-update-KoboRoot.tgz` |

Unzip the pack. It holds a single folder, `quran`, which is what goes on
the device.

To check a download, also download `SHA256SUMS` and run `shasum -a 256 -c SHA256SUMS --ignore-missing` on
macOS or `sha256sum -c SHA256SUMS --ignore-missing` on Linux, in the folder
where you saved the files.

## Building the Quran pack yourself (optional)

The release zips are built by CI from the sources below. You only need to
build the pack yourself if you change how it's built. This takes
[Rust](https://rustup.rs) and about 500 MB of downloads from quran.com,
QUL and the hadith mirror, which get cached under `data/`:

```sh
git clone https://github.com/waqasraz/rahl && cd rahl && git checkout v<version>
cargo run --release -p quran-build -- fetch --pages all
cargo run --release -p quran-build -- build --pages all --out out/pack_all
cargo run --release -p quran-build -- hadith --out out/pack_all --width 480 --height 800     # X4 sleep cards
cargo run --release -p quran-build -- hadith --out out/pack_all                              # Kobo Mini (600x800)
cargo run --release -p quran-build -- hadith --out out/pack_all --width 1072 --height 1448   # Kobo Glo HD
```

`out/pack_all/` then takes the place of the `quran` folder below.

## Xteink X4 Pro / X4 Classic

### What happens to the device

Nothing is erased. Before writing anything, `flash.py` reads the whole
16 MB flash twice and keeps that backup. Your stock firmware stays in its
own slot. Raḥl goes into the other, empty slot, and the boot selector is
pointed at it. `flash.py restore` points the selector back, and the
device is stock again. The bootloader, the partition table and the
calibration data are never touched. For the details, see
[x4.md](x4.md#what-is-on-the-device-and-why-nothing-is-bricked).

The one case the installer can't handle is a unit locked by its reseller
(secure boot or flash encryption on). `flash.py` checks for this and won't
write to a locked unit. Units bought from xteink.com are unlocked.

### What you need on your computer

- Python 3.9 or newer.
- esptool 5: `pip install esptool` (or `uv tool install esptool`).
- On Windows, the USB serial driver installs itself. Use `py` instead of
  `python` and pass `--port COM3` (the number is shown in Device Manager).

Put `flash.py` and the firmware `.bin` in one folder (Downloads is fine). The backup will be
saved next to them, in `rahl-backups/`. **Keep that folder.** It's the
only way back to the stock firmware.

### 1. Copy the pack to the card

The card mounts through the device itself, so you don't need a card
reader. With the stock firmware, turn on its USB drive mode and plug the
device in. The card shows up as a drive (on a Mac, often "NO NAME").

Copy the unzipped `quran` folder to the top level of the card, so the
card has `quran/pack.idx`. Then eject the drive properly before you
unplug the device. The reader creates its own `rahl/` folder (settings,
bookmarks, log) on first boot.

To update an existing card, `make_sd.py` copies only the files that
changed and removes ones the new pack no longer has:
`python make_sd.py "/Volumes/NO NAME" --pack path/to/quran`.

### 2. Flash

Turn the device on, plug it in, and close any other serial program.

```sh
python flash.py info                                       # chip, lock state, MAC
python flash.py install --firmware rahl-x4pro-<version>.bin
```

Use `rahl-x4c-<version>.bin` for the Classic. `install` takes the backup
first (2 to 6 minutes, read twice and compared), then writes Raḥl and
restarts the device into it. If the firmware file doesn't match the model
you named with `--env`, `install` refuses to flash.

### If the device isn't found

- **On a Mac, the wrong port gets picked** (Bluetooth headphones, for
  example). List the ports with `ls /dev/cu.usbmodem*` and pass the right
  one: `--port /dev/cu.usbmodem1101`.
- **The device is in USB drive mode**, so the serial port is gone. Eject
  the drive (`diskutil eject "/Volumes/NO NAME"` on a Mac). The port comes
  back in a few seconds.
- **The port keeps coming and going.** Hold the power key so the device
  stays awake, and try again. If it still won't connect, unplug it, hold
  the power key, and plug it back in.

### Back to stock

```sh
python flash.py restore
```

This writes the backed-up boot selector and both app slots back.
`restore --full` writes back the whole 16 MB backup, which fixes anything
else. `restore` only accepts a backup taken from the same unit (it
checks the MAC) and taken before Raḥl was installed.

The first over-the-air update writes into the slot the stock firmware was
in, and the reader asks before it does this. `flash.py restore` still
brings stock back from your backup after that.

### Updating by cable later

Run `python flash.py install --firmware rahl-x4pro-<newer>.bin` again. It
finds the existing backup and replaces the earlier Raḥl. Your settings,
bookmarks and progress live on the card, so they stay.

## Kobo Mini / Kobo Glo HD

Look up your firmware version first: Settings → Device information.

- **Kobo Mini on 3.19.5761**, or **Glo HD on 4.38.23852**: use the
  matching first-install package from the release.
- **Any other firmware**: the package needs the official Kobo update
  folded in. Build it yourself as described in
  [kobo.md](kobo.md#install) (`build_koboroot.py --official …`). A
  first-install package made for another firmware version can stop the
  device from booting, because each version has its own boot script.

With the Kobo plugged in and mounted as a drive (`KOBOeReader`):

1. Copy the unzipped `quran` folder into `.adds/rahl/`, so the device has
   `.adds/rahl/quran/pack.idx`. Create `.adds/rahl/` if it doesn't exist.
   On a Mac, `.adds` is hidden in Finder: press Cmd+Shift+. to show it.
2. Optional: copy `rahl.cfg` (from the release) to `.adds/rahl/rahl.cfg`.
   Every setting in it is commented out, which means the defaults apply.
3. Copy the package to `.kobo/` and rename it to exactly `KoboRoot.tgz`.
4. Eject and unplug. The Kobo installs the package, reboots, and comes up
   in Raḥl. The first screen can take a moment while fonts load.

**Updating by cable later:** copy `rahl-kobo-update-KoboRoot.tgz` to
`.kobo/KoboRoot.tgz`. This works on both models.

**Back to the stock reader:** copy `rahl-kobo-mini-restore-KoboRoot.tgz`
(or `rahl-kobo-glohd-restore-KoboRoot.tgz`) to `.kobo/KoboRoot.tgz`,
then eject and unplug. To get the drive back while Raḥl is running, see
[kobo.md](kobo.md#getting-the-drive-back-whatever-the-reader-does).

## Using it

For the buttons, touch gestures and settings, see [x4.md](x4.md#buttons-and-touch)
and [kobo.md](kobo.md#using-it). For Wi-Fi, the clock and updates, see [ota.md](ota.md).
