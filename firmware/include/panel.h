// Shared between main.cpp and shim.cpp.
#pragma once

#include <stdint.h>

// Show up to three lines of text on the panel with a full refresh (the panic
// path and the firmware's own prompts).
void panel_message(const char* l1, const char* l2, const char* l3);

// The reader lock (main.cpp): every midad_* call on the reader, and every
// card access, holds it; the prefetch task renders on the other core.
void reader_lock();
void reader_unlock();
struct ReaderLock {
  ReaderLock() { reader_lock(); }
  ~ReaderLock() { reader_unlock(); }
  ReaderLock(const ReaderLock&) = delete;
  ReaderLock& operator=(const ReaderLock&) = delete;
};

// printf-style line to the serial console and /midad/midad.log.
void midad_logf(const char* fmt, ...) __attribute__((format(printf, 1, 2)));
// The same, only on a test device with the developer log on (devlog=1 in
// midad.cfg; see devlog.h): formatted only then.
void midad_devlogf(const char* fmt, ...) __attribute__((format(printf, 1, 2)));

// Once the card is up: log=0 writes nothing to the card; `dev` turns the
// developer log on (a bigger buffer, wall-clock stamps, a 1 MB file);
// a step longer than `stallMs` is reported as a stall.
void midad_log_setup(bool enabled, bool dev, uint32_t stallMs);
void midad_log_pause(bool paused);
void midad_log_flush(bool force);
// The rescue restart's last line (main.cpp rescueRestart): to the serial
// port at once, then into the log (and, with `toCard`, the card) only if
// the log is free within `waitMs`. Never blocks longer than that, so a task
// stuck holding the log cannot keep the restart from happening.
void midad_log_rescue(const char* line, bool toCard, uint32_t waitMs);
