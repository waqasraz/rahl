// Developer log, for test devices (devlog=1 in /midad/midad.cfg): what the
// ordinary /midad/midad.log leaves out. With it on, every line carries the
// local wall-clock time, the boot and every input are timed stage by stage,
// a step that holds the loop up is reported as a stall, heap, stacks and
// battery are logged once a minute while awake and at each sleep, a boot
// says how long the sleep before it lasted and what it cost the battery,
// and a boot after a crash gets the last lines the previous run logged
// (kept in RTC memory) and the summary of the core dump the chip wrote to
// flash. Nothing here runs on the clock's minute wakes, which never touch
// the card. See docs/x4.md, "Developer log".
#pragma once

#include <stddef.h>
#include <stdint.h>

#include <freertos/FreeRTOS.h>
#include <freertos/task.h>

namespace devlog {

bool on();
// From midad_log_setup, once the card's config has been read. A step
// longer than `stallMs` is a stall (devlog_stall_ms, default 100).
void setup(bool on, uint32_t stallMs);
// The POSIX rule of the local time zone (the library's), for the stamps;
// empty or null = UTC.
void setZone(const char* posix);

// Under the log lock, for every line written: the last ~2 KB are kept in
// RTC memory, and the next boot logs them when this run ends in a crash.
void remember(const char* line, size_t n);
// "MM-DD HH:MM:SS.mmm " for a line, or nothing while the clock is unknown.
size_t stamp(char* out, size_t cap);

// At boot, with the card up: the crash evidence of the previous run, and
// the sleep that ended (how long, what it cost the battery). Both are
// cleared whether or not they were logged.
void bootReport(int64_t now, int batteryPct);
// Right before deep sleep: for the next boot's report.
void noteSleep(int64_t now, int batteryPct);
// Right before a rescue restart (a wedged panel, the power key held): the
// next boot logs `why` (a string literal) and, with the developer log on,
// the last lines this run logged, as after a crash. Logged log on or off.
void noteRescue(const char* why);

// One line of heap, stacks (the calling task and `other`) and battery.
void vitals(const char* when, TaskHandle_t other, int batteryPct, int batteryMv, bool usb);

// A step that should be quick: its scope logs "stall: <what> took N ms"
// when it outlasts `limitMs` (0 = the configured threshold).
class Stage {
 public:
  explicit Stage(const char* what, uint32_t limitMs = 0);
  ~Stage();
  Stage(const Stage&) = delete;
  Stage& operator=(const Stage&) = delete;

 private:
  const char* what_;
  uint32_t t0_;
  uint32_t limit_;
};

}  // namespace devlog
