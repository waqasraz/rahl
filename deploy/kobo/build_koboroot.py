#!/usr/bin/env python3
"""Build the Kobo install packages.

    python deploy/kobo/build_koboroot.py [--bin PATH] [--rcs PATH] [--out DIR]
                                        [--official kobo-update-3.19.5761.zip]

Writes to --out (default out/kobo):

  KoboRoot.tgz          install: the static `midad` binary, the launcher and a
                        patched /etc/init.d/rcS that runs the launcher
                        instead of the stock reader. For a device already on
                        the firmware the rcS came from (--rcs).
  update-KoboRoot.tgz   over-the-air update: the binary and the launcher
                        only. Every Kobo model takes the same one, so it must
                        never carry an rcS: each firmware has its own, and a
                        Mini's on a Glo HD would stop it from booting.
  restore-KoboRoot.tgz  the stock rcS only (back to the stock reader).
  full/                 with --official: the whole official 3.19.5761 update
                        (its KoboRoot.tgz with Midād's files appended, plus
                        its manifest and `upgrade/` kernel folder) for a
                        device on any older firmware, e.g. after a factory
                        reset. Copy the folder's contents into `.kobo/`.

Either package is applied by the device at boot: rcS extracts `.kobo/
KoboRoot.tgz` over `/`, runs the kernel upgrade if `upgrade/` is present,
and reboots. The stock reader triggers that reboot itself when the USB
cable is pulled with the file in place.
"""
import argparse
import hashlib
import io
import os
import shutil
import sys
import tarfile
import time
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
NICKEL_LINE = "/usr/local/Kobo/nickel -platform kobo -skipFontLoad &"
LAUNCH_LINE = "/usr/local/midad/start.sh &"


def tarinfo(name, mode, size=0, kind=tarfile.REGTYPE):
    """A root-owned tar header for `name`, stamped now."""
    info = tarfile.TarInfo(name)
    info.type = kind
    info.size = size
    info.mode = mode
    info.uid = info.gid = 0
    info.uname = info.gname = "root"
    info.mtime = int(time.time())
    return info


def add_entries(tar, entries, dirs):
    """Append (name, bytes, mode) entries, creating parent directories once."""
    for name, data, mode in entries:
        parts = name.split("/")[:-1]
        for i in range(1, len(parts) + 1):
            d = "/".join(parts[:i])
            if d and d not in dirs:
                dirs.add(d)
                tar.addfile(tarinfo("./" + d, 0o755, kind=tarfile.DIRTYPE))
        tar.addfile(tarinfo("./" + name, mode, len(data)), io.BytesIO(data))


def write_tgz(path, entries):
    """Write `entries` (name, bytes, mode) as a gzipped tar at `path`."""
    with open(path, "wb") as f, tarfile.open(fileobj=f, mode="w:gz") as tar:
        add_entries(tar, entries, set())


def write_full(path, official_tgz, entries):
    """Official KoboRoot.tgz members first, then ours (later entries win)."""
    dirs = set()
    with open(path, "wb") as f, tarfile.open(fileobj=f, mode="w:gz") as out, tarfile.open(official_tgz, "r|gz") as src:
        for m in src:
            if m.isdir():
                dirs.add(m.name.lstrip("./").rstrip("/"))
            out.addfile(m, src.extractfile(m) if m.isfile() else None)
        add_entries(out, entries, dirs)


def list_files(path):
    """The regular files a tarball holds."""
    with tarfile.open(path) as t:
        return [m.name for m in t.getmembers() if m.isfile()]


def main():
    """Build the install, update and restore packages (and the full one with
    --official) from the binary, the launcher and the stock rcS."""
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default=os.path.join(ROOT, "target", "armv7-unknown-linux-musleabihf", "kiosk", "midad"))
    ap.add_argument("--rcs", default=os.path.join(HERE, "rcS.3.19.5761"), help="stock rcS from the firmware package")
    ap.add_argument("--out", default=os.path.join(ROOT, "out", "kobo"))
    ap.add_argument("--official", help="official kobo-update-3.19.5761.zip: also build the full package")
    a = ap.parse_args()

    with open(a.bin, "rb") as f:
        binary = f.read()
    if binary[:4] != b"\x7fELF" or binary[18] != 0x28:
        sys.exit(f"{a.bin} is not an ARM ELF binary")
    with open(a.rcs, "rb") as f:
        rcs_stock = f.read().replace(b"\r\n", b"\n")
    if rcs_stock.count(NICKEL_LINE.encode()) != 1:
        sys.exit("stock rcS does not contain exactly one nickel launch line; refusing to patch")
    rcs_patched = rcs_stock.replace(NICKEL_LINE.encode(), LAUNCH_LINE.encode())
    with open(os.path.join(HERE, "start.sh"), "rb") as f:
        start = f.read().replace(b"\r\n", b"\n")

    program_entries = [
        ("usr/local/midad/midad", binary, 0o755),
        ("usr/local/midad/start.sh", start, 0o755),
    ]
    midad_entries = program_entries + [
        ("etc/init.d/rcS", rcs_patched, 0o755),
        ("etc/init.d/rcS.stock", rcs_stock, 0o755),
    ]

    os.makedirs(a.out, exist_ok=True)
    install = os.path.join(a.out, "KoboRoot.tgz")
    write_tgz(install, midad_entries)
    update = os.path.join(a.out, "update-KoboRoot.tgz")
    write_tgz(update, program_entries)
    restore = os.path.join(a.out, "restore-KoboRoot.tgz")
    write_tgz(restore, [("etc/init.d/rcS", rcs_stock, 0o755)])
    for p in (install, update, restore):
        print(f"{p}: {os.path.getsize(p)} bytes, {list_files(p)}")

    if a.official:
        full = os.path.join(a.out, "full")
        shutil.rmtree(full, ignore_errors=True)
        os.makedirs(full)
        with zipfile.ZipFile(a.official) as z:
            names = z.namelist()
            if "KoboRoot.tgz" not in names:
                sys.exit(f"{a.official} has no KoboRoot.tgz")
            official_tgz = os.path.join(a.out, "official-KoboRoot.tgz")
            with z.open("KoboRoot.tgz") as src, open(official_tgz, "wb") as dst:
                shutil.copyfileobj(src, dst)
            # The official rcS must be the one we patched, or the launch line
            # would not be where we expect it on the device.
            with tarfile.open(official_tgz) as t:
                official_rcs = t.extractfile("./etc/init.d/rcS").read()
            if hashlib.md5(official_rcs).hexdigest() != hashlib.md5(rcs_stock).hexdigest():
                sys.exit("--rcs does not match the rcS inside the official package")
            for n in names:
                if n == "KoboRoot.tgz" or n.endswith("/"):
                    continue
                dest = os.path.join(full, *n.split("/"))
                root = os.path.abspath(full)
                if os.path.commonpath([root, os.path.abspath(dest)]) != root:
                    sys.exit(f"{a.official} member escapes the output directory: {n}")
                os.makedirs(os.path.dirname(dest), exist_ok=True)
                with z.open(n) as src, open(dest, "wb") as dst:
                    shutil.copyfileobj(src, dst)
        combined = os.path.join(full, "KoboRoot.tgz")
        write_full(combined, official_tgz, midad_entries)
        os.remove(official_tgz)
        files = list_files(combined)
        ours = [n for n in files if "midad" in n or n.endswith("rcS") or n.endswith("rcS.stock")]
        print(f"{combined}: {os.path.getsize(combined)} bytes, {len(files)} files, including {ours}")
        for dirpath, _, fnames in os.walk(full):
            for fn in fnames:
                p = os.path.join(dirpath, fn)
                if p != combined:
                    print(f"  {os.path.relpath(p, full)}: {os.path.getsize(p)} bytes")


if __name__ == "__main__":
    main()
