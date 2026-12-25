# Raḥl OTA server

The firmware-update server for Raḥl devices: the Xteink X4 Pro/Classic
(ESP32-S3) and the Kobo Mini kiosk. A device downloads a small signed text
manifest for its device and channel; when the manifest names a newer build,
it downloads that build's file, checks size and SHA-256, and installs it.
GitHub Actions uploads new builds after the tests pass on `main`.

It is one small Rust binary (axum) that keeps everything as plain files under
`DATA_DIR`, so a single persistent volume is all the state there is.

```
CI ──── PUT /v1/files/{device}/{build}/{name} ────────▶ ┌────────────┐
   └─── PUT /v1/manifest/{device}/{channel} (signed) ──▶ │ OTA server │──▶ DATA_DIR/
device ─ GET /v1/manifest/{device}/{channel}?build=N ──▶ │            │     files/  manifests/
     └── GET /v1/files/{device}/{build}/{file} ────────▶ └────────────┘     checkins.jsonl
```

## Endpoints

| Method | Path | Auth | What it does |
|---|---|---|---|
| GET | `/healthz` | — | `200 ok` |
| GET | `/v1/time` | — | Server time, and the client's time zone when known |
| GET | `/v1/manifest/{device}/{channel}` | — | The current manifest, byte for byte; logs a check-in |
| PUT | `/v1/manifest/{device}/{channel}` | token | Publish a manifest |
| GET, HEAD | `/v1/files/{device}/{build}/{name}` | — | A release file, with single-range support |
| PUT | `/v1/files/{device}/{build}/{name}` | token | Upload a release file |
| GET | `/v1/releases` | — | Every current manifest, as JSON |
| GET | `/` | — | Status page: releases and recent check-ins |
| GET | `/flash`, `/flash/picco`, `/flash/{file}` | — | The web installers for the Xteink X4 and BOOX Picco (see below) |

"token" means `Authorization: Bearer <RELEASE_TOKEN>`; without it the answer
is `401`. When the server has no `RELEASE_TOKEN` at all, uploads answer `503`.

**Path segments** are checked before anything touches the disk (`400`
otherwise): `device` and `channel` match `[a-z0-9-]{1,32}`; `build` is a
decimal `u32` without leading zeros; a file `name` matches
`[A-Za-z0-9._-]{1,64}` and does not start with `.`.

**Errors** are short `text/plain` messages: `400` bad path, `401` bad token,
`404` not found, `409` conflict, `413` too large, `416` bad range, `422`
invalid manifest, `503` uploads disabled.

### `GET /v1/time`

```
unix=1793361600
ms=1793361600123
tz=America/Edmonton
posix=MST7MDT,M3.2.0,M11.1.0
```

This is for devices without a battery-backed clock. `tz` appears only when
the client's address could be placed (see `GEOIP_URL`). `posix` appears only
when `/usr/share/zoneinfo/{tz}` has a POSIX rule (the footer of a TZif v2+
file). A device can pass that string to `setenv("TZ", …)` without a zone
database.

The client's address is `X-Real-IP` (Railway's edge sets it), else the first
`X-Forwarded-For` entry, else the TCP peer. Private, loopback and link-local
addresses are never looked up. Answers are cached per address for 12 hours,
for at most 1000 addresses. The clock is read after the lookup, so a slow
lookup doesn't make the time stale. `Cache-Control: no-store`.

### `GET /v1/manifest/{device}/{channel}`

Answers `200 text/plain; charset=utf-8` with `Cache-Control: no-cache` and
the manifest exactly as uploaded, or `404` if nothing is published.

Devices should add `?build=N` (their running build), which is logged with the
request. Every manifest request, a 404 included, is a *check-in*. The last
200 are kept in memory and all are appended to `checkins.jsonl`:

```json
{"t":"2026-10-31T12:00:00Z","device":"x4pro","channel":"stable","build":122,"ip":"203.0.113.7","ua":"Rahl-X4/0.2.122"}
```

### `GET /v1/files/{device}/{build}/{name}` and `HEAD`

The file is streamed from disk as `application/octet-stream`, with
`Content-Length`, `ETag: "<sha256>"`, `Accept-Ranges: bytes` and
`Cache-Control: public, max-age=31536000, immutable`.

A single `Range: bytes=START-`, `bytes=START-END` or `bytes=-SUFFIX` answers
`206` with `Content-Range`, so an interrupted download can resume. A range
past the end is `416`. With `If-Range`, the range applies only if the ETag
matches. Several ranges at once are not supported; the whole file is sent
instead.

### `PUT /v1/files/{device}/{build}/{name}`

The body is the file, up to 256 MiB (`413` beyond), streamed to disk while it
is hashed. Answers:

* `201` when stored;
* `200` when exactly this file is already there, so a CI re-run is harmless;
* `409` for a different file under the same name, because release files never change.

The body of a `200` or `201` is:

```
sha256=<hex>
size=<bytes>
```

### `PUT /v1/manifest/{device}/{channel}`

The body is the manifest, 4 KiB at most (what the devices accept). It is published only if all of
these hold:

* it is well-formed (below), and its `device` and `channel` match the URL;
* `files/{device}/{build}/{file}` has been uploaded, with that `size` and `sha256`;
* its signature verifies with `OTA_PUBLIC_KEY`, when the server has one;
* the build moves forward. If the channel is at a higher build, the answer is
  `409`; `?force=1` makes it a deliberate rollback. The same build again is
  `200` when byte-identical, otherwise `409`.

Failures are `422` (or `409`), with a message saying what is wrong. Success
is `201`, or `200` for an identical re-publish.

The manifest becomes the channel's current one and is added to its history.
Then the device's old builds are pruned. The newest `KEEP_BUILDS` build
directories are kept, along with any build a current manifest of that device
still names.

### `GET /v1/releases`

```json
[{"device":"x4pro","channel":"stable","build":123,"version":"0.2.123","date":"2026-10-31T12:00:00Z","commit":"2bab77c","size":734512,"notes":"First OTA build"}]
```

### `GET /`

A self-contained HTML page listing the current releases and the 50 newest
check-ins. The page is public, so it shows only the network part of each
address (`203.0.113.x`); `checkins.jsonl` keeps the full address.

## Manifest format

UTF-8 text with LF line endings:

```
rahl-ota 1
device=x4pro
channel=stable
build=123
version=0.2.123
commit=2bab77c
date=2026-10-31T12:00:00Z
file=firmware.bin
size=734512
sha256=<64 lowercase hex>
pack_min=2
pack_max=3
notes=one line of free text (optional)
sig=<128 lowercase hex: Ed25519 signature>
```

* The first line is exactly `rahl-ota 1`.
* Then come `key=value` lines in any order, split at the first `=`. Keys are
  lowercase letters, digits, `_` and `-`. Unknown keys are allowed and
  ignored. Repeated keys, empty lines and control characters are not allowed.
* Required: `device`, `channel`, `build` (u32), `version`, `file`,
  `size` (u64), `sha256`. Optional: `commit`, `date`, `notes`, and
  `pack_min`/`pack_max` (0–65535, `pack_min ≤ pack_max`).
* The last line is `sig=…`; a newline after it is optional. The signature
  covers every byte before the `sig=` line: from the start of the file
  through the `\n` that ends the line before it.

The server is deliberately strict, so that whatever it accepts, the small
parsers on the devices can read.

### Keys and signing

The private key belongs to CI alone, as a repository secret. The server and
the devices get the public key. With openssl 3:

```sh
openssl genpkey -algorithm ed25519 -out ota-key.pem          # keep secret
openssl pkey -in ota-key.pem -pubout -outform DER | tail -c 32 \
  | od -An -v -tx1 | tr -d ' \n'                             # OTA_PUBLIC_KEY (64 hex)
```

To sign, write everything up to the `sig=` line to a file, sign those exact
bytes, and append the signature as one line of lowercase hex:

```sh
openssl pkeyutl -sign -inkey ota-key.pem -rawin -in manifest.unsigned -out manifest.sig
{ cat manifest.unsigned; printf 'sig=%s\n' "$(od -An -v -tx1 manifest.sig | tr -d ' \n')"; } > manifest.txt
```

The server checks with `verify_strict`, which refuses non-canonical
signatures and weak keys. That check only stops bad manifests from being
published; the devices must verify the signature themselves, with the public
key built into their firmware.

## Storage layout

```
DATA_DIR/
  files/{device}/{build}/{name}             release files (immutable)
  files/{device}/{build}/.{name}.sha256     their SHA-256, recorded at upload
  manifests/{device}/{channel}.txt          the current manifest
  manifests/{device}/{channel}/{build}.txt  every manifest published there
  checkins.jsonl                            check-in log (the newest 1000–2000 lines)
```

Every write goes to a temp file (`.{name}.….tmp`) in the same directory, is
fsynced, then renamed into place, so a crash never leaves a half-written
file. Temp files left over from a crash are deleted at startup. One process
owns the directory: don't run two servers on the same `DATA_DIR`.

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `PORT` | `8080` | Listening port (Railway sets it). The server listens on `[::]`, for both IPv4 and IPv6. |
| `DATA_DIR` | `/data` | Where everything is stored. Put it on a persistent volume. |
| `RELEASE_TOKEN` | unset | Bearer token for the two `PUT` endpoints. Unset: uploads answer `503`. |
| `OTA_PUBLIC_KEY` | unset | Ed25519 public key, 64 hex characters. Set: only manifests signed with the matching private key are published. Unset: any well-formed `sig=` is accepted. |
| `KEEP_BUILDS` | `10` | Build directories kept per device when pruning (at least 1). |
| `GEOIP_URL` | `http://ip-api.com/json/{ip}?fields=status,timezone` | Time-zone lookup; `{ip}` is replaced with the client's address. Empty turns the lookup off. Any service returning JSON with a `timezone` field works. |
| `RUST_LOG` | `info` | Log filter, e.g. `debug` or `info,tower_http=debug`. |

An empty value counts as unset, except for `GEOIP_URL`. An invalid
`OTA_PUBLIC_KEY`, `KEEP_BUILDS`, `PORT` or `GEOIP_URL` stops the server at
startup rather than letting it run with a surprise.

The default lookup uses ip-api.com's free endpoint: HTTP only, for
non-commercial use, 45 requests per minute from the server's address. The
server caches each answer and honours ip-api's `X-Rl`/`X-Ttl` rate-limit
headers, pausing lookups when told to. When a lookup fails or takes longer
than 2 s, `tz` is simply left out.

## Running locally

```sh
cd server
DATA_DIR=/tmp/ota RELEASE_TOKEN=dev cargo run
```

Then open <http://localhost:8080/>. Tests and lints:

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

## Uploading and publishing with curl

This is what the CI job does, shown here against a local server with `dev`
as the token:

```sh
BASE=http://localhost:8080
TOKEN=dev
DEVICE=x4pro CHANNEL=stable BUILD=123 FILE=firmware.bin

# 1. Upload the file. Repeating it with the same bytes answers 200.
curl --fail-with-body -H "Authorization: Bearer $TOKEN" -T "$FILE" \
  "$BASE/v1/files/$DEVICE/$BUILD/$FILE"

# 2. Write the manifest: everything before the sig= line.
cat > manifest.unsigned <<EOF
rahl-ota 1
device=$DEVICE
channel=$CHANNEL
build=$BUILD
version=0.2.$BUILD
commit=$(git rev-parse --short HEAD)
date=$(date -u +%Y-%m-%dT%H:%M:%SZ)
file=$FILE
size=$(wc -c < "$FILE" | tr -d ' ')
sha256=$(sha256sum "$FILE" | cut -d' ' -f1)
pack_min=2
pack_max=3
notes=Built from main
EOF

# 3. Sign it and append the sig= line.
openssl pkeyutl -sign -inkey ota-key.pem -rawin -in manifest.unsigned -out manifest.sig
{ cat manifest.unsigned; printf 'sig=%s\n' "$(od -An -v -tx1 manifest.sig | tr -d ' \n')"; } > manifest.txt

# 4. Publish. Add ?force=1 to roll a channel back to an older build.
curl --fail-with-body -H "Authorization: Bearer $TOKEN" -T manifest.txt \
  "$BASE/v1/manifest/$DEVICE/$CHANNEL"

# What a device sees:
curl "$BASE/v1/manifest/$DEVICE/$CHANNEL?build=122"
curl -C - -o fw.bin "$BASE/v1/files/$DEVICE/$BUILD/$FILE"    # resumable
```

On macOS use `shasum -a 256` instead of `sha256sum`.

In CI, a monotonic number such as `$GITHUB_RUN_NUMBER` makes a good build
number. Re-running a workflow keeps its run number, so the upload is accepted
only if the rebuilt file is byte-identical, and the manifest only if it is
too (use the commit's date rather than `date` for that). Otherwise the server
answers `409` rather than silently changing a published build. Both requests
are safe to repeat, so `curl --retry 5 --retry-all-errors` is fine on either.

## Deploying on Railway

The `Dockerfile` builds on `rust:1-bookworm` and runs on
`debian:bookworm-slim` with `ca-certificates` and `tzdata`. `railway.json`
selects that Dockerfile and the `/healthz` health check. For the service:

* Set **Root Directory** to `server`. Railway doesn't apply the root
  directory to the config file, so set the config-file path to
  `/server/railway.json`.
* Set **watch paths** to `/server/**`, so that firmware commits don't
  redeploy (and briefly stop) the server while CI is uploading.
* Mount a **volume** at `/data`. The server logs a warning at startup when it
  runs on Railway without one. Railway mounts volumes as root, so the image
  runs as root.
* Set the variables `RELEASE_TOKEN` (long and random, with the same value
  stored as a CI secret) and `OTA_PUBLIC_KEY`.
* Keep a **single replica**, because the store is a local volume.

A service with a volume is restarted rather than overlapped on redeploy, so
expect a few seconds of downtime per deploy; devices simply try again later.

## The web installer (`/flash`)

A page that installs Raḥl on an Xteink X4 Pro or X4 Classic from Chrome or
Edge, without any tools: it talks to the X4 over Web Serial (esptool-js)
and writes the Quran pack to its card through the File System Access API.
It follows `deploy/x4/flash.py`: a full 16 MB backup (checked against the
device's MD5, saved to Downloads and kept in IndexedDB) before the first
write; Raḥl goes only into the app slot stock doesn't occupy and the boot
selector points there; nothing is erased; the bootloader and partition
table are never written; units with secure boot or flash encryption are
refused; restore writes the selector and both slots back from a backup
taken before Raḥl.

The firmware and pack come from this server: the current `x4pro`, `x4c`
and `pack-x4` manifests on `stable`, each download checked against the
manifest's size and SHA-256. CI publishes `pack-x4` (the zip of the
`quran/` folder) only when it changed. The page and its scripts are
compiled into the binary (`src/flash/`; third-party files and their
versions in `src/flash/NOTICE`) and served under a CSP that allows
nothing but this origin.

`/flash/picco` is the same installer for the BOOX Picco (`picco` manifest).
It follows `deploy/picco/flash.py`: the Picco has one app slot, so Raḥl
replaces the BOOX software there and nothing else is written; restore puts
that slot back. Each page reads the partition table on connecting and
refuses the other page's reader.

The slot and selector logic (`src/flash/core.js`)
is tested under Node: `node --test tests/flash_core.mjs`.

