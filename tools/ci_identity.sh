#!/bin/sh
# The build identity, as KEY=VALUE lines for $GITHUB_ENV (or `export $(…)`):
# build = the commit count (each merge to main is newer than the last),
# version = 0.2.<build>, the short commit, and the commit time (the clock
# floor the devices use to tell a never-set clock; see crates/midad-ota).
set -eu
build=$(git rev-list --count HEAD)
echo "MIDAD_BUILD=$build"
echo "MIDAD_VERSION=0.2.$build"
echo "MIDAD_COMMIT=$(git rev-parse --short=7 HEAD)"
echo "MIDAD_BUILD_TIME=$(git log -1 --format=%ct)"
