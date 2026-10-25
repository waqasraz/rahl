#!/bin/sh
# Midād kiosk launcher. The patched /etc/init.d/rcS starts this instead of
# the stock reader (nickel). Whatever happens to midad, the stock reader is
# the fallback, so a crash or a USB hand-off never leaves a blank device.
#
# Escape hatches (files on the USB-visible partition):
#   .adds/midad/disabled   boot straight into the stock reader
#   .adds/midad/probe      run the panel/touch diagnostic once, log to midad.log
BASE=/mnt/onboard/.adds/midad
BIN=/usr/local/midad/midad

stock() {
	/usr/local/Kobo/hindenburg &
	exec /usr/local/Kobo/nickel -platform kobo -skipFontLoad
}

[ -e "$BASE/disabled" ] && stock
[ -x "$BIN" ] || stock
mkdir -p "$BASE"
# A held-back pack index (used to push an update through the stock reader
# when the installed reader cannot reboot) is put back here.
if [ -e "$BASE/quran/pack.idx.hold" ] && [ ! -e "$BASE/quran/pack.idx" ]; then
	mv "$BASE/quran/pack.idx.hold" "$BASE/quran/pack.idx"
	sync
fi

# Safety net for a fresh install: midad writes $BASE/ok once the panel has
# refreshed and a touch has arrived. Until then, every third boot goes to the
# stock reader so USB access is always reachable for fixing the config.
if [ ! -e "$BASE/ok" ]; then
	N=$(cat "$BASE/attempts" 2>/dev/null)
	case "$N" in ''|*[!0-9]*) N=0;; esac
	N=$((N + 1))
	if [ "$N" -gt 2 ]; then
		echo "unconfirmed boots: $N, starting the stock reader this time" >> "$BASE/midad.log"
		rm -f "$BASE/attempts"
		stock
	fi
	echo "$N" > "$BASE/attempts"
	sync
fi

# rcS launches the boot animation 0.4 s in; nickel normally kills it.
usleep 700000
killall on-animator.sh 2>/dev/null
killall pickel 2>/dev/null
# nickel's companion daemon has no business running without nickel.
killall hindenburg 2>/dev/null

if [ -e "$BASE/probe" ]; then
	rm -f "$BASE/probe"
	"$BIN" --base "$BASE" probe 2>/dev/null
fi

# 11 = restart requested (after a USB storage session), 12 = reboot the
# device (an update was dropped; done here, after the reader has released
# the panel and input devices, because rebooting from inside it hung the
# kernel); anything else falls back to the stock reader.
while :; do
	"$BIN" --base "$BASE" 2>/dev/null
	RC=$?
	echo "midad exited with $RC" >> "$BASE/midad.log"
	if [ "$RC" = 12 ]; then
		sync
		sleep 1
		reboot
		sleep 20
		echo "reboot did not happen in 20 s: forcing" >> "$BASE/midad.log"
		sync
		reboot -f
		sleep 30
	fi
	[ "$RC" = 11 ] || [ "$RC" = 12 ] || break
done
sync
stock
