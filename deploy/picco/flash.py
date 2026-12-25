#!/usr/bin/env python3
"""Install, back up and restore Raḥl on a BOOX Picco.

The Picco has one app slot, so Raḥl replaces the BOOX reader there. Nothing
else is written: the bootloader, the partition table, the boot selector and
BOOX's recovery app (safeboot) stay as they are. The full backup taken first
is the way back to the BOOX software.

    python deploy/picco/flash.py info                       chip, lock state, partition table
    python deploy/picco/flash.py backup                     full 16 MB dump, read twice and compared
    python deploy/picco/flash.py install [--firmware FILE]  backup (if none) + write the app slot
    python deploy/picco/flash.py restore [--backup FILE]    the app slot from the backup

The BOOX software hides the USB port. To connect: switch the Picco off, hold
Power and Up together while plugging the cable in, for about ten seconds.

Needs esptool 5 (`uv tool install esptool`). Keep the backup: it is the only
copy of this unit's own software.
"""
import argparse
import glob
import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import time

REPO = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
BACKUP_DIR = os.path.join(REPO, "out", "picco")
FIRMWARE = os.path.join(REPO, "firmware", ".pio", "build", "picco", "firmware.bin")
FLASH_SIZE = 16 * 1024 * 1024
TABLE_OFF, TABLE_LEN = 0x8000, 0xC00
APP_OFF, APP_LEN = 0xE0000, 0xE70000
APP_SUBTYPE_OTA_0 = 0x10
TAG = b"Rahl_Picco"  # the USB product name in our build
ESP32S3 = 9  # chip id in the image header


def partitions(raw):
    """[(name, type, subtype, offset, size)] of a binary partition table."""
    out = []
    for i in range(0, len(raw) - 31, 32):
        magic, ptype, sub, off, size = struct.unpack("<HBBII", raw[i:i + 12])
        if magic != 0x50AA:
            break
        out.append((raw[i + 12:i + 28].split(b"\0")[0].decode("ascii", "replace"), ptype, sub, off, size))
    return out


def is_picco_table(parts):
    """Exactly the vendor's layout: one OTA slot, where we expect it, and the
    recovery app. An Xteink's table (two slots) or a rewritten one is not."""
    ota = [(o, s) for _, t, sub, o, s in parts if t == 0 and 0x10 <= sub < 0x20]
    safeboot = any(n == "safeboot" and t == 0 for n, t, _, _, _ in parts)
    return ota == [(APP_OFF, APP_LEN)] and safeboot and \
        any(t == 0 and sub == APP_SUBTYPE_OTA_0 and o == APP_OFF for _, t, sub, o, _ in parts)


def check_firmware(data):
    """Why this image must not be written, or None."""
    if len(data) < 24 or data[0] != 0xE9:
        return "not an ESP32 app image"
    if struct.unpack("<H", data[12:14])[0] != ESP32S3:
        return "not built for the ESP32-S3"
    if TAG not in data:
        return "not the Picco build of Rahl"
    if len(data) > APP_LEN:
        return "larger than the app slot"
    return None


def locked(sec):
    """Why the unit cannot be flashed safely, or None. Unreadable = locked."""
    boot = re.search(r"Secure Boot:\s*(Enabled|Disabled)", sec, re.I)
    enc = re.search(r"Flash Encryption:\s*(Enabled|Disabled)", sec, re.I)
    if not boot or not enc:
        return "the security state could not be read"
    if boot.group(1).lower() == "enabled":
        return "secure boot is on"
    if enc.group(1).lower() == "enabled":
        return "flash encryption is on"
    return None


def esptool(args, port, baud=None, capture=False):
    cmd = [sys.executable, "-m", "esptool"]
    for d in os.environ.get("PATH", "").split(os.pathsep):
        for name in ("esptool", "esptool.exe"):
            if os.path.isfile(os.path.join(d, name)):
                cmd = [os.path.join(d, name)]
                break
        else:
            continue
        break
    cmd += ["--chip", "esp32s3"] + (["--port", port] if port else []) + (["--baud", str(baud)] if baud else []) + args
    print("+", " ".join(cmd))
    r = subprocess.run(cmd, capture_output=capture, text=True)
    if r.returncode != 0:
        if capture:
            print(r.stdout, r.stderr)
        sys.exit("esptool failed (%d). Is the Picco connected in download mode? (Off, then hold Power and Up "
                 "while plugging in.)" % r.returncode)
    return (r.stdout + r.stderr) if capture else ""


def sha(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def connect(port, baud):
    """MAC and partition table of the connected unit; exits unless it is an
    unlocked Picco."""
    out = esptool(["get-security-info"], port, capture=True)
    why = locked(out)
    if why:
        sys.exit("REFUSING: " + why)
    m = re.search(r"\bMAC:\s*([0-9a-f]{2}(?::[0-9a-f]{2}){5})", out + esptool(["read-mac"], port, capture=True), re.I)
    if not m:
        sys.exit("esptool did not report the MAC address")
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "table.bin")
        esptool(["read-flash", hex(TABLE_OFF), hex(TABLE_LEN), path], port, baud, capture=True)
        with open(path, "rb") as f:
            parts = partitions(f.read())
    for name, _, _, off, size in parts:
        print("  %-10s 0x%06X  0x%06X" % (name, off, size))
    if not is_picco_table(parts):
        sys.exit("REFUSING: this is not the BOOX Picco's partition table; nothing was written")
    return m.group(1).lower()


def find_backup(mac, named=None):
    """The newest backup of this unit from before Raḥl, checked."""
    for path in [named] if named else sorted(glob.glob(os.path.join(BACKUP_DIR, "picco-*.bin")), reverse=True):
        try:
            with open(os.path.splitext(path)[0] + ".json") as f:
                meta = json.load(f)
        except (OSError, ValueError):
            meta = {}
        if meta.get("mac") == mac and not meta.get("rahl") and os.path.getsize(path) == FLASH_SIZE \
                and sha(path) == meta.get("sha256"):
            return path
        if named:
            sys.exit("REFUSING: %s is not an intact backup of this unit from before Rahl" % path)
    return None


def backup(mac, port, baud):
    os.makedirs(BACKUP_DIR, exist_ok=True)
    out = os.path.join(BACKUP_DIR, time.strftime("picco-%Y%m%d-%H%M%S.bin"))
    part, again = out + ".part", out + ".verify"
    print("reading the whole flash twice (a few minutes)...")
    for path in (part, again):
        esptool(["read-flash", "0", str(FLASH_SIZE), path], port, baud)
    if sha(part) != sha(again) or os.path.getsize(part) != FLASH_SIZE:
        sys.exit("the two reads differ: bad cable or port, no backup made")
    os.remove(again)
    with open(part, "rb") as f:
        data = f.read()
    os.replace(part, out)
    with open(os.path.splitext(out)[0] + ".json", "w") as f:
        json.dump({"mac": mac, "sha256": sha(out), "rahl": TAG in data[APP_OFF:APP_OFF + APP_LEN]}, f, indent=1)
    print("backup:", out)


def write_app(path, port, baud):
    # `keep`: the image goes in byte for byte.
    esptool(["write-flash", "--flash-mode", "keep", "--flash-size", "keep", hex(APP_OFF), path], port, baud)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("cmd", choices=["info", "backup", "install", "restore"])
    ap.add_argument("--port")
    ap.add_argument("--baud", type=int, default=921600)
    ap.add_argument("--firmware", default=FIRMWARE)
    ap.add_argument("--backup")
    a = ap.parse_args()
    if a.cmd == "install":
        if not os.path.exists(a.firmware):
            sys.exit("%s missing: run `pio run -e picco` in firmware/, or pass --firmware" % a.firmware)
        with open(a.firmware, "rb") as f:
            why = check_firmware(f.read())
        if why:
            sys.exit("REFUSING: %s is %s" % (a.firmware, why))
    mac = connect(a.port, a.baud)
    print("BOOX Picco, unlocked")
    if a.cmd == "info":
        print("backup of this unit:", find_backup(mac) or "none yet")
    elif a.cmd == "backup":
        backup(mac, a.port, a.baud)
    elif a.cmd == "install":
        if not find_backup(mac, a.backup):
            backup(mac, a.port, a.baud)
            if not find_backup(mac):
                sys.exit("REFUSING: this Picco already runs Rahl and there is no backup of it from before; "
                         "find that backup and name it with --backup")
        write_app(a.firmware, a.port, a.baud)
        print("done. Unplug, then press Power.")
    else:
        path = find_backup(mac, a.backup)
        if not path:
            sys.exit("no backup of this unit from before Rahl in " + BACKUP_DIR)
        with open(path, "rb") as f:
            f.seek(APP_OFF)
            app = f.read(APP_LEN)
        with tempfile.TemporaryDirectory() as d:
            tmp = os.path.join(d, "app.bin")
            with open(tmp, "wb") as f:
                f.write(app)
            write_app(tmp, a.port, a.baud)
        print("the previous software is back.")


if __name__ == "__main__":
    main()
