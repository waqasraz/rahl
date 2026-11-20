#!/bin/sh
# The body of a GitHub release, in Markdown, on stdout:
#
#   tools/release_notes.sh [PREVIOUS_TAG]
#
# Lists what changed since PREVIOUS_TAG (default: the newest v* tag before
# HEAD; with none, the whole history): the merged pull requests (main's
# first-parent merges), then every commit in a fold. The downloads table
# and the pointer to the flashing guide come first, because that is what
# someone downloading wants. Environment: RAHL_VERSION, RAHL_BUILD,
# RAHL_COMMIT (tools/ci_identity.sh) and GITHUB_REPOSITORY (owner/name).
set -eu
cd "$(dirname "$0")/.."
: "${RAHL_VERSION:?}" "${RAHL_BUILD:?}" "${RAHL_COMMIT:?}"
repo=${GITHUB_REPOSITORY:-waqasraz/rahl}
prev=${1:-$(git describe --tags --abbrev=0 --match 'v*' HEAD^ 2>/dev/null || true)}
range=${prev:+$prev..}HEAD
guide="https://github.com/$repo/blob/v$RAHL_VERSION/docs/flashing.md"

cat <<EOF
Raḥl $RAHL_VERSION (build $RAHL_BUILD, commit \`$RAHL_COMMIT\`). Devices that already run Raḥl get this build over Wi-Fi (Menu → Wi-Fi & updates → Check for updates); the files below are for installing by cable.

> **Install at your own risk.** Raḥl is an independent, unofficial project, not made or supported by Xteink or Kobo, and provided as is, without warranty of any kind. The installers back up the device first and keep the stock firmware, but a dropped cable or a flat battery mid-write can still cause trouble. Keep your backup.

**Xteink X4: install from the browser with the [web installer](https://rahl-ota-production.up.railway.app/flash)** (Chrome or Edge). Everything else: [docs/flashing.md]($guide)

| File | For |
|---|---|
| \`rahl-pack-x4-$RAHL_VERSION.zip\` | the Quran (pages, fonts, sleep cards) for the X4's card |
| \`rahl-pack-kobo-$RAHL_VERSION.zip\` | the Quran for a Kobo |
| \`rahl-x4pro-$RAHL_VERSION.bin\` | Xteink X4 Pro (touch + front light) |
| \`rahl-x4c-$RAHL_VERSION.bin\` | Xteink X4 Classic (buttons only) |
| \`flash.py\`, \`make_sd.py\` | X4 installer (backs up the whole flash first, keeps the stock firmware) and card setup |
| \`rahl-kobo-mini-3.19.5761-KoboRoot.tgz\` | Kobo Mini on firmware 3.19.5761, first install |
| \`rahl-kobo-glohd-4.38.23852-KoboRoot.tgz\` | Kobo Glo HD on firmware 4.38.23852, first install |
| \`rahl-kobo-update-KoboRoot.tgz\` | any Kobo already running Raḥl |
| \`rahl-kobo-*-restore-KoboRoot.tgz\` | Kobo: back to the stock reader |
| \`rahl.cfg\` | settings file (every key commented) |
| \`SHA256SUMS\` | checksums of the files above |

EOF

if [ -n "$prev" ]; then
	echo "## Changes since $prev"
else
	echo "## Changes"
fi
echo
# Pull requests: the merge commits on main's first-parent line.
prs=0
for c in $(git log --first-parent --merges --format=%H "$range"); do
	num=$(git log -1 --format=%s "$c" | sed -n 's/^Merge pull request #\([0-9][0-9]*\) .*/\1/p')
	[ -n "$num" ] || continue
	# GitHub puts the pull request's title on the merge's first body line.
	title=$(git log -1 --format=%b "$c" | sed -n '/./{p;q;}')
	echo "- ${title:-(no title)} (#$num)"
	prs=$((prs + 1))
done
if [ "$prs" -eq 0 ]; then
	echo "- No pull requests merged in this range."
fi
echo
n=$(git rev-list --count --no-merges "$range")
echo "<details><summary>All $n commits</summary>"
echo
git log --no-merges --format='- %s (%h)' "$range"
echo
echo "</details>"
if [ -n "$prev" ]; then
	echo
	echo "Full diff: https://github.com/$repo/compare/$prev...v$RAHL_VERSION"
fi
