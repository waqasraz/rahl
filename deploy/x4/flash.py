#!/usr/bin/env python3
"""Install, back up and restore Raḥl on an Xteink X4 family device.

The device is never erased and its bootloader and partition table are never
touched. The reader goes into the app slot the stock boot selector does not
point at (app1 on the units seen so far) and the selector (otadata) is
pointed there; the stock firmware stays in its own slot. Restoring is
writing the backed-up otadata and app slots back.

    python deploy/x4/flash.py info                   chip, security, model
    python deploy/x4/flash.py backup                 full 16 MB dump, read twice and compared
    python deploy/x4/flash.py install [--env x4pro]  backup (if none) + write the free slot + otadata
    python flash.py install --firmware rahl-x4pro-0.2.N.bin
                                                     the same with a firmware file from a GitHub release
    python deploy/x4/flash.py restore                otadata + app slots from the backup (stock boots again)
    python deploy/x4/flash.py restore --full         the whole backup
    python deploy/x4/flash.py monitor                serial console

Options: --port COMn (auto by default), --backup FILE, --baud N,
--firmware FILE (install that image instead of PlatformIO's build).

Backups go to out/x4/ inside the repository, or to rahl-backups/ next to
this script when it was downloaded on its own (from a release).

Each backup is tied to the unit it came from: `flash-*.json` next to it
records the chip and MAC, and `install`/`restore` only pick up a backup
whose MAC matches the connected device (an explicit --backup from another
unit needs --force).

Needs esptool 5 on PATH (`uv tool install esptool` or `pip install esptool`),
and for `install` without --firmware PlatformIO's build (`pio run -e <env>`).
"""
import argparse
import glob
import hashlib
import os
import re
import struct
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
# In a checkout, next to the other build outputs; a flash.py downloaded on
# its own keeps its backups beside itself.
if os.path.exists(os.path.join(REPO, "Cargo.toml")) and os.path.isdir(os.path.join(REPO, "firmware")):
    BACKUP_DIR = os.path.join(REPO, "out", "x4")
else:
    BACKUP_DIR = os.path.join(HERE, "rahl-backups")
# The USB product name each S3 build carries (firmware/platformio.ini).
FW_MODEL = {b"Rahl_X4_Pro": "x4pro", b"Rahl_X4_Classic": "x4c"}
FLASH_SIZE = 16 * 1024 * 1024
OTADATA_OFF, OTADATA_LEN = 0xE000, 0x2000
# App slots per chip: (offset, size) of app0 and app1 (stock S3 table;
# CrossPoint's C3 table).
SLOTS = {
    "esp32s3": [(0x10000, 0x7E0000), (0x7F0000, 0x7E0000)],
    "esp32c3": [(0x10000, 0x640000), (0x650000, 0x640000)],
}
ESP_OTA_IMG_VALID = 2
# States the bootloader skips (bootloader_common_ota_select_invalid).
ESP_OTA_IMG_INVALID, ESP_OTA_IMG_ABORTED = 3, 4


def otadata_image(slot):
    """An otadata partition image whose single valid entry boots `slot`.

    Entry layout (esp_ota_select_entry_t): seq u32, 20 label bytes, state u32,
    crc u32 = esp_rom_crc32_le(UINT32_MAX, &seq, 4). The bootloader boots
    slot (seq - 1) % 2 of the highest valid seq; the second sector is left
    erased, as the stock image has it.
    """
    import zlib
    seq = 1 + slot
    entry = struct.pack("<I", seq) + b"\xff" * 20 + struct.pack("<I", ESP_OTA_IMG_VALID)
    entry += struct.pack("<I", zlib.crc32(struct.pack("<I", seq), 0xFFFFFFFF))
    sector = entry + b"\xff" * (0x1000 - len(entry))
    return sector + b"\xff" * 0x1000


def active_slot(data):
    """Which app slot the backed-up otadata boots (None = none valid).

    Mirrors the bootloader: an entry counts only with a valid CRC and a
    state the bootloader does not reject (INVALID / ABORTED are skipped).
    """
    import zlib
    best = None
    for off in (OTADATA_OFF, OTADATA_OFF + 0x1000):
        seq, state, crc = struct.unpack("<I", data[off:off + 4])[0], struct.unpack("<I", data[off + 24:off + 28])[0], \
            struct.unpack("<I", data[off + 28:off + 32])[0]
        if seq == 0xFFFFFFFF or crc != zlib.crc32(struct.pack("<I", seq), 0xFFFFFFFF):
            continue
        if state in (ESP_OTA_IMG_INVALID, ESP_OTA_IMG_ABORTED):
            continue
        if best is None or seq > best:
            best = seq
    return None if best is None else (best - 1) % 2


def slot_empty(data, chip, slot):
    off, _ = SLOTS[chip][slot]
    return data[off] == 0xFF  # no image magic (0xE9)


def slot_kind(data, chip, slot):
    """What a slot of a flash dump holds: 'empty', 'stock', 'rahl' or 'unknown'.

    Rahl's image carries its USB product string; the Xteink images carry
    their board tags. The boot selector is deliberately not used for this:
    a dump taken after an install has the selector on Rahl's slot.
    """
    off, length = SLOTS[chip][slot]
    if data[off] == 0xFF:
        return "empty"
    img = data[off:off + length]
    if b"Rahl_X4" in img or b"Midad_X4" in img:  # Midad: the old name
        return "rahl"
    if b"ESP32S3_X4" in img or b"xteink" in img.lower():
        return "stock"
    return "unknown"


def slot_kinds(data, chip):
    return [slot_kind(data, chip, s) for s in range(len(SLOTS[chip]))]


def esptool_bin():
    for name in ("esptool", "esptool.py"):
        for p in os.environ.get("PATH", "").split(os.pathsep):
            for ext in ("", ".exe"):
                f = os.path.join(p, name + ext)
                if os.path.isfile(f):
                    return [f]
    return [sys.executable, "-m", "esptool"]


def run(args, port=None, chip=None, baud=None, capture=False):
    cmd = esptool_bin()
    if port:
        cmd += ["--port", port]
    if chip:
        cmd += ["--chip", chip]
    if baud:
        cmd += ["--baud", str(baud)]
    cmd += args
    print("+", " ".join(cmd))
    if capture:
        r = subprocess.run(cmd, capture_output=True, text=True)
        print(r.stdout)
        if r.returncode != 0:
            print(r.stderr)
        return r
    r = subprocess.run(cmd)
    if r.returncode != 0:
        sys.exit("esptool failed (%d)" % r.returncode)
    return r


class Device:
    def __init__(self, chip, chip_name, port, mac, sec_out):
        self.chip, self.chip_name, self.port, self.mac, self.sec_out = chip, chip_name, port, mac, sec_out


def detect(port):
    """Chip id, MAC, port and security state from the connected device."""
    r = run(["chip-id"], port=port, capture=True)
    if r.returncode != 0:
        sys.exit("cannot talk to the device: is it on, plugged in, and unlocked? (see docs/x4.md)")
    out = r.stdout + r.stderr
    m = re.search(r"Chip type:\s*(ESP32-[A-Z0-9]+)", out, re.I)
    chip_name = m.group(1).upper() if m else "?"
    chip = {"ESP32-S3": "esp32s3", "ESP32-C3": "esp32c3"}.get(chip_name)
    if not chip:
        sys.exit("unexpected chip %s: only the ESP32-S3 (X4 Pro / Classic) and ESP32-C3 (X4 / X3) are known" % chip_name)
    m = re.search(r"\bMAC:\s*([0-9a-f]{2}(?::[0-9a-f]{2}){5})", out, re.I)
    if not m:
        sys.exit("esptool did not report the MAC address; cannot tie a backup to this unit")
    mac = m.group(1).lower()
    m = re.search(r"Serial port\s+(\S+)", out)  # esptool 5 prints "Serial port /dev/x:" with a colon
    port = port or (m.group(1).rstrip(":") if m else None)
    sec = run(["get-security-info"], port=port, chip=chip, capture=True)
    if sec.returncode != 0:
        sys.exit("get-security-info failed (%d): the lock state is unknown, refusing to continue" % sec.returncode)
    return Device(chip, chip_name, port, mac, sec.stdout + sec.stderr)


def security_ok(sec_out):
    """Refuse when flashing plaintext would not boot or could not be undone.

    Fails closed: output that does not state both the secure-boot and the
    flash-encryption status counts as locked."""
    bad = []
    if not re.search(r"Secure Boot:\s*(Enabled|Disabled)", sec_out, re.I) or \
            not re.search(r"Flash Encryption:\s*(Enabled|Disabled)", sec_out, re.I):
        bad.append("the security state could not be read (get-security-info output not understood)")
    if re.search(r"Secure Boot:\s*Enabled", sec_out, re.I):
        bad.append("secure boot is enabled (unsigned apps will not boot)")
    if re.search(r"Flash Encryption:\s*Enabled", sec_out, re.I) or re.search(r"FLASH_CRYPT_CNT.*(1|3|7)\b", sec_out):
        bad.append("flash encryption is enabled (a plaintext app would brick the boot)")
    if re.search(r"(Download Mode|DIS_DOWNLOAD_MODE|secure download).*(Disabled|Enabled)", sec_out, re.I) and \
            re.search(r"Secure Download Mode:\s*Enabled|DIS_DOWNLOAD_MODE.*=\s*1", sec_out, re.I):
        bad.append("download mode is restricted (reads would not verify)")
    return bad


def model_from_image(data):
    """Best effort only. The S3 stock image carries the strings of every
    variant (Pro and Classic share one app, selected at runtime), so it
    cannot tell the two apart; `install` needs --env on an S3."""
    if b"ESP32S3_X4" in data:
        return None, "Xteink X4 Pro or X4 Classic (ESP32-S3): pass --env x4pro|x4c"
    if b"xteink" in data.lower():
        return "x4", "Xteink X4 / X3 (ESP32-C3)"
    return None, "unknown"


def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def backup_meta(path):
    """The {chip, mac} recorded next to a backup, or None for one without."""
    meta = os.path.splitext(path)[0] + ".json"
    if not os.path.exists(meta):
        return None
    import json
    with open(meta) as f:
        return json.load(f)


def backup_intact(path, meta):
    """The file still has the size and SHA-256 recorded when it was taken."""
    return os.path.getsize(path) == FLASH_SIZE and sha(path) == meta.get("sha256")


def backup_pristine(path, meta, chip):
    """True when no slot of the dump holds Rahl (taken before any install)."""
    if "pristine" in meta:
        return bool(meta["pristine"])
    with open(path, "rb") as f:
        return "rahl" not in slot_kinds(f.read(), chip)


def corrupt_backups(dev):
    """Backups of this unit whose size or hash no longer match their sidecar."""
    out = []
    for path in sorted(glob.glob(os.path.join(BACKUP_DIR, "flash-*.bin"))):
        meta = backup_meta(path)
        if meta and meta.get("mac") == dev.mac and meta.get("chip") == dev.chip and not backup_intact(path, meta):
            out.append(path)
    return out


def latest_backup(dev, pristine=False):
    """The newest intact backup taken from this very unit (by MAC); with
    `pristine`, the newest one taken before Rahl was ever installed, which
    is what `restore` must write back. None if there is none."""
    for path in sorted(glob.glob(os.path.join(BACKUP_DIR, "flash-*.bin")), reverse=True):
        meta = backup_meta(path)
        if not (meta and meta.get("mac") == dev.mac and meta.get("chip") == dev.chip):
            continue
        if not backup_intact(path, meta):
            print("WARNING: %s no longer matches its recorded size/hash; ignored" % path)
            continue
        if pristine and not backup_pristine(path, meta, dev.chip):
            continue
        return path
    return None


def check_backup(path, dev, force):
    """An explicitly named backup must come from the connected unit."""
    meta = backup_meta(path)
    if meta is None:
        msg = "%s has no .json sidecar, so it cannot be tied to this unit (MAC %s)" % (path, dev.mac)
    elif meta.get("mac") != dev.mac or meta.get("chip") != dev.chip:
        msg = "%s was taken from %s %s, but the connected unit is %s %s" % (
            path, meta.get("chip"), meta.get("mac"), dev.chip, dev.mac)
    elif not backup_intact(path, meta):
        sys.exit("REFUSING: %s no longer matches its recorded size/hash; it cannot be trusted" % path)
    else:
        return
    if not force:
        sys.exit("REFUSING: " + msg + " (--force to use it anyway)")
    print("WARNING:", msg)


def do_backup(dev, baud, out=None):
    port, chip = dev.port, dev.chip
    os.makedirs(BACKUP_DIR, exist_ok=True)
    out = out or os.path.join(BACKUP_DIR, time.strftime("flash-%Y%m%d-%H%M%S.bin"))
    tmp = out + ".verify"
    print("reading the whole flash twice (about 2-6 minutes)...")
    run(["read-flash", "0", str(FLASH_SIZE), out], port=port, chip=chip, baud=baud)
    run(["read-flash", "0", str(FLASH_SIZE), tmp], port=port, chip=chip, baud=baud)
    a, b = sha(out), sha(tmp)
    if a != b:
        sys.exit("the two reads differ (%s vs %s): bad cable or port, backup NOT trusted" % (a[:12], b[:12]))
    os.remove(tmp)
    with open(out + ".sha256", "w") as f:
        f.write("%s  %s\n" % (a, os.path.basename(out)))
    size = os.path.getsize(out)
    if size != FLASH_SIZE:
        sys.exit("backup is %d bytes, expected %d" % (size, FLASH_SIZE))
    with open(out, "rb") as f:
        data = f.read()
    kinds = slot_kinds(data, chip)
    import json
    with open(os.path.splitext(out)[0] + ".json", "w") as f:
        json.dump({"chip": chip, "mac": dev.mac, "sha256": a, "taken": time.strftime("%Y-%m-%dT%H:%M:%S"),
                   "slots": kinds, "pristine": "rahl" not in kinds}, f, indent=1)
    env, model = model_from_image(data)
    print("backup OK: %s (%s), sha256 %s, model %s, slots %s" % (out, size, a[:16], model, "/".join(kinds)))
    return out, env


def firmware_model(path):
    """The env a firmware image was built for, from its USB product name
    (None when it carries neither, e.g. the ESP32-C3 build)."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:1] != b"\xe9":
        sys.exit("%s is not an ESP32 app image (no 0xE9 magic byte)" % path)
    found = [env for tag, env in FW_MODEL.items() if tag in data]
    return found[0] if len(found) == 1 else None


def installed_model(data):
    """The env of a Raḥl build already in a flash dump (its USB product
    name), or None: the stock S3 image serves both models, so a unit that
    never ran Raḥl cannot be told apart."""
    found = [env for tag, env in FW_MODEL.items() if tag in data]
    return found[0] if len(found) == 1 else None


def do_install(dev, baud, env, backup, firmware=None, force=False):
    port, chip = dev.port, dev.chip
    os.makedirs(BACKUP_DIR, exist_ok=True)
    if firmware:
        if not os.path.exists(firmware):
            sys.exit("%s does not exist" % firmware)
        built_for = firmware_model(firmware)
        if env and built_for and env != built_for:
            sys.exit("REFUSING: %s was built for %s, not %s" % (firmware, built_for, env))
        env = env or built_for
    if not backup:
        # A corrupt backup is not the same as none: a fresh dump taken now
        # could already hold Rahl, and the pre-install state would be gone.
        bad = corrupt_backups(dev)
        if bad:
            sys.exit("the backup of this unit is damaged (%s); move it away or name a good one with --backup before installing"
                     % ", ".join(bad))
        backup, detected = do_backup(dev, baud)
        with open(backup, "rb") as f:
            installed = installed_model(f.read())
    else:
        with open(backup, "rb") as f:
            data = f.read()
        detected, _ = model_from_image(data)
        installed = installed_model(data)
    env = env or detected or installed
    if env and installed and env != installed:
        msg = "this unit runs the %s build of Raḥl, but %s was asked for" % (installed, env)
        if not force:
            sys.exit("REFUSING: " + msg + " (--force if the earlier install was the wrong one)")
        print("WARNING:", msg)
    if not env:
        sys.exit("the model cannot be told from the flash: pass --env x4pro (touch + light) or --env x4c (buttons only)")
    if (env in ("x4pro", "x4c")) != (chip == "esp32s3"):
        sys.exit("env %s does not match chip %s" % (env, chip))
    fw = firmware or os.path.join(REPO, "firmware", ".pio", "build", env, "firmware.bin")
    if not os.path.exists(fw):
        sys.exit("%s missing: run `pio run -e %s` in firmware/ first, or pass --firmware FILE" % (fw, env))
    with open(backup, "rb") as f:
        data = f.read()
    # Keep the stock firmware where it is: install into the other slot and
    # point the selector there. The stock slot is identified by its image,
    # not by the boot selector: a backup taken after an earlier install has
    # the selector on Rahl's slot, and "the other one" would then be stock.
    kinds = slot_kinds(data, chip)
    stock_slots = [i for i, k in enumerate(kinds) if k == "stock"]
    if len(stock_slots) != 1:
        sys.exit("cannot tell which slot holds the stock firmware (app0: %s, app1: %s); refusing to write. "
                 "Use --backup with a dump taken before any install." % (kinds[0], kinds[1]))
    stock = stock_slots[0]
    slot = 1 - stock
    if kinds[slot] == "unknown":
        sys.exit("slot app%d holds an image that is neither stock nor Rahl; refusing to overwrite it" % slot)
    if kinds[slot] == "rahl":
        print("note: slot app%d holds an earlier Rahl; it will be replaced" % slot)
    off, length = SLOTS[chip][slot]
    size = os.path.getsize(fw)
    if size > length:
        sys.exit("%s is %d bytes, larger than app%d (%d)" % (os.path.basename(fw), size, slot, length))
    otadata = os.path.join(BACKUP_DIR, "otadata-app%d.bin" % slot)
    with open(otadata, "wb") as f:
        f.write(otadata_image(slot))
    print("installing %s (%d KB) into app%d at %s, boot selector -> app%d (stock stays in app%d); backup at %s"
          % (env, size // 1024, slot, hex(off), slot, stock, backup))
    run(["write-flash", "--flash-mode", "dio", "--flash-size", "16MB",
         hex(OTADATA_OFF), otadata, hex(off), fw], port=port, chip=chip, baud=baud)
    print("done. The device restarts into Rahl. Restore with: flash.py restore")


def do_restore(dev, baud, backup, full):
    port, chip = dev.port, dev.chip
    if not backup:
        sys.exit("no pre-install backup from this unit (MAC %s) under %s; name one with --backup" % (dev.mac, BACKUP_DIR))
    with open(backup, "rb") as f:
        data = f.read()
    if len(data) != FLASH_SIZE:
        sys.exit("backup has the wrong size")
    kinds = slot_kinds(data, chip)
    if "rahl" in kinds:
        sys.exit("REFUSING: this backup already holds Rahl (app0: %s, app1: %s); restoring it would not bring stock "
                 "back. Name a pre-install dump with --backup." % (kinds[0], kinds[1]))
    os.makedirs(BACKUP_DIR, exist_ok=True)
    print("restoring from", backup)
    # `keep` so esptool writes the dump byte for byte: with explicit
    # flash-mode/size options it would rewrite the bootloader header at 0x0.
    if full:
        run(["write-flash", "--flash-mode", "keep", "--flash-size", "keep", "0x0", backup], port=port, chip=chip, baud=baud)
        return
    # The selector alone brings stock back when Rahl went into the other
    # slot; both app slots are rewritten too, so the flash matches the backup.
    parts = []
    regions = [(OTADATA_OFF, OTADATA_LEN, "otadata")]
    for i, (off, length) in enumerate(SLOTS[chip]):
        regions.append((off, length, "app%d" % i))
    for off, length, name in regions:
        p = os.path.join(BACKUP_DIR, "restore-%s.bin" % name)
        with open(p, "wb") as f:
            f.write(data[off:off + length])
        parts += [hex(off), p]
    run(["write-flash", "--flash-mode", "keep", "--flash-size", "keep"] + parts, port=port, chip=chip, baud=baud)
    print("stock boot selector and app slots are back; the device restarts into the stock firmware")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("cmd", choices=["info", "backup", "install", "restore", "monitor"])
    ap.add_argument("--port")
    ap.add_argument("--env", choices=["x4pro", "x4c", "x4"])
    ap.add_argument("--backup", help="backup file to use (default: the newest of this unit in %s)" % BACKUP_DIR)
    ap.add_argument("--firmware", help="install: this firmware image (e.g. from a GitHub release) instead of the PlatformIO build")
    ap.add_argument("--baud", type=int, default=921600)
    ap.add_argument("--full", action="store_true", help="restore: write the entire backup")
    ap.add_argument("--force", action="store_true",
                    help="go on when the security check objects or --backup is from another unit")
    a = ap.parse_args()

    if a.cmd == "monitor":
        port = a.port or detect(None).port
        os.execvp(sys.executable, [sys.executable, "-m", "serial.tools.miniterm", port, "115200"])

    dev = detect(a.port)
    problems = security_ok(dev.sec_out)
    print("chip %s on %s, MAC %s" % (dev.chip_name, dev.port, dev.mac))
    if a.backup and a.cmd != "backup":  # for `backup` it names the file to write
        check_backup(a.backup, dev, a.force)
    # restore wants the dump from before any install; install can work from
    # any dump of this unit (it tells the slots apart by their contents).
    backup = a.backup or latest_backup(dev, pristine=(a.cmd == "restore"))
    if a.cmd == "info":
        if backup:
            with open(backup, "rb") as f:
                data = f.read()
            print("newest backup of this unit %s: model %s, slots %s" % (backup, model_from_image(data)[1],
                                                                        "/".join(slot_kinds(data, dev.chip))))
        else:
            print("no backup of this unit yet (install takes one first)")
        for p in problems:
            print("WARNING:", p)
        if not problems:
            print("security: unlocked (no secure boot, no flash encryption)")
        return
    if problems and not a.force:
        for p in problems:
            print("REFUSING:", p)
        sys.exit("this unit is locked; see docs/x4.md (CrossPoint's unlock notes) before anything else")

    if a.cmd == "backup":
        do_backup(dev, a.baud, a.backup)
    elif a.cmd == "install":
        do_install(dev, a.baud, a.env, backup, a.firmware, a.force)
    elif a.cmd == "restore":
        do_restore(dev, a.baud, backup, a.full)


if __name__ == "__main__":
    main()
