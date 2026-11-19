#!/bin/sh
# Raḥl kiosk launcher. The patched /etc/init.d/rcS starts this instead of
# the stock reader (nickel). Whatever happens to rahl, the stock reader is
# the fallback, so a crash or a USB hand-off never leaves a blank device.
#
# Escape hatches (files on the USB-visible partition):
#   .adds/rahl/disabled   boot straight into the stock reader
#   .adds/rahl/probe      run the panel/touch diagnostic once, log to rahl.log
BASE=/mnt/onboard/.adds/rahl
BIN=/usr/local/rahl/rahl
LOG=$BASE/rahl.log
# rahl's watchdog thread writes the uptime here (tmpfs) every half second
# while its main thread looks healthy. When the main thread is stuck inside
# the kernel nothing in the process can end it, and this is how we know.
HB=/tmp/rahl.alive
HB_STALE_S=60
# A watchdog restart (exit 13) after a run shorter than this is "quick";
# three in a row mean the fault survives a restart, so reboot instead, and
# three such reboots mean it survives a reboot, so fall back to the stock
# reader where USB works.
QUICK_S=300

stock() {
	/usr/local/Kobo/hindenburg &
	# As firmware 4.x's rcS starts it (harmless on 3.19).
	export LIBC_FATAL_STDERR_=1
	exec /usr/local/Kobo/nickel -platform kobo -skipFontLoad
}

uptime_s() {
	cut -d' ' -f1 /proc/uptime | cut -d. -f1
}

# Show lines on the panel without waiting: the panel may be what is stuck.
panel() {
	"$BIN" message "$@" 2>/dev/null &
	sleep 2
}

# Run "$@" for at most $1 seconds, then move on. A sync or unmount that
# stalls on a stuck card must not keep the next reboot step from running;
# a `wait` would block on such a child, so completion is a marker in tmpfs,
# one per call, so a command finishing late cannot end a later call's wait.
BOUNDED_N=0
bounded() {
	T=$1
	shift
	BOUNDED_N=$((BOUNDED_N + 1))
	M=/tmp/rahl.done.$$.$BOUNDED_N
	rm -f "$M"
	( "$@" 2>/dev/null; touch "$M" ) &
	while [ "$T" -gt 0 ] && [ ! -e "$M" ]; do
		sleep 1
		T=$((T - 1))
	done
	rm -f "$M"
}

# Reboot in steps. A plain `reboot` goes through init, which kills this
# script before it does anything, so no fallback can follow it; and on this
# kernel the device has sat black with the LED on until the switch was held.
# Each step is logged while the card is mounted and shown on the panel: the
# panel keeps its last message through a kernel hang, so it names the step.
# $1 = clean (unmount the card first) or forced (the card may be the hang).
reboot_device() {
	if [ "$1" = clean ]; then
		echo "launcher: reboot step 1: sync and unmount" >> "$LOG"
		bounded 15 sync
		sleep 2
		panel "REBOOT" "STEP 1: UNMOUNT"
		bounded 10 umount /mnt/onboard
		bounded 5 umount -l /mnt/onboard
	fi
	panel "REBOOT" "STEP 2: RESET" "IF STUCK: HOLD THE SWITCH"
	reboot -f
	sleep 15
	panel "REBOOT" "STEP 2 FAILED" "STEP 3: SYSRQ RESET"
	echo b > /proc/sysrq-trigger 2>/dev/null
	sleep 10
	panel "REBOOT" "STEP 3 FAILED" "STEP 4: POWER OFF" "SLIDE THE SWITCH TO START"
	poweroff -f
	sleep 30
	panel "REBOOT" "ALL STEPS FAILED" "HOLD THE POWER SWITCH"
	while :; do
		sleep 3600
	done
}

# The project was called Midad: carry an older install's folder (pack,
# settings, bookmarks, progress) into the new one, entry by entry, so a
# .adds/rahl made by copying the pack first still gets the rest. What
# .adds/rahl already holds wins; .adds/midad goes once it is empty.
OLD=/mnt/onboard/.adds/midad
if [ -d "$OLD" ]; then
	mkdir -p "$BASE"
	for f in "$OLD"/* "$OLD"/.[!.]*; do
		[ -e "$f" ] || continue
		n=${f##*/}
		case $n in
		midad.cfg) n=rahl.cfg ;;
		midad.log) n=rahl.log ;;
		midad.1.log) n=rahl.1.log ;;
		esac
		[ -e "$BASE/$n" ] || mv "$f" "$BASE/$n"
	done
	rmdir "$OLD" 2>/dev/null
fi
rm -rf /usr/local/midad
[ -e "$BASE/disabled" ] && stock
[ -x "$BIN" ] || stock
mkdir -p "$BASE"
# A held-back pack index (used to push an update through the stock reader
# when the installed reader cannot reboot) is put back here.
if [ -e "$BASE/quran/pack.idx.hold" ] && [ ! -e "$BASE/quran/pack.idx" ]; then
	mv "$BASE/quran/pack.idx.hold" "$BASE/quran/pack.idx"
	sync
fi

# Safety net for a fresh install: rahl writes $BASE/ok once the panel has
# refreshed and a touch has arrived. Until then, every third boot goes to the
# stock reader so USB access is always reachable for fixing the config.
if [ ! -e "$BASE/ok" ]; then
	N=$(cat "$BASE/attempts" 2>/dev/null)
	case "$N" in ''|*[!0-9]*) N=0;; esac
	N=$((N + 1))
	if [ "$N" -gt 2 ]; then
		echo "unconfirmed boots: $N, starting the stock reader this time" >> "$LOG"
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

# Watch the heartbeat while the reader runs. Two stale readings in a row
# (10 s apart) are required: right after a resume the first reading can
# predate the watchdog thread's next tick. The log line and the sync are
# backgrounded because a card that is stuck would hold them for ever.
monitor() {
	START=$(uptime_s)
	STALE=0
	while :; do
		sleep 5
		NOW=$(uptime_s)
		LAST=$(cut -d. -f1 "$HB" 2>/dev/null)
		case "$LAST" in ''|*[!0-9]*) LAST=$START;; esac
		if [ $((NOW - LAST)) -ge "$HB_STALE_S" ]; then
			STALE=$((STALE + 1))
		else
			STALE=0
		fi
		if [ "$STALE" -ge 2 ]; then
			(echo "launcher: no heartbeat from rahl for $((NOW - LAST)) s: rebooting" >> "$LOG"; sync) &
			sleep 3
			reboot_device forced
		fi
	done
}

# Exit codes: 11 = restart requested (after a USB storage session), 13 = the
# watchdog restarted the reader, 12 = reboot the device (an update was
# dropped; done here, after the reader has released the panel and input
# devices); anything else falls back to the stock reader.
QUICK=0
while :; do
	rm -f "$HB"
	T0=$(uptime_s)
	"$BIN" --base "$BASE" 2>/dev/null &
	PID=$!
	monitor &
	MON=$!
	wait "$PID"
	RC=$?
	kill "$MON" 2>/dev/null
	T1=$(uptime_s)
	RAN=$((T1 - T0))
	echo "rahl exited with $RC after $RAN s" >> "$LOG"
	if [ "$RAN" -ge "$QUICK_S" ]; then
		rm -f "$BASE/wd_reboots"
	fi
	if [ "$RC" = 13 ] && [ "$RAN" -lt "$QUICK_S" ]; then
		QUICK=$((QUICK + 1))
	else
		QUICK=0
	fi
	if [ "$QUICK" -ge 3 ]; then
		N=$(cat "$BASE/wd_reboots" 2>/dev/null)
		case "$N" in ''|*[!0-9]*) N=0;; esac
		N=$((N + 1))
		if [ "$N" -ge 3 ]; then
			echo "three quick watchdog restarts after each of $N boots: starting the stock reader" >> "$LOG"
			rm -f "$BASE/wd_reboots"
			break
		fi
		echo "$N" > "$BASE/wd_reboots"
		echo "three quick watchdog restarts in a row: rebooting ($N)" >> "$LOG"
		RC=12
	fi
	if [ "$RC" = 12 ]; then
		reboot_device clean
	fi
	[ "$RC" = 11 ] || [ "$RC" = 13 ] || break
done
sync
stock
