#!/usr/bin/env python3
"""Summarise a reader's log (X4: midad/midad.log on the card; Kobo:
.adds/midad/midad.log), written with or without the developer log
(devlog=1 in midad.cfg; docs/x4.md and docs/kobo.md, "Developer log").

    python3 tools/devlog.py [midad.1.log] midad.log   (oldest first)
    python3 tools/devlog.py midad.log --slowest 10 --context 5

Sections: boots and crashes, wake-to-page times, page-turn latencies (median,
90th percentile, the slowest with the lines before them), stalls and slow
steps, renders (how many came prefetched), vitals (battery, heap), sleeps
and what they cost, the network steps, and lines the log lost. Lines that
match nothing are left alone; a log without the developer log still gives
boots, renders, sleeps and network.
"""
import argparse
import re
import statistics
import sys

# "10-31 14:32:05.123 " (developer log) then the uptime: X4 "    12.345 ",
# Kobo "[   12.345] ".
LINE = re.compile(r"^(?:(\d\d-\d\d \d\d:\d\d:\d\d\.\d{3}) )?\[?\s*(\d+\.\d{3})\]? (.*)$")

PATTERNS = {
    "boot_x4": re.compile(r"^midad (\S+) \(build (\d+)\) on (.*?), (\S+), wake: (.*?)(?:, heap|$)"),
    "boot_kobo": re.compile(r"^midad start, base"),
    "kobo_version": re.compile(r"^midad (\S+) build (\d+)"),
    "crash": re.compile(r"^crash(?: dump| backtrace)?: (.*)"),
    "watchdog": re.compile(r"^watchdog: main thread (.*)"),
    "rust_panic": re.compile(r"^panicked at|^MIDAD STOPPED|^fatal: "),
    "timeline": re.compile(r"^boot timeline \(ms since the app started\): (.*)"),
    "first_frame": re.compile(r"^page (\d+) first frame ([\d.]+) ms"),
    "wake_frame": re.compile(r"^wake frame: page up in (\d+) ms"),
    "latency_x4": re.compile(r"^latency: (\S+) -> page (\d+) on the panel (\d+) ms after the input \(lock wait (\d+), events (\d+), redraw (\d+): render (\d+), panel (\d+)\)"),
    "latency_kobo": re.compile(r"^latency: ([\d.]+) ms from the input to the panel update \(events ([\d.]+), render ([\d.]+), blit ([\d.]+), refresh ([\d.]+)\)"),
    "stall": re.compile(r"^stall: (.*) took (\d+) ms"),
    "slow": re.compile(r"^watchdog: slow: (.*)"),
    # "(prefetched)": the frame was kept; "(prefetch finished)": the turn
    # finished one the prefetch had half made.
    "render_x4": re.compile(r"^page (\d+) \S+ render (\d+) ms(?: \((prefetched|prefetch finished)\))?"),
    "render_kobo": re.compile(r"^page (\d+) \S+ render ([\d.]+) ms(?: \((prefetched|prefetch finished)\))? blit"),
    "refresh": re.compile(r"^refresh (full|fast)( gray)? (\d+) ms \(render (\d+) ms\)"),
    "vitals": re.compile(r"^vitals \((\w+)\): (.*)"),
    "battery": re.compile(r"battery (\d+)% (\d+) mV"),
    "heap": re.compile(r"heap (\d+) KiB free \(min (\d+), largest (\d+)\)"),
    "slept_x4": re.compile(r"^slept (\d+)h(\d+)m(?:, battery (\d+)% -> (\d+)%)?"),
    "slept_kobo": re.compile(r"^slept (\d+) s: battery (\S+) -> (\S+)"),
    "sleep": re.compile(r"^sleep \((.*?)\), page (\d+)|^(.*): sleeping$"),
    "upkeep": re.compile(r"^upkeep: (done|stopped) after ([\d.]+) (ms|s)"),
    "drift": re.compile(r"^clock: moved by ([+-]\d+) (s|ms) against the RTC"),
    "wifi_on": re.compile(r"^wifi: joined (.*?)(?: in (\d+) ms)?(?:,|$)"),
    "wifi_off": re.compile(r"^wifi: off after (\d+) s on"),
    "failed": re.compile(r"^request failed: (.*)|^(\w+) failed: (.*)"),
    "request": re.compile(r"^(Scan|Join|SyncTime|CheckUpdate|Install): ([\d.]+) s$"),
    "https": re.compile(r"^https (\S+): (-?\d+) after (\d+) ms"),
    "lost": re.compile(r"^\(log buffer overflowed (\d+) time"),
    "minute_wakes": re.compile(r"^clock: (\d+) minute wakes since the face went up, (\d+) without an RTC reading(?:, awake (\d+) ms each on average, (\d+) at most)?"),
}


def parse(paths):
    lines = []
    for path in paths:
        with open(path, encoding="utf-8", errors="replace") as f:
            for raw in f:
                raw = raw.rstrip("\n")
                m = LINE.match(raw)
                if m:
                    lines.append((m.group(1) or "", float(m.group(2)), m.group(3)))
                else:
                    lines.append(("", -1.0, raw))
    return lines


def when(line):
    """The best clock this line has: the wall clock, else the uptime."""
    stamp, up, _ = line
    return stamp if stamp else ("%.3f s" % up if up >= 0 else "?")


def pct(values, p):
    if not values:
        return 0
    s = sorted(values)
    return s[min(len(s) - 1, int(round(p / 100 * (len(s) - 1))))]


def fmt_ms(v):
    return "%d ms" % v if v < 10000 else "%.1f s" % (v / 1000)


def section(title):
    print()
    print(title)
    print("-" * len(title))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("logs", nargs="+", help="midad.log (oldest first when several: midad.1.log midad.log)")
    ap.add_argument("--slowest", type=int, default=5, help="how many slow turns to show (default 5)")
    ap.add_argument("--context", type=int, default=3, help="lines before each slow turn (default 3)")
    args = ap.parse_args()
    lines = parse(args.logs)
    P = PATTERNS

    boots, crashes, timelines, latencies, stalls, renders = [], [], [], [], [], []
    vitals, sleeps, net, lost, minute_wakes = [], [], [], [], []
    sleep_asks = 0
    for i, (stamp, up, msg) in enumerate(lines):
        line = lines[i]
        if (m := P["boot_x4"].match(msg)):
            boots.append((line, "build %s on %s (%s), wake: %s" % (m.group(2), m.group(3), m.group(4), m.group(5))))
        elif P["boot_kobo"].match(msg):
            boots.append((line, "kobo start"))
        elif (m := P["kobo_version"].match(msg)) and boots and boots[-1][1] == "kobo start":
            boots[-1] = (boots[-1][0], "kobo build %s" % m.group(2))
        if P["crash"].match(msg) or P["watchdog"].match(msg) or P["rust_panic"].search(msg):
            crashes.append(line)
        if (m := P["timeline"].match(msg)):
            timelines.append((line, m.group(1)))
        elif (m := P["first_frame"].match(msg)):
            timelines.append((line, "first frame %s ms (page %s)" % (m.group(2), m.group(1))))
        if (m := P["latency_x4"].match(msg)):
            latencies.append((i, int(m.group(3)), "%s -> page %s: lock wait %s, events %s, render %s, panel %s" % (m.group(1), m.group(2), m.group(4), m.group(5), m.group(7), m.group(8))))
        elif (m := P["latency_kobo"].match(msg)):
            latencies.append((i, float(m.group(1)), "events %s, render %s, blit %s, refresh %s" % m.groups()[1:]))
        if (m := P["stall"].match(msg)):
            stalls.append((line, m.group(1), int(m.group(2))))
        elif (m := P["slow"].match(msg)):
            stalls.append((line, m.group(1), None))
        if (m := P["render_x4"].match(msg)) or (m := P["render_kobo"].match(msg)):
            renders.append((float(m.group(2)), m.group(3) or ""))
        if (m := P["vitals"].match(msg)):
            b = P["battery"].search(m.group(2))
            h = P["heap"].search(m.group(2))
            vitals.append((line, m.group(1), b and (int(b.group(1)), int(b.group(2))), h and (int(h.group(1)), int(h.group(2)), int(h.group(3)))))
        if (m := P["slept_x4"].match(msg)):
            hours = int(m.group(1)) + int(m.group(2)) / 60
            sleeps.append((line, hours, m.group(3), m.group(4)))
        elif (m := P["slept_kobo"].match(msg)):
            sleeps.append((line, int(m.group(1)) / 3600, m.group(2).rstrip("%"), m.group(3).rstrip("%")))
        if P["sleep"].match(msg):
            sleep_asks += 1
        for key in ("upkeep", "drift", "wifi_on", "wifi_off", "failed", "https", "request"):
            if P[key].match(msg):
                net.append(line)
                break
        if (m := P["lost"].match(msg)):
            lost.append((line, int(m.group(1))))
        if (m := P["minute_wakes"].match(msg)):
            minute_wakes.append((line, m.groups()))

    first = next((l for l in lines if l[0]), None)
    last = next((l for l in reversed(lines) if l[0]), None)
    print("%d lines%s" % (len(lines), (", %s to %s" % (first[0], last[0])) if first and last else " (no wall-clock stamps: the developer log was off, or the clock unknown)"))

    section("Boots and crashes: %d boots, %d crash lines, %d sleeps asked" % (len(boots), len(crashes), sleep_asks))
    for line, what in boots[-20:]:
        print("  %-22s %s" % (when(line), what))
    if len(boots) > 20:
        print("  (%d earlier boots not shown)" % (len(boots) - 20))
    for line in crashes:
        print("  %-22s %s" % (when(line), line[2]))
    for line, g in minute_wakes:
        extra = (", awake %s ms on average, %s at most" % (g[2], g[3])) if g[2] else ""
        print("  %-22s %s minute wakes for the clock, %s without the RTC%s" % (when(line), g[0], g[1], extra))

    section("Wake to page: %d boots timed" % len(timelines))
    for line, what in timelines[-15:]:
        print("  %-22s %s" % (when(line), what))

    section("Page turns: %d timed input-to-panel" % len(latencies))
    if latencies:
        vals = [v for _, v, _ in latencies]
        print("  median %s, 90th percentile %s, worst %s" % (fmt_ms(statistics.median(vals)), fmt_ms(pct(vals, 90)), fmt_ms(max(vals))))
        for i, v, what in sorted(latencies, key=lambda t: -t[1])[: args.slowest]:
            print("  %s at %s: %s" % (fmt_ms(v), when(lines[i]), what))
            for j in range(max(0, i - args.context), i):
                print("      | %s" % lines[j][2])
    if renders:
        pre = sum(1 for _, k in renders if k == "prefetched")
        done = [t for t, k in renders if k == "prefetch finished"]
        cold = [t for t, k in renders if not k]
        print("  renders: %d, %d of them prefetched (%.0f%%)%s%s" % (
            len(renders), pre, 100 * pre / len(renders),
            (", %d finished a half-made prefetch (median %s)" % (len(done), fmt_ms(statistics.median(done)))) if done else "",
            (", cold render median %s, worst %s" % (fmt_ms(statistics.median(cold)), fmt_ms(max(cold)))) if cold else ""))

    section("Stalls and slow steps: %d" % len(stalls))
    by_step = {}
    for line, step, ms in stalls:
        by_step.setdefault(step, []).append((line, ms))
    for step, items in sorted(by_step.items(), key=lambda kv: -len(kv[1])):
        timed = [ms for _, ms in items if ms is not None]
        worst = max(((ms, l) for l, ms in items if ms is not None), default=None)
        print("  %-40s %3d time(s)%s" % (step, len(items), (", worst %s at %s" % (fmt_ms(worst[0]), when(worst[1]))) if worst else ""))

    section("Vitals: %d lines" % len(vitals))
    bats = [(l, b) for l, _, b, _ in vitals if b]
    if bats:
        (l0, b0), (l1, b1) = bats[0], bats[-1]
        print("  battery %d%% (%d mV) at %s -> %d%% (%d mV) at %s" % (b0[0], b0[1], when(l0), b1[0], b1[1], when(l1)))
    heaps = [(l, h) for l, _, _, h in vitals if h]
    if heaps:
        lowest = min(heaps, key=lambda t: t[1][1])
        print("  heap: lowest ever %d KiB free (at %s), smallest largest-block %d KiB" % (lowest[1][1], when(lowest[0]), min(h[2] for _, h in heaps)))
    for line, kind, b, h in vitals[-5:]:
        print("  %-22s %s" % (when(line), line[2]))

    section("Sleeps: %d with a length" % len(sleeps))
    for line, hours, b0, b1 in sleeps[-15:]:
        drain = ""
        if b0 not in (None, "?") and b1 not in (None, "?") and hours > 0.05:
            drain = ", %.1f%% per hour" % ((int(b0) - int(b1)) / hours)
        print("  %-22s %.1f h, battery %s%% -> %s%%%s" % (when(line), hours, b0 or "?", b1 or "?", drain))

    section("Network: %d lines" % len(net))
    for line in net[-30:]:
        print("  %-22s %s" % (when(line), line[2]))

    if lost:
        section("Lines lost (the buffer overflowed between flushes)")
        for line, n in lost:
            print("  %-22s %d time(s)" % (when(line), n))
    return 0


if __name__ == "__main__":
    sys.exit(main())
