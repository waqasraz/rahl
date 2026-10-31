// Wall-clock time on the X4: the BM8563 RTC (32 kHz crystal, keeps time
// through deep sleep and power-off), and the sleep clock's state, kept in
// RTC memory between the once-a-minute wakes that redraw it.
#pragma once

#include <stddef.h>
#include <stdint.h>

namespace rtcclock {

// True when the board's RTC answered.
bool present();
// Unix time from the RTC, or 0 when it has none (never set, battery cut).
int64_t now();
// Set the RTC (UTC). False when it is missing or the write failed.
bool set(int64_t utc);
// Set the system clock from the RTC (at boot, and before each redraw).
int64_t syncSystem();

// What the sleep clock needs across deep sleep.
struct State {
  uint8_t blob[96];  // midad_clock_blob()
  uint16_t blobLen;
  uint8_t rotation;
  uint8_t gray;
  uint8_t isClock;   // 0: a hadith card is up (wake for upkeep only)
  uint8_t pad[3];
  int64_t shown;     // the minute on the panel (Unix seconds, minute start)
  int64_t upkeepAt;  // when the daily upkeep is due (a full boot)
  uint32_t ticks;    // fast updates since the last full redraw
  // Since the face went up, for the next full boot's log (the minute's
  // wakes never mount the card): wakes, and wakes the RTC did not answer
  // (the time then came from the chip's own drifting clock).
  uint32_t wakes;
  uint32_t rtcFails;
  // How long those wakes kept the chip up: the total and the longest
  // (milliseconds from the app's start to sleep).
  uint32_t awakeMsTotal;
  uint32_t awakeMsMax;
};

// The state saved before the last deep sleep, if it is intact.
bool load(State& s);
void save(const State& s);
void clear();

}  // namespace rtcclock
