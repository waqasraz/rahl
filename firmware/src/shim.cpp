// Platform services for the quran-x4 library: PSRAM-first heap, files on the
// SD card through SdFat, a log that goes to the serial console and (in
// batches) to /midad/midad.log, the millisecond clock, and the panic path.
#include <Arduino.h>
#include <SDCardManager.h>
#include <esp_heap_caps.h>
#include <esp_system.h>

#include <cstdarg>
#include <cstring>

#include "devlog.h"
#include "midad.h"
#include "panel.h"

extern "C" {

void* x4_alloc(size_t size, size_t align) {
  if (align < 8) align = 8;
  // Big buffers (pages, fonts, canvas, glyph cache) live in PSRAM; small ones
  // too, so internal RAM stays free for the SDK's DMA and task stacks.
  void* p = heap_caps_aligned_alloc(align, size, MALLOC_CAP_SPIRAM | MALLOC_CAP_8BIT);
  if (!p) p = heap_caps_aligned_alloc(align, size, MALLOC_CAP_8BIT);
  return p;
}

void x4_free(void* p) { heap_caps_free(p); }

int64_t x4_file_size(const char* path) {
  FsFile f = SdMan.open(path, O_RDONLY);
  // -1 only for a file that is not there: one that is (or may be) but does
  // not open is -2, so the state file is never taken for a first run.
  if (!f) return SdMan.exists(path) ? -2 : -1;
  const int64_t n = static_cast<int64_t>(f.fileSize());
  f.close();
  return n;
}

int x4_file_read(const char* path, uint32_t offset, uint8_t* buf, uint32_t len) {
  FsFile f = SdMan.open(path, O_RDONLY);
  if (!f) return -1;
  if (!f.seekSet(offset)) {
    f.close();
    return -1;
  }
  // SdFat copies through its sector cache; a DMA bounce buffer is inside the
  // block device, so a PSRAM destination is fine.
  int total = 0;
  while (len > 0) {
    const uint32_t chunk = len > 32768 ? 32768 : len;
    const int n = f.read(buf + total, chunk);
    if (n < 0) {
      f.close();
      return total > 0 ? total : -1;
    }
    if (n == 0) break;
    total += n;
    len -= n;
  }
  f.close();
  return total;
}

int x4_file_write(const char* path, const uint8_t* buf, uint32_t len) {
  // Write a temp file first so a reset mid-write never leaves a half state.
  char tmp[96];
  snprintf(tmp, sizeof tmp, "%s.tmp", path);
  SdMan.remove(tmp);
  FsFile f = SdMan.open(tmp, O_WRONLY | O_CREAT | O_TRUNC);
  if (!f) return -1;
  const size_t n = f.write(buf, len);
  f.sync();
  f.close();
  if (n != len) {
    SdMan.remove(tmp);
    return -1;
  }
  SdMan.remove(path);
  return SdMan.rename(tmp, path) ? 0 : -1;
}

// ---------------------------------------------------------------- logging

// Lines wait here between flushes: 6 KB in internal RAM from the first
// line, 24 KB in PSRAM once the developer log is switched on (it writes
// several times as much, and a long panel refresh or network wait can
// keep the loop from flushing for seconds).
static char logStatic[6144];
static char* logBuf = logStatic;
static size_t logCap = sizeof logStatic;
static size_t logLen = 0;
static bool logDirty = false;
static bool logEnabled = true;
static bool logDev = false;
static bool logPaused = false;  // while the host owns the card
static uint32_t logDropped = 0;  // overflows since the last flush
// Both cores log (the prefetch task through the library): one writer at a time.
static SemaphoreHandle_t logLock = xSemaphoreCreateRecursiveMutex();
struct LogLocked {
  LogLocked() { xSemaphoreTakeRecursive(logLock, portMAX_DELAY); }
  ~LogLocked() { xSemaphoreGiveRecursive(logLock); }
};

void x4_log(const uint8_t* msg, size_t len) {
  LogLocked lock;
  const uint32_t t = millis();
  // "MM-DD HH:MM:SS.mmm " (developer log, clock known), then the uptime.
  char head[48];
  size_t h = devlog::stamp(head, sizeof head);
  const int u = snprintf(head + h, sizeof head - h, "%6lu.%03lu ", static_cast<unsigned long>(t / 1000),
                         static_cast<unsigned long>(t % 1000));
  if (u > 0) h += static_cast<size_t>(u);
  Serial.printf("[%.*s] %.*s\n", static_cast<int>(h - 1), head, static_cast<int>(len), reinterpret_cast<const char*>(msg));
  if (!logEnabled) return;
  if (h + len + 1 >= logCap) return;
  if (logLen + h + len + 1 >= logCap) {
    // Never touch the card from here: the caller may be the prefetch task,
    // or the loop outside the reader lock that serialises card access. The
    // loop flushes every two seconds under that lock; a burst that outruns
    // it loses the buffered lines, and the next flush says so.
    logDropped++;
    logLen = 0;
    logDirty = false;
  }
  const size_t at = logLen;
  memcpy(logBuf + logLen, head, h);
  logLen += h;
  memcpy(logBuf + logLen, msg, len);
  logLen += len;
  logBuf[logLen++] = '\n';
  logDirty = true;
  // The developer log keeps the tail in RTC memory for a boot after a crash.
  if (logDev) devlog::remember(logBuf + at, logLen - at - 1);
}

uint32_t x4_millis(void) { return millis(); }

void x4_panic(const uint8_t* msg, size_t len) {
  Serial.printf("PANIC: %.*s\n", static_cast<int>(len), reinterpret_cast<const char*>(msg));
  char line[160];
  snprintf(line, sizeof line, "%.*s", static_cast<int>(len > 150 ? 150 : len), reinterpret_cast<const char*>(msg));
  x4_log(reinterpret_cast<const uint8_t*>(line), strlen(line));
  midad_log_flush(true);
  panel_message("MIDAD STOPPED", line, "restarting in 10 s");
  delay(10000);
  esp_restart();
  while (true) {
  }
}

}  // extern "C"

void midad_log_setup(bool enabled, bool dev, uint32_t stallMs) {
  LogLocked lock;
  logEnabled = enabled;
  logDev = enabled && dev;
  devlog::setup(logDev, stallMs);
  if (logDev && logBuf == logStatic) {
    auto* big = static_cast<char*>(heap_caps_malloc(24 * 1024, MALLOC_CAP_SPIRAM | MALLOC_CAP_8BIT));
    if (big) {
      memcpy(big, logStatic, logLen);
      logBuf = big;
      logCap = 24 * 1024;
    }
  }
  if (logDev) midad_logf("developer log on (stall threshold %lu ms)", static_cast<unsigned long>(stallMs));
}

static void vlogf(const char* fmt, va_list ap) {
  char buf[256];
  const int n = vsnprintf(buf, sizeof buf, fmt, ap);
  x4_log(reinterpret_cast<const uint8_t*>(buf), n < 0 ? 0 : (n >= static_cast<int>(sizeof buf) ? sizeof buf - 1 : n));
}

void midad_logf(const char* fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  vlogf(fmt, ap);
  va_end(ap);
}

void midad_devlogf(const char* fmt, ...) {
  if (!logDev) return;
  va_list ap;
  va_start(ap, fmt);
  vlogf(fmt, ap);
  va_end(ap);
}

void midad_log_pause(bool paused) { logPaused = paused; }

void midad_log_rescue(const char* line, bool toCard, uint32_t waitMs) {
  Serial.printf("%s\n", line);
  if (xSemaphoreTakeRecursive(logLock, pdMS_TO_TICKS(waitMs)) != pdTRUE) return;
  // Held here, the nested takes in x4_log and the flush cannot wait.
  x4_log(reinterpret_cast<const uint8_t*>(line), strlen(line));
  if (toCard) midad_log_flush(true);
  xSemaphoreGiveRecursive(logLock);
}

// Append the buffered lines to /midad/midad.log. The file is capped (256 KB,
// 1 MB with the developer log): past that it moves to midad.1.log, which
// replaces the one before, so the last cap's worth is always there and a
// chatty week cannot fill the card.
void midad_log_flush(bool force) {
  LogLocked lock;
  static uint32_t lastFlush = 0;
  if (!logDirty || logPaused || !logEnabled) return;
  if (!force && millis() - lastFlush < 2000) return;
  lastFlush = millis();
  if (!SdMan.ready()) return;
  const char* path = "/midad/midad.log";
  const char* older = "/midad/midad.1.log";
  const uint32_t cap = logDev ? 1024 * 1024 : 256 * 1024;
  FsFile f = SdMan.open(path, O_WRONLY | O_CREAT | O_APPEND);
  if (!f) return;
  if (f.fileSize() > cap) {
    f.close();
    SdMan.remove(older);
    // If the rename fails the log is kept and appended to: better too long
    // than gone.
    const bool rotated = SdMan.rename(path, older);
    f = SdMan.open(path, O_WRONLY | O_CREAT | (rotated ? O_TRUNC : O_APPEND));
    if (!f) return;
  }
  if (logDropped) {
    char note[120];
    size_t n = devlog::stamp(note, sizeof note);
    const uint32_t t = millis();
    const int w = snprintf(note + n, sizeof note - n, "%6lu.%03lu (log buffer overflowed %lu time(s); lines lost)\n",
                           static_cast<unsigned long>(t / 1000), static_cast<unsigned long>(t % 1000),
                           static_cast<unsigned long>(logDropped));
    if (w > 0) f.write(note, n + static_cast<size_t>(w));
    logDropped = 0;
  }
  f.write(logBuf, logLen);
  f.sync();
  f.close();
  logLen = 0;
  logDirty = false;
}
