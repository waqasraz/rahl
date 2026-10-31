// Platform services for the quran-x4 library: PSRAM-first heap, files on the
// SD card through SdFat, a log that goes to the serial console and (in
// batches) to /midad/midad.log, the millisecond clock, and the panic path.
#include <Arduino.h>
#include <SDCardManager.h>
#include <esp_heap_caps.h>
#include <esp_system.h>

#include <cstdarg>
#include <cstring>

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
  if (!f) return -1;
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

static char logBuf[6144];
static size_t logLen = 0;
static bool logDirty = false;
static bool logEnabled = true;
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
  Serial.printf("[%6lu.%03lu] %.*s\n", static_cast<unsigned long>(t / 1000), static_cast<unsigned long>(t % 1000),
                static_cast<int>(len), reinterpret_cast<const char*>(msg));
  if (!logEnabled) return;
  char line[24];
  const int h = snprintf(line, sizeof line, "%6lu.%03lu ", static_cast<unsigned long>(t / 1000),
                         static_cast<unsigned long>(t % 1000));
  if (h + len + 1 >= sizeof logBuf) return;
  if (logLen + h + len + 1 >= sizeof logBuf) {
    // Never touch the card from here: the caller may be the prefetch task,
    // or the loop outside the reader lock that serialises card access. The
    // loop flushes every two seconds under that lock; a burst that outruns
    // it loses the buffered lines, and the next flush says so.
    logDropped++;
    logLen = 0;
    logDirty = false;
  }
  memcpy(logBuf + logLen, line, h);
  logLen += h;
  memcpy(logBuf + logLen, msg, len);
  logLen += len;
  logBuf[logLen++] = '\n';
  logDirty = true;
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

void midad_log_setup(bool enabled) { logEnabled = enabled; }

void midad_logf(const char* fmt, ...) {
  char buf[200];
  va_list ap;
  va_start(ap, fmt);
  const int n = vsnprintf(buf, sizeof buf, fmt, ap);
  va_end(ap);
  x4_log(reinterpret_cast<const uint8_t*>(buf), n < 0 ? 0 : (n >= static_cast<int>(sizeof buf) ? sizeof buf - 1 : n));
}
void midad_log_pause(bool paused) { logPaused = paused; }

// Append the buffered lines to /midad/midad.log. The file is capped: past
// 256 KB it starts over, so a chatty week cannot fill the card.
void midad_log_flush(bool force) {
  LogLocked lock;
  static uint32_t lastFlush = 0;
  if (!logDirty || logPaused || !logEnabled) return;
  if (!force && millis() - lastFlush < 2000) return;
  lastFlush = millis();
  if (!SdMan.ready()) return;
  const char* path = "/midad/midad.log";
  FsFile f = SdMan.open(path, O_WRONLY | O_CREAT | O_APPEND);
  if (!f) return;
  if (f.fileSize() > 256 * 1024) {
    f.close();
    SdMan.remove(path);
    f = SdMan.open(path, O_WRONLY | O_CREAT | O_TRUNC);
    if (!f) return;
  }
  if (logDropped) {
    char note[80];
    const int n = snprintf(note, sizeof note, "(log buffer overflowed %lu time(s); lines lost)\n",
                           static_cast<unsigned long>(logDropped));
    f.write(note, n);
    logDropped = 0;
  }
  f.write(logBuf, logLen);
  f.sync();
  f.close();
  logLen = 0;
  logDirty = false;
}
