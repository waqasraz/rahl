# PlatformIO post-build script for the BOOX Picco: only firmware.bin may ever
# be written to the device, at 0xE0000. The platform also makes a merged image
# (blank up to 0xE0000) whose write at 0x0 would erase the vendor's bootloader
# and partition table, and `-t upload` / `-t erase` would do the same: drop
# the image, refuse the targets.
import os
import sys

Import("env")

BLOCKED = {"upload", "erase", "erase_upload", "uploadfs", "uploadfsota", "factory_flash"}
if BLOCKED & set(COMMAND_LINE_TARGETS):
    sys.exit("picco: install with deploy/picco/flash.py (see docs/picco.md)")


def drop_merged(source, target, env):
    path = os.path.join(env.subst("$BUILD_DIR"), env.subst("${PROGNAME}") + ".factory.bin")
    if os.path.exists(path):
        os.remove(path)
        print("picco_app_only.py: removed", os.path.basename(path))


env.AddPostAction("$BUILD_DIR/${PROGNAME}.bin", drop_merged)
env.AddPostAction("checkprogsize", drop_merged)
