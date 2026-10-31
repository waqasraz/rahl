// See rtcclock.h.
#include "rtcclock.h"

#include <Arduino.h>
#include <Rtc.h>
#include <esp_attr.h>
#include <sys/time.h>

#include <cstring>

#include "panel.h"

namespace rtcclock {
namespace {

freeink::Rtc gRtc;
bool gRtcTried = false;

bool rtcReady() {
  if (!gRtcTried) {
    gRtcTried = true;
    if (!gRtc.begin()) midad_logf("rtc: not found");
  }
  return gRtc.present();
}

// Days from 1970-01-01 to a civil date (Howard Hinnant's algorithm).
int64_t daysFromCivil(int64_t y, unsigned m, unsigned d) {
  y -= m <= 2;
  const int64_t era = (y >= 0 ? y : y - 399) / 400;
  const unsigned yoe = static_cast<unsigned>(y - era * 400);
  const unsigned doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
  const unsigned doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
  return era * 146097 + static_cast<int64_t>(doe) - 719468;
}

constexpr uint32_t kMagic = 0x4b4c434d;  // "MCLK"
constexpr uint32_t kVersion = 1;

struct Stored {
  uint32_t magic;
  uint32_t version;
  State state;
  uint32_t crc;
};

RTC_NOINIT_ATTR Stored gStored;

uint32_t crc32(const uint8_t* p, size_t n) {
  uint32_t c = 0xFFFFFFFFu;
  for (size_t i = 0; i < n; i++) {
    c ^= p[i];
    for (int k = 0; k < 8; k++) c = (c >> 1) ^ (0xEDB88320u & (0u - (c & 1u)));
  }
  return ~c;
}

uint32_t crcOf(const Stored& s) { return crc32(reinterpret_cast<const uint8_t*>(&s), offsetof(Stored, crc)); }

}  // namespace

bool present() { return rtcReady(); }

int64_t now() {
  if (!rtcReady()) return 0;
  freeink::Rtc::DateTime dt;
  if (!gRtc.now(dt)) return 0;  // oscillator stopped: never set
  const int64_t days = daysFromCivil(dt.year, dt.month, dt.day);
  return days * 86400 + dt.hour * 3600 + dt.minute * 60 + dt.second;
}

bool set(int64_t utc) {
  if (!rtcReady() || utc <= 0) return false;
  const time_t t = static_cast<time_t>(utc);
  struct tm tm;
  gmtime_r(&t, &tm);
  freeink::Rtc::DateTime dt;
  dt.year = static_cast<uint16_t>(tm.tm_year + 1900);
  dt.month = static_cast<uint8_t>(tm.tm_mon + 1);
  dt.day = static_cast<uint8_t>(tm.tm_mday);
  dt.hour = static_cast<uint8_t>(tm.tm_hour);
  dt.minute = static_cast<uint8_t>(tm.tm_min);
  dt.second = static_cast<uint8_t>(tm.tm_sec);
  dt.weekday = static_cast<uint8_t>(tm.tm_wday);
  const bool ok = gRtc.set(dt);
  midad_logf("rtc: set to %lld (%s)", static_cast<long long>(utc), ok ? "ok" : "failed");
  return ok;
}

int64_t syncSystem() {
  const int64_t t = now();
  if (t > 0) {
    struct timeval tv = {static_cast<time_t>(t), 0};
    settimeofday(&tv, nullptr);
  }
  return t;
}

bool load(State& s) {
  if (gStored.magic != kMagic || gStored.version != kVersion || gStored.crc != crcOf(gStored)) return false;
  if (gStored.state.blobLen == 0 || gStored.state.blobLen > sizeof gStored.state.blob) return false;
  s = gStored.state;
  return true;
}

void save(const State& s) {
  gStored.magic = kMagic;
  gStored.version = kVersion;
  gStored.state = s;
  gStored.crc = crcOf(gStored);
}

void clear() {
  gStored.magic = 0;
  gStored.crc = 0;
}

}  // namespace rtcclock
