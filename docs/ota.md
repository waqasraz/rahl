# Wi-Fi, the clock and over-the-air updates

The readers use Wi-Fi for two things only: to set the clock (for the sleep
screen's clock) and to fetch firmware updates. The radio is off the rest of
the time: it comes on when the user asks for something on the Wi-Fi &
updates screen, and for a few seconds once a day (the "upkeep") while the
device sleeps.

```
 merge to main ─▶ GitHub Actions ─────────────────────────▶ update server (Railway)
                  tests, pack check, Kobo + X4 builds         midad-ota-production.up.railway.app
                  then, only if all pass: sign + publish      /v1/manifest/{device}/stable
                                                              /v1/files/{device}/{build}/{file}
                                                              /v1/time (clock, time-zone guess)
                                                                     ▲
 X4 Pro / X4 Classic / Kobo Mini ────── Wi-Fi, on demand ────────────┘
   check: signed manifest → verify (Ed25519, release key) → newer? pack OK?
   install: download → SHA-256 = manifest? → X4: other app slot / Kobo: .kobo/KoboRoot.tgz
```

## Releases

Every merge to `main` runs `.github/workflows/ci.yml`:

1. **test**: the three-page test pack is fetched, built and verified
   (rendering, no `.notdef`), then `cargo test --workspace` (core, pack,
   X4 library against the pack, Kobo, networking, manifests), the `no_std`
   check, the update server's tests, and the Kobo kiosk build packed as
   `KoboRoot.tgz`;
2. **firmware**: the X4 Pro and X4 Classic firmware (PlatformIO, the esp
   Rust toolchain);
3. **publish** (main only, after both pass): `tools/publish_release.sh`
   signs a manifest for each build and uploads file then manifest.

Pull requests run 1 and 2, never 3. The build number is the commit count
(`tools/ci_identity.sh`: build, `0.2.<build>`, commit, commit time), baked
into the binaries (`crates/midad-ota`: `BUILD`, `VERSION`, `COMMIT`), so
a device knows exactly which build it runs and every merge is newer than
the last. A local build is build 0, older than any release.

### Manifest and signature

```
midad-ota 1
device=x4pro
channel=stable
build=123
version=0.2.123
commit=2bab77c
date=2026-10-31T12:00:00Z
file=firmware.bin
size=1719216
sha256=…
pack_min=2
pack_max=3
notes=the commit subject
sig=…
```

`sig` is an Ed25519 signature over every byte before it (format and code:
`crates/midad-ota`). Devices check it against the release public key
compiled into them (`crates/midad-ota/src/keys.rs`), refuse anything for
another device or channel, anything not newer than what runs, and anything
that needs a Quran pack version the card does not have (`pack_min`..
`pack_max`, from `quran_pack::MIN_VERSION`/`VERSION`). The download must
then match `size` and `sha256` before anything is installed. Transport
security therefore does not carry the trust: the X4 verifies TLS against
pinned Let's Encrypt roots but retries unverified when a handshake fails
(a certificate change must not strand devices), the Kobo verifies against
Mozilla's roots plus the same Let's Encrypt roots.

### Keys and secrets

| What | Where |
|---|---|
| release signing key (Ed25519 seed) | GitHub secret `OTA_SIGNING_KEY`; the copy it came from: `out/keys/ota-signing.key` (gitignored, keep a backup) |
| release public key | `crates/midad-ota/src/keys.rs` (compiled into every build) |
| upload token | GitHub secret `OTA_RELEASE_TOKEN` and the server's `RELEASE_TOKEN`; copy: `out/keys/ota-release-token` |
| server URL | GitHub variable `OTA_SERVER` (optional), firmware default, `update_server=` in `midad.cfg` |

Set the secrets once (from the repository root):

```sh
gh secret set OTA_SIGNING_KEY < out/keys/ota-signing.key
gh secret set OTA_RELEASE_TOKEN < out/keys/ota-release-token
```

Rotating the release key: add the new public key to `keys.rs` next to the
old one, ship that build (signed with the old key), then switch
`OTA_SIGNING_KEY` to the new seed and drop the old key in a later build.
A device that never got a build knowing the new key can only be updated
over USB. Losing the seed means the same.

## The update server

`server/` (Rust, axum; `server/README.md` has the API). It runs on Railway,
project **midad**, service **midad-ota**, with a volume at `/data` holding
every file, manifest and the check-in log, and the domain
`https://midad-ota-production.up.railway.app`. Variables: `RELEASE_TOKEN`,
`OTA_PUBLIC_KEY` (the server refuses manifests that do not verify),
`KEEP_BUILDS=10` (older builds are pruned, never one a manifest names).

- Redeploy after changing it: `cd server && railway up --detach` (the
  directory is linked to the service; `target/` is not uploaded).
- Status page: the domain's `/` lists the releases and the devices that
  checked in recently (addresses masked).
- `/v1/time` also guesses the device's time zone from its address
  (ip-api.com, cached per address). Devices prefer their own tz table for
  a zone they know, since it ships with the firmware and may be newer.

Publishing by hand (testing): any channel other than `stable` is invisible
to devices, e.g. `OTA_CHANNEL=e2e tools/publish_release.sh DIR` with
`MIDAD_BUILD` etc. set (`export $(tools/ci_identity.sh)`), and
`cargo run -p midad-net --example fetch_release -- kobo e2e` checks what
a device would get.

## On the devices

### Wi-Fi & updates (both devices)

Menu → Wi-Fi & updates: choose a network (or "Other network..." for a
hidden one), type the password on the keyboard, and the reader joins and
sets its clock. The network is saved in `wifi.txt` next to the settings
(`ssid=`, `password=`; it can also be written by hand on a computer).
"Check for updates" fetches the manifest and, when there is a newer build,
asks before installing ("Install update" stays on the screen until then;
after a restart it fetches and checks the manifest again first).
"Updates: automatic" lets the daily upkeep install by itself, except on an
X4 whose other slot still holds the stock firmware: that first update is
always confirmed by hand, since it replaces stock.

The daily upkeep: join, set the clock (NTP; the server's clock when UDP is
blocked), check for updates, maybe install, Wi-Fi off. It runs when the
device goes to sleep and the clock was last set 20 hours ago or more, and
on the X4 also from a timer wake a day after the clock was last set (so a
reader left asleep keeps its clock). The sleep screen goes up first and
does not change for it, except when the clock was not set before: the card
shows during the upkeep and the clock face replaces it once the time is
known. A press of the power key (the Kobo's switch) stops it at once and
brings the page back. An upkeep that fails or is stopped (no network in
reach, say) waits six hours before the next try (`last_try` in
`state.txt`), so Wi-Fi does not come on at every sleep.

### X4

- The radio is ESP32-S3 Wi-Fi in station mode; nothing is written to NVS.
- Installing writes the new image into the app slot the device is not
  running (`esp_ota_*`), hashing every byte through the library; the boot
  slot changes only when the bytes are the signed release and ESP-IDF's
  own image check passes. Battery must be at 25% or the cable in.
- **Slots and the stock firmware.** `flash.py install` put Midād into the
  slot stock did not boot from. The first update therefore goes into the
  stock firmware's slot (the confirmation says so; `flash.py restore` with
  the backup brings stock back), and later updates alternate.
- **Trial and rollback.** A new build stays on trial until it has opened
  the pack and drawn a screen: the Arduino core's automatic "this build is
  fine" is turned off (`verifyRollbackLater`). `/midad/ota_trial.txt`
  counts the boots and switches back to the previous slot after three
  that never get that far.
  `flash.py` never writes the bootloader, so whether the bootloader rolls
  back on its own depends on the stock one: if it supports rollback, the
  new build is `PENDING_VERIFY` and any reset before the first page boots
  the previous slot. A build that hangs without restarting is caught by
  neither until the device is reset (which counts a boot).
- USB recovery is unchanged: the ROM download mode is never touched.

### Kobo

- Wi-Fi without nickel: the stock firmware's `sdio_wifi_pwr` and `dhd`
  modules, `wpa_supplicant` (0.7.1, `wext`) driven through its control
  socket with a private config (SSID in hex, WPA key pre-hashed), `udhcpc`
  (then `dhcpcd`), all of it undone afterwards: the kernel can hang if it
  suspends with the driver loaded. The reader also takes down at start
  whatever a previous run left loaded (one stopped by the watchdog in the
  middle of a request), and dozes instead of suspending while the driver
  is still loaded.
- TLS is rustls with a pure-Rust crypto provider (no C toolchain for the
  ARM build); a clock that reads 2011 is floored at the build's date for
  certificate checks.
- The Kobo update is `update-KoboRoot.tgz` from `build_koboroot.py`
  (published as `KoboRoot.tgz`): the reader and its launcher only, never
  an rcS. The Mini (firmware 3.19) and the Glo HD (4.38) share the update
  but not their boot scripts, so an rcS in it would stop one of them from
  booting; each gets its patched rcS once, from its install package.
- Installing downloads the signed `KoboRoot.tgz` to `.kobo/` and exits
  with code 12; the launcher reboots and the stock boot script unpacks it
  (the same path as a USB install). An update found during sleep goes
  back to sleep after the reboot (`sleep_after_update`).

## First install

The builds on the devices before this feature cannot update over the air:
install the first one by USB, as before.

- X4: `cd firmware && pio run -e x4pro` (or take `firmware.bin` from a CI
  run's artifacts), then from the repository root
  `python deploy/x4/flash.py install --env x4pro --port …`.
- Kobo: build and copy the install package for the device's firmware, as
  [the Mini's](kobo.md#install) or [the Glo HD's](kobo.md#install-on-the-glo-hd)
  instructions say. Not the CI artifact: that is the update
  (`update-KoboRoot.tgz`), with no patched rcS, so a stock device given it
  would go on starting the stock reader.

From then on, Menu → Wi-Fi & updates.
