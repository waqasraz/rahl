// See devlog.h.
#include "devlog.h"

#include <Arduino.h>
#include <esp_app_desc.h>
#include <esp_core_dump.h>
#include <esp_heap_caps.h>
#include <esp_system.h>
#include <sys/time.h>

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>

#include "midad.h"
#include "panel.h"

namespace devlog {
namespace {

bool gOn = false;
uint32_t gStallMs = 100;
char gZone[96] = {0};

// The tail of this run's log, in RTC slow memory: it survives a panic, a
// watchdog reset and a brownout (the RTC domain keeps its power), not a
// power-off. About 2 KB of the 8 KB; the sleep clock's state is beside it.
constexpr uint32_t kRingMagic = 0x474c5644;  // "DVLG"
struct Ring {
  uint32_t magic;
  uint32_t head;  // the next byte to write
  uint32_t len;   // bytes valid, at most sizeof buf
  char buf[2048];
};
RTC_NOINIT_ATTR Ring gRing;

// What a run that ends in deep sleep leaves for the next boot.
constexpr uint32_t kSleepMagic = 0x504c5344;  // "DSLP"
struct SleepNote {
  uint32_t magic;
  int64_t at;       // Unix seconds, 0 = the clock was not set
  int32_t battery;  // percent, -1 = unknown
  uint32_t awakeMs;
};
RTC_NOINIT_ATTR SleepNote gSleep;

// Why the run before restarted itself to get out of a hang.
constexpr uint32_t kRescueMagic = 0x43534552;  // "RESC"
struct RescueNote {
  uint32_t magic;
  char why[48];
};
RTC_NOINIT_ATTR RescueNote gRescue;

bool ringValid() { return gRing.magic == kRingMagic && gRing.len <= sizeof gRing.buf && gRing.head < sizeof gRing.buf; }

void ringReset() {
  gRing.magic = kRingMagic;
  gRing.head = 0;
  gRing.len = 0;
}

const char* resetName(esp_reset_reason_t r) {
  switch (r) {
    case ESP_RST_PANIC:
      return "panic";
    case ESP_RST_INT_WDT:
      return "interrupt watchdog";
    case ESP_RST_TASK_WDT:
      return "task watchdog";
    case ESP_RST_WDT:
      return "watchdog";
    case ESP_RST_BROWNOUT:
      return "brownout";
    case ESP_RST_UNKNOWN:
      return "unknown";
    default:
      return "other";
  }
}

// A reset that ended the previous run without its consent: its last
// lines are worth repeating (a normal boot's were flushed before sleep).
bool crashed(esp_reset_reason_t r) {
  switch (r) {
    case ESP_RST_PANIC:
    case ESP_RST_INT_WDT:
    case ESP_RST_TASK_WDT:
    case ESP_RST_WDT:
    case ESP_RST_BROWNOUT:
    case ESP_RST_UNKNOWN:
      return true;
    default:
      return false;
  }
}

void breadcrumbs(esp_reset_reason_t r, bool rescued) {
  if ((!crashed(r) && !rescued) || !ringValid() || gRing.len == 0) return;
  // midad_logf feeds the ring, so copy the previous run's tail out first
  // and start this run's ring empty.
  static char tail[sizeof gRing.buf];
  const uint32_t len = gRing.len;
  const uint32_t start = (gRing.head + sizeof gRing.buf - len) % sizeof gRing.buf;
  for (uint32_t i = 0; i < len; i++) tail[i] = gRing.buf[(start + i) % sizeof gRing.buf];
  ringReset();
  midad_logf("%s: %s reset; the last %lu bytes the previous run logged:", rescued ? "rescue" : "crash",
             rescued ? "software" : resetName(r), static_cast<unsigned long>(len));
  char line[200];
  size_t n = 0;
  for (uint32_t i = 0; i < len; i++) {
    const char c = tail[i];
    if (c == '\n' || n == sizeof line - 1) {
      if (n) {
        line[n] = 0;
        midad_logf("  | %s", line);
      }
      n = 0;
      if (c != '\n') line[n++] = c;
    } else {
      line[n++] = c;
    }
  }
  if (n) {
    line[n] = 0;
    midad_logf("  | %s", line);
  }
}

#if defined(__XTENSA__) && CONFIG_ESP_COREDUMP_ENABLE_TO_FLASH && CONFIG_ESP_COREDUMP_DATA_FORMAT_ELF
const char* causeName(uint32_t c) {
  switch (c) {
    case 0:
      return "illegal instruction";
    case 2:
      return "instruction fetch error";
    case 3:
      return "load/store error";
    case 6:
      return "integer divide by zero";
    case 9:
      return "load/store alignment";
    case 20:
      return "instruction fetch prohibited";
    case 28:
      return "load prohibited";
    case 29:
      return "store prohibited";
    default:
      return "";
  }
}

// The core dump the panic handler wrote to the coredump partition (the
// stock table has one; the Arduino core writes it in ELF form): its
// summary goes to the log and the partition is cleared. Addresses resolve
// with addr2line against the ELF of the build named.
void coreDumpReport() {
  const esp_err_t chk = esp_core_dump_image_check();
  if (chk != ESP_OK) {
    if (chk == ESP_ERR_INVALID_CRC) {
      midad_logf("crash dump: present but corrupt; cleared");
      esp_core_dump_image_erase();
    }
    return;
  }
  auto* s = static_cast<esp_core_dump_summary_t*>(heap_caps_calloc(1, sizeof(esp_core_dump_summary_t), MALLOC_CAP_8BIT));
  if (s && esp_core_dump_get_summary(s) == ESP_OK) {
    // The dump names the ELF that crashed; this build's, for comparison.
    char mine[2 * 4 + 1];
    const esp_app_desc_t* d = esp_app_get_description();
    for (int i = 0; i < 4; i++) snprintf(mine + 2 * i, 3, "%02x", d->app_elf_sha256[i]);
    const char* theirs = reinterpret_cast<const char*>(s->app_elf_sha256);
    const bool same = strncmp(mine, theirs, 8) == 0;
    const char* name = causeName(s->ex_info.exc_cause);
    midad_logf("crash dump: task \"%.16s\" at pc 0x%08lx, cause %lu%s%s%s, address 0x%08lx, elf %.9s (%s)", s->exc_task,
               static_cast<unsigned long>(s->exc_pc), static_cast<unsigned long>(s->ex_info.exc_cause), *name ? " (" : "", name,
               *name ? ")" : "", static_cast<unsigned long>(s->ex_info.exc_vaddr), theirs,
               same ? "this build" : "another build");
    char bt[16 * 11 + 24];
    size_t len = 0;
    const uint32_t depth = s->exc_bt_info.depth > 16 ? 16 : s->exc_bt_info.depth;
    for (uint32_t i = 0; i < depth && len < sizeof bt - 12; i++) {
      len += snprintf(bt + len, sizeof bt - len, "%s0x%08lx", i ? " " : "", static_cast<unsigned long>(s->exc_bt_info.bt[i]));
    }
    midad_logf("crash backtrace: %s%s", bt, s->exc_bt_info.corrupted ? " (corrupted)" : "");
    midad_logf("  resolve with: xtensa-esp32s3-elf-addr2line -pfiaC -e firmware.elf <addresses> (the ELF of build %lu)",
               static_cast<unsigned long>(midad_version(nullptr, 0)));
  } else {
    midad_logf("crash dump: present but its summary could not be read");
  }
  free(s);
  esp_core_dump_image_erase();
}
#else
void coreDumpReport() {}
#endif

}  // namespace

bool on() { return gOn; }

void setup(bool on, uint32_t stallMs) {
  gOn = on;
  gStallMs = stallMs ? stallMs : 100;
}

void setZone(const char* posix) {
  const char* z = posix ? posix : "";
  if (strncmp(gZone, z, sizeof gZone - 1) == 0) return;
  snprintf(gZone, sizeof gZone, "%s", z);
  if (*gZone) {
    setenv("TZ", gZone, 1);
  } else {
    unsetenv("TZ");
  }
  tzset();
  if (gOn) midad_logf("devlog: times are %s", *gZone ? gZone : "UTC");
}

void remember(const char* line, size_t n) {
  if (!gOn || !line) return;
  if (!ringValid()) ringReset();
  if (n > sizeof gRing.buf - 1) {
    line += n - (sizeof gRing.buf - 1);
    n = sizeof gRing.buf - 1;
  }
  for (size_t i = 0; i < n; i++) {
    gRing.buf[gRing.head] = line[i];
    gRing.head = (gRing.head + 1) % sizeof gRing.buf;
  }
  gRing.buf[gRing.head] = '\n';
  gRing.head = (gRing.head + 1) % sizeof gRing.buf;
  gRing.len += n + 1;
  if (gRing.len > sizeof gRing.buf) gRing.len = sizeof gRing.buf;
}

size_t stamp(char* out, size_t cap) {
  if (!gOn || !out || cap == 0) return 0;
  struct timeval tv;
  gettimeofday(&tv, nullptr);
  if (tv.tv_sec < midad_time_floor() - 86400) return 0;
  struct tm tm;
  const time_t t = tv.tv_sec;
  localtime_r(&t, &tm);
  const int n = snprintf(out, cap, "%02d-%02d %02d:%02d:%02d.%03ld ", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec,
                         static_cast<long>(tv.tv_usec / 1000));
  return n < 0 ? 0 : (static_cast<size_t>(n) >= cap ? cap - 1 : static_cast<size_t>(n));
}

void bootReport(int64_t now, int batteryPct) {
  const esp_reset_reason_t r = esp_reset_reason();
  const bool rescued = gRescue.magic == kRescueMagic && r == ESP_RST_SW;
  if (rescued) {
    gRescue.why[sizeof gRescue.why - 1] = 0;
    midad_logf("rescue restart: %s", gRescue.why);
  }
  gRescue.magic = 0;
  if (gOn) {
    breadcrumbs(r, rescued);
    coreDumpReport();
    if (gSleep.magic == kSleepMagic && r == ESP_RST_DEEPSLEEP) {
      char cost[40] = {0};
      if (gSleep.battery >= 0 && batteryPct >= 0) {
        snprintf(cost, sizeof cost, ", battery %ld%% -> %d%%", static_cast<long>(gSleep.battery), batteryPct);
      }
      if (gSleep.at > 0 && now >= gSleep.at) {
        const long long slept = now - gSleep.at;
        midad_logf("slept %lldh%02lldm%s; the run before was awake %lu s", slept / 3600, slept % 3600 / 60, cost,
                   static_cast<unsigned long>(gSleep.awakeMs / 1000));
      } else {
        midad_logf("slept (clock unknown)%s; the run before was awake %lu s", cost, static_cast<unsigned long>(gSleep.awakeMs / 1000));
      }
    }
  }
  ringReset();
  gSleep.magic = 0;
}

void noteRescue(const char* why) {
  gRescue.magic = kRescueMagic;
  strncpy(gRescue.why, why ? why : "", sizeof gRescue.why - 1);
  gRescue.why[sizeof gRescue.why - 1] = 0;
}

void noteSleep(int64_t now, int batteryPct) {
  gSleep.magic = kSleepMagic;
  gSleep.at = now;
  gSleep.battery = batteryPct;
  gSleep.awakeMs = millis();
}

void vitals(const char* when, TaskHandle_t other, int batteryPct, int batteryMv, bool usb) {
  if (!gOn) return;
  const unsigned heap = ESP.getFreeHeap() / 1024;
  const unsigned heapMin = ESP.getMinFreeHeap() / 1024;
  const unsigned heapBig = heap_caps_get_largest_free_block(MALLOC_CAP_INTERNAL | MALLOC_CAP_8BIT) / 1024;
  const unsigned psram = ESP.getFreePsram() / 1024;
  const unsigned psramBig = heap_caps_get_largest_free_block(MALLOC_CAP_SPIRAM) / 1024;
  // ESP-IDF counts stack in bytes.
  const unsigned stackMine = uxTaskGetStackHighWaterMark(nullptr);
  const unsigned stackOther = other ? uxTaskGetStackHighWaterMark(other) : 0;
  midad_logf("vitals (%s): heap %u KiB free (min %u, largest %u), psram %u KiB (largest %u), stack free %u / %u B, battery %d%% %d mV, usb %s, up %lu s",
             when, heap, heapMin, heapBig, psram, psramBig, stackMine, stackOther, batteryPct, batteryMv, usb ? "yes" : "no",
             static_cast<unsigned long>(millis() / 1000));
}

Stage::Stage(const char* what, uint32_t limitMs) : what_(what), t0_(millis()), limit_(limitMs ? limitMs : gStallMs) {}

Stage::~Stage() {
  if (!gOn) return;
  const uint32_t dt = millis() - t0_;
  if (dt > limit_) midad_logf("stall: %s took %lu ms", what_, static_cast<unsigned long>(dt));
}

}  // namespace devlog
