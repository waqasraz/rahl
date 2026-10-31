// Shared between main.cpp and shim.cpp.
#pragma once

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

void midad_log_setup(bool enabled);
void midad_log_pause(bool paused);
void midad_log_flush(bool force);
