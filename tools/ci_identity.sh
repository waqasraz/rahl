#!/bin/sh
# The build identity, as KEY=VALUE lines for $GITHUB_ENV (or `export $(…)`):
# build = the commit count (each merge to main is newer than the last),
# version = 0.2.<build>, the short commit, and the commit time (the clock
# floor the devices use to tell a never-set clock; see crates/rahl-ota).
set -eu
build=$(git rev-list --count HEAD)
echo "RAHL_BUILD=$build"
echo "RAHL_VERSION=0.2.$build"
echo "RAHL_COMMIT=$(git rev-parse --short=7 HEAD)"
echo "RAHL_BUILD_TIME=$(git log -1 --format=%ct)"
