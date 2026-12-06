#!/usr/bin/env python3
"""Drive a developer build of the X4 firmware over USB and read its panel
back (firmware env x4pro-dev / x4c-dev; docs/x4.md, "Developer USB").

    python3 tools/x4dev.py ping
    python3 tools/x4dev.py shot out/x4shots/page.png
    python3 tools/x4dev.py key next | key menu | key 7 ...
    python3 tools/x4dev.py tap 240 400 | dtap 240 400 | swipe -200 | scroll up
    python3 tools/x4dev.py time 86400          the clock a day ahead (0 = real)
    python3 tools/x4dev.py run demo.x4 --out out/x4shots

A `run` script has one command per line (# comments): the commands above,
`shot NAME [left|right]` (saved as OUT/NAME.png) and `wait SECONDS`.

Shots come out as the panel stands in portrait. A screen of the sideways
view (Settings -> Sideways) needs --turn left or right, as set there, to
stand upright (`shot NAME left` in a script); with --turn, `tap X Y` takes
the point on such an upright shot.

Shots are portrait PNGs of the planes on the panel. --look panel (default)
gives the grays the X4 Pro's panel shows (measured: light 81 %, dark 93 %
ink, as `quran_core::output::GrayLevels`), --look even spaces them evenly
(a softer picture than the panel's). Needs numpy and Pillow; no pyserial.
"""
import argparse
import base64
import binascii
import fcntl
import glob
import os
import select
import sys
import termios
import time
import tty
import zlib

LOOKS = {"panel": (255, 49, 18, 0), "even": (255, 170, 85, 0)}
ROT_NONE, ROT_CW, ROT_CCW = 0, 1, 2


class Port:
    def __init__(self, path, verbose=False):
        self.verbose = verbose
        self.fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        tty.setraw(self.fd)
        attrs = termios.tcgetattr(self.fd)
        attrs[2] &= ~termios.HUPCL  # closing must not drop DTR (a reset on some hosts)
        termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        # DTR and RTS both up: the ESP32-S3's USB-Serial/JTAG resets only on
        # RTS without DTR.
        try:
            fcntl.ioctl(self.fd, termios.TIOCMBIS, (termios.TIOCM_DTR | termios.TIOCM_RTS).to_bytes(4, sys.byteorder))
        except (AttributeError, OSError):
            pass
        termios.tcflush(self.fd, termios.TCIFLUSH)
        self.buf = b""

    def send(self, line):
        os.write(self.fd, line.encode() + b"\n")

    def line(self, timeout):
        """The next answer line ("@@..."), log lines passed by (shown with -v)."""
        end = time.time() + timeout
        while True:
            while b"\n" in self.buf:
                raw, self.buf = self.buf.split(b"\n", 1)
                text = raw.decode("utf-8", "replace").rstrip("\r")
                if text.startswith("@@"):
                    return text
                if self.verbose and text:
                    print("  log:", text, file=sys.stderr)
            left = end - time.time()
            if left <= 0:
                raise TimeoutError("no answer from the reader")
            r, _, _ = select.select([self.fd], [], [], left)
            if r:
                try:
                    self.buf += os.read(self.fd, 65536)
                except BlockingIOError:
                    pass

    def command(self, cmd, timeout=30):
        self.send(cmd)
        while True:
            ans = self.line(timeout)
            if ans.startswith("@@ok") or ans.startswith("@@err"):
                if ans.startswith("@@err"):
                    raise RuntimeError("the reader refused: %s (%s)" % (cmd, ans))
                return ans

    def shot(self, tries=3):
        for attempt in range(tries):
            self.send("shot")
            head = self.line(15)
            while not head.startswith("@@shot"):
                head = self.line(15)
            _, w, h, rot, gray, nbytes, crc = head.split()
            chunks = []
            while True:
                ln = self.line(15)
                if ln == "@@end":
                    break
                if ln.startswith("@@b "):
                    chunks.append(ln[4:])
            try:
                data = base64.b64decode("".join(chunks))
            except binascii.Error:  # a character lost on the way
                data = b""
            if len(data) == int(nbytes) and zlib.crc32(data) == int(crc, 16):
                return int(w), int(h), int(rot), gray == "1", data
            print("shot damaged in transit (%d of %s bytes); again" % (len(data), nbytes), file=sys.stderr)
        raise RuntimeError("no intact shot after %d tries" % tries)


def turn_tap(line, turn):
    """`tap X Y` / `dtap X Y` given on an upright sideways shot (800 x 480)
    into the portrait pixels the reader takes."""
    parts = line.split()
    if not turn or parts[0] not in ("tap", "dtap") or len(parts) != 3:
        return line
    x, y = int(parts[1]), int(parts[2])
    px, py = (479 - y, x) if turn == "left" else (y, 799 - x)
    return "%s %d %d" % (parts[0], px, py)


def find_port():
    ports = sorted(glob.glob("/dev/cu.usbmodem*") + glob.glob("/dev/ttyACM*"))
    if not ports:
        sys.exit("no reader on USB (no /dev/cu.usbmodem*): plug it in and wake it")
    return ports[0]


def to_image(w, h, rot, gray, data, look, turn=None):
    import numpy as np
    from PIL import Image

    n = w * h // 8

    def plane(i):
        return np.unpackbits(np.frombuffer(data[i * n:(i + 1) * n], np.uint8)).reshape(h, w).astype(bool)

    base = plane(0)
    tone = np.where(base, 0, 3).astype(np.uint8)  # 0 white .. 3 black
    if gray:
        lsb, msb = plane(1), plane(2)
        tone[msb & ~lsb] = 1
        tone[msb & lsb] = 2
    lum = np.array(LOOKS[look], np.uint8)[tone]
    if rot == ROT_CW:  # panel x = y, panel y = (h-1) - x
        lum = lum[::-1, :].T
    elif rot == ROT_CCW:  # panel x = (w-1) - y, panel y = x
        lum = lum[:, ::-1].T
    if turn == "left":  # the device turned counter-clockwise: its up is our right
        lum = np.rot90(lum, 1)
    elif turn == "right":
        lum = np.rot90(lum, -1)
    return Image.fromarray(np.ascontiguousarray(lum), "L")


def save_shot(port, path, look, turn=None):
    img = to_image(*port.shot(), look, turn)
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    img.save(path)
    print("saved", path, "%dx%d" % img.size)


def run_script(port, path, out, look, pause, turn=None):
    with open(path, encoding="utf-8") as f:
        lines = [ln.split("#", 1)[0].strip() for ln in f]
    for ln in lines:
        if not ln:
            continue
        word, _, rest = ln.partition(" ")
        if word == "shot":
            parts = rest.split()
            name = parts[0] if parts else "shot"
            save_shot(port, os.path.join(out, name + ".png"), look, parts[1] if len(parts) > 1 else turn)
        elif word == "wait":
            time.sleep(float(rest))
        else:
            print(">", ln)
            port.command(turn_tap(ln, turn), timeout=120)
            time.sleep(pause)  # the gray pass and the panel settle


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("cmd", nargs="+", help="ping | shot FILE | key K | tap X Y | dtap X Y | swipe DX | scroll up|down | "
                    "time SECONDS | redraw | drive | run SCRIPT")
    ap.add_argument("--port", help="serial port (default: the first /dev/cu.usbmodem*)")
    ap.add_argument("--out", default="out/x4shots", help="where `run` saves its shots")
    ap.add_argument("--look", choices=sorted(LOOKS), default="panel")
    ap.add_argument("--turn", choices=["left", "right"], help="a sideways-view screen: how the device is turned")
    ap.add_argument("--pause", type=float, default=0.3, help="seconds after each input in `run`")
    ap.add_argument("-v", "--verbose", action="store_true", help="show the reader's log lines")
    a = ap.parse_args()
    port = Port(a.port or find_port(), a.verbose)
    cmd = a.cmd
    if cmd[0] == "shot":
        save_shot(port, cmd[1] if len(cmd) > 1 else os.path.join(a.out, "shot.png"), a.look, a.turn)
    elif cmd[0] == "run":
        run_script(port, cmd[1], a.out, a.look, a.pause, a.turn)
    else:
        print(port.command(turn_tap(" ".join(cmd), a.turn), timeout=120))


if __name__ == "__main__":
    main()
