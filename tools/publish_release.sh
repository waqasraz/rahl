#!/bin/sh
# Sign and publish one release to the update server. CI runs this on main
# after every test and build has passed (.github/workflows/ci.yml).
#
#   tools/publish_release.sh DIR
#
# DIR holds the build outputs: x4pro/firmware.bin, x4c/firmware.bin,
# kobo/KoboRoot.tgz. Environment:
#   MIDAD_BUILD, MIDAD_VERSION, MIDAD_COMMIT   the build identity the binaries were compiled with
#   OTA_SIGNING_KEY    Ed25519 seed (64 hex digits) the devices' release key comes from
#   OTA_RELEASE_TOKEN  the server's RELEASE_TOKEN
#   OTA_SERVER         default https://midad-ota-production.up.railway.app
#   OTA_CHANNEL        default stable
#
# Each file is uploaded first and its manifest published second, so a
# device never sees a manifest for a file that is not there yet. Re-running
# for the same build and files is harmless: the manifest is dated with the
# commit's time, so it is signed to the same bytes, and the server answers
# 200 for identical uploads and manifests. Each PUT is retried (a redeploy
# of the server takes it away for a few seconds).
set -eu

dir=${1:?usage: publish_release.sh DIR}
server=${OTA_SERVER:-https://midad-ota-production.up.railway.app}
channel=${OTA_CHANNEL:-stable}
: "${MIDAD_BUILD:?}" "${MIDAD_VERSION:?}" "${MIDAD_COMMIT:?}" "${OTA_SIGNING_KEY:?}" "${OTA_RELEASE_TOKEN:?}"

cd "$(dirname "$0")/.."
# The pack versions this build reads, from the reader's own constants.
pack_max=$(sed -n 's/^pub const VERSION: u16 = \([0-9]*\);.*/\1/p' crates/quran-pack/src/lib.rs)
pack_min=$(sed -n 's/^pub const MIN_VERSION: u16 = \([0-9]*\);.*/\1/p' crates/quran-pack/src/lib.rs)
[ -n "$pack_min" ] && [ -n "$pack_max" ] || { echo "could not read the pack versions" >&2; exit 1; }
# One line of notes: the commit's subject.
notes=$(git log -1 --format=%s | tr -d '\r\n\t' | cut -c1-160)
date=$(TZ=UTC git log -1 --date=format-local:%Y-%m-%dT%H:%M:%SZ --format=%cd)

cargo build -q --release -p midad-ota --features cli --bin midad-release
tool=target/release/midad-release
mkdir -p out/release

put() {
	# put URL FILE: PUT the file, fail on anything but 200/201.
	code=$(curl -sS --retry 5 --retry-all-errors --retry-delay 3 -o out/release/response.txt -w '%{http_code}' -X PUT \
		-H "Authorization: Bearer $OTA_RELEASE_TOKEN" -H 'Content-Type: application/octet-stream' \
		--data-binary "@$2" "$1")
	case "$code" in
	200 | 201) echo "  $code $1" ;;
	*)
		echo "PUT $1 failed ($code): $(cat out/release/response.txt)" >&2
		exit 1
		;;
	esac
}

publish() {
	device=$1 file=$2 name=$3
	[ -f "$file" ] || { echo "$file missing" >&2; exit 1; }
	manifest=out/release/$device.manifest
	$tool manifest --device "$device" --channel "$channel" --build "$MIDAD_BUILD" --version "$MIDAD_VERSION" \
		--commit "$MIDAD_COMMIT" --date "$date" --file "$file" --name "$name" --pack-min "$pack_min" --pack-max "$pack_max" \
		--notes "$notes" --key-env OTA_SIGNING_KEY --out "$manifest"
	# The manifest must verify against the key compiled into the firmware.
	$tool verify --manifest "$manifest" --file "$file"
	put "$server/v1/files/$device/$MIDAD_BUILD/$name" "$file"
	put "$server/v1/manifest/$device/$channel" "$manifest"
}

echo "publishing build $MIDAD_BUILD ($MIDAD_VERSION, $MIDAD_COMMIT) to $server ($channel)"
publish x4pro "$dir/x4pro/firmware.bin" firmware.bin
publish x4c "$dir/x4c/firmware.bin" firmware.bin
publish kobo "$dir/kobo/KoboRoot.tgz" KoboRoot.tgz
echo "done: $(curl -sS "$server/v1/releases")"
