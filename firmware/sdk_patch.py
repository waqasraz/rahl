# PlatformIO pre-build script: small, measured changes to the pinned FreeInk
# SDK checkout that have not been upstreamed yet. Each edit is idempotent
# (string replace, skipped when already applied), so a fresh
# `git submodule update` gets them back on the next build. The submodule
# shows as modified in `git status`; that is expected.
#
# Measured on the X4 Pro, 2026-10-29 (page font of 341 KB):
#   stock SDK (20 MHz, 4 KB DMA chunks)      327 ms   ~1.0 MB/s
#   64-sector chunks                          297 ms
#   + SDMMC_FREQ_HIGHSPEED (40 MHz)           211 ms   ~1.6 MB/s; 564 KB in 185 ms
import os
import sys

Import("env")

SDK = os.path.join(env["PROJECT_DIR"], "freeink-sdk", "libs", "hardware", "SDCardManager", "src")

EDITS = [
    # The OEM runs the data clock at 40 MHz; SDMMC_FREQ_DEFAULT is 20 MHz in
    # esp-idf, so the comment next to it was right and the constant was not.
    ("SdmmcBlockDevice.cpp",
     "  host.max_freq_khz = SDMMC_FREQ_DEFAULT;  // 40 MHz\n",
     "  host.max_freq_khz = SDMMC_FREQ_HIGHSPEED;  // 40 MHz (SDMMC_FREQ_DEFAULT is 20 MHz)\n"),
    # 32 KB DMA bounce buffer instead of 4 KB: fewer transfers per file.
    ("SdmmcBlockDevice.h",
     "  static constexpr size_t kMaxTransferSectors = 8;\n",
     "  static constexpr size_t kMaxTransferSectors = 64;\n"),
]

for name, old, new in EDITS:
    path = os.path.join(SDK, name)
    if not os.path.exists(path):
        sys.exit("sdk_patch.py: %s missing (run `git submodule update --init`)" % path)
    with open(path) as f:
        text = f.read()
    if new in text:
        continue
    if old not in text:
        sys.exit("sdk_patch.py: %s changed upstream; re-check the edit for %r" % (name, old.strip()))
    with open(path, "w") as f:
        f.write(text.replace(old, new))
    print("sdk_patch.py: patched", name)
