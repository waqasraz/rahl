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

Needs esptool 5 (`uv tool install esptool`). Keep the backup, both the .bin
and the .json beside it: it is the only copy of this unit's own software.
"""
import argparse
import functools
import glob
import hashlib
import json
import operator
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
# The vendor's whole table: (type, subtype, offset, size). firmware/partitions_picco.csv.
VENDOR_TABLE = [
    (1, 0x02, 0x9000, 0xC000), (1, 0x00, 0x15000, 0x2000),  # nvs, otadata
    (0, 0x00, 0x20000, 0xC0000), (0, 0x10, APP_OFF, APP_LEN),  # safeboot, app
    (1, 0x82, 0xF50000, 0x80000), (1, 0x03, 0xFD0000, 0x10000),  # spiffs, coredump
]
TAG = b"Rahl_Picco"  # the USB product name in our build
ESP32S3 = 9  # chip id in the image header
STILL = "The Picco is still in download mode: go on with the next command, or unplug it and press Power."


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
    """Exactly the vendor's layout, every entry where and as big as it was."""
    return [p[1:] for p in parts] == VENDOR_TABLE


def image_error(data):
    """Why an ESP32 app image is incomplete or damaged, or None: its segments,
    its checksum and, when it carries one, its SHA-256."""
    pos, check = 24, 0xEF
    for _ in range(data[1]):
        if pos + 8 > len(data):
            return "cut short"
        size = struct.unpack("<I", data[pos + 4:pos + 8])[0]
        pos += 8
        if pos + size > len(data):
            return "cut short"
        check = functools.reduce(operator.xor, data[pos:pos + size], check)
        pos += size
    end = pos + 16 - pos % 16  # the checksum is the last byte of its 16
    if end > len(data):
        return "cut short"
    if data[end - 1] != check:
        return "damaged (checksum)"
    if data[23] == 1 and data[end:end + 32] != hashlib.sha256(data[:end]).digest():
        return "cut short or damaged (SHA-256)"
    return None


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
    return image_error(data)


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


def esptool(args, port, baud=None, capture=False, last=False):
    """Run esptool. Only the `last` call restarts the device: any other reset
    would start the BOOX software, which hides the USB port."""
    cmd = [sys.executable, "-m", "esptool"]
    for d in os.environ.get("PATH", "").split(os.pathsep):
        for name in ("esptool", "esptool.exe"):
            if os.path.isfile(os.path.join(d, name)):
                cmd = [os.path.join(d, name)]
                break
        else:
            continue
        break
    cmd += ["--chip", "esp32s3"] + (["--port", port] if port else []) + (["--baud", str(baud)] if baud else [])
    cmd += ["--after", "hard-reset" if last else "no-reset"] + args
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


def used_port(out):
    """The serial port esptool says it connected on, or None."""
    found = re.findall(r"^Connected to .* on (\S+):\s*$", out, re.M) or re.findall(r"^Serial port (\S+?):?\s*$", out, re.M)
    return found[-1] if found else None


def connect(port, baud):
    """(MAC, port) of the connected unit; exits unless it is an unlocked
    Picco. Without --port, esptool picks a port at each call: everything after
    the first call stays on the port that one used, so the unit that is
    checked and backed up is the unit written."""
    out = esptool(["get-security-info"], port, capture=True)
    port = port or used_port(out)
    if not port:
        sys.exit("esptool did not say which port the Picco is on: name it with --port")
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
    return m.group(1).lower(), port


def app_error(path):
    """Why the app in a backup would not start, or None."""
    with open(path, "rb") as f:
        f.seek(APP_OFF)
        app = f.read(APP_LEN)
    return image_error(app) if app[0] == 0xE9 else "empty"


def find_backup(mac, named=None, starts=False):
    """The newest backup of this unit from before Raḥl, checked. `starts`:
    only one whose app is whole (one taken after an interrupted write is not)."""
    for path in [named] if named else sorted(glob.glob(os.path.join(BACKUP_DIR, "picco-*.bin")), reverse=True):
        try:
            with open(os.path.splitext(path)[0] + ".json") as f:
                meta = json.load(f)
        except (OSError, ValueError):
            meta = {}
        if meta.get("mac") == mac and not meta.get("rahl") and os.path.getsize(path) == FLASH_SIZE \
                and sha(path) == meta.get("sha256") and not (starts and app_error(path)):
            return path
        if named:
            sys.exit("REFUSING: %s is not an intact backup of this unit from before Rahl" % path)
    return None


def backup(mac, port, baud):
    os.makedirs(BACKUP_DIR, exist_ok=True)
    # Named by unit, so two backed up at once never share a file; the web
    # installer reads the MAC from the name too.
    out = os.path.join(BACKUP_DIR, "picco-%s-%s.bin" % (mac.replace(":", ""), time.strftime("%Y%m%d-%H%M%S")))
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
    print("backup: %s (keep the .json beside it: restore needs both)" % out)


def write_app(data, port, baud):
    """Write these bytes, the ones that were checked: a build may have
    replaced the file they came from since."""
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "app.bin")
        with open(path, "wb") as f:
            f.write(data)
        # `keep`: the image goes in byte for byte.
        esptool(["write-flash", "--flash-mode", "keep", "--flash-size", "keep", hex(APP_OFF), path], port, baud,
                last=True)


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
            firmware = f.read()
        why = check_firmware(firmware)
        if why:
            sys.exit("REFUSING: %s is %s" % (a.firmware, why))
    mac, port = connect(a.port, a.baud)
    print("BOOX Picco, unlocked")
    if a.cmd == "info":
        print("backup of this unit:", find_backup(mac) or "none yet")
        print(STILL)
    elif a.cmd == "backup":
        backup(mac, port, a.baud)
        print(STILL)
    elif a.cmd == "install":
        if not find_backup(mac, a.backup):
            backup(mac, port, a.baud)
            if not find_backup(mac):
                sys.exit("REFUSING: this Picco already runs Rahl and there is no backup of it from before; "
                         "find that backup and name it with --backup")
        write_app(firmware, port, a.baud)
        print("done. Unplug, then press Power.")
    else:
        path = find_backup(mac, a.backup, starts=True)
        if not path:
            sys.exit("no intact backup of this unit from before Rahl in " + BACKUP_DIR)
        with open(path, "rb") as f:
            f.seek(APP_OFF)
            app = f.read(APP_LEN)
        write_app(app, port, a.baud)
        print("the previous software is back.")


if __name__ == "__main__":
    main()
