// Raḥl on the Xteink X4 family: hardware glue around the quran-x4 library.
//
// The FreeInk SDK (firmware/freeink-sdk, MIT) owns the panel, the buttons,
// the touch controller, the SD card, the front light and deep sleep; the
// Rust library owns everything that appears on the page. This file is the
// loop between them: read inputs, hand events to the reader, show the frame
// it renders, prefetch while idle, sleep on the power key or a timeout, and
// hand the card to a USB host when a cable is plugged in.
//
// Buttons (see docs/x4.md for the per-device table):
//   side keys     Left (GPIO0) = next page, Right (GPIO7) = previous page;
//                 in lists they move the cursor
//   bottom keys   (X4 Classic, X4) Left/Right = next/previous, Confirm = select
//                 or open the menu, Back = back; Back held 1 s = bookmark
//   Home pad      (X4 Pro) tap = menu / back to the page, hold = bookmark
//   touch         (X4 Pro) left third = next, right third = previous, middle
//                 = menu, swipe = turn, vertical swipe = page a list;
//                 double tap = magnify that line: then the keys and taps
//                 (upper half back, lower half on) move it a line at a
//                 time, and a double tap or Back ends it
//   rocker        (BOOX Picco) down = next page, up = previous page; no Home
//                 pad: a tap on the middle of the page opens the menu
//   power         release = sleep; asleep, a press wakes it, also while the
//                 sleep screen is up and the upkeep still runs behind it
//                 (the press that woke it is never a sleep)
//   Right side key (Picco: rocker down) held at boot = USB drive without
//                 touching the card
//
// Wi-Fi is on only while the reader serves a request (joining a network,
// setting the clock, checking for and installing an update; net.cpp) and
// for the daily upkeep (behind the sleep screen, or in a timer wake; the
// power key stops it). Asleep, the panel shows a hadith
// or the clock; the clock is moved on by a timer wake once a minute that
// never mounts the card or opens the reader (clockWake), and the BM8563 RTC
// keeps the time (rtcclock.cpp). The page that was up is kept on the card
// (wake frame) and goes straight back on the panel at the next wake.
// Updates go into the other app slot and stay on trial until the new build
// draws its first screen (ota.cpp).
//
// Config keys read here (/rahl/rahl.cfg): rotate=1|2 (CW default),
// idle_sleep_min=10, usb_auto_s=20, log=1, antialias=1, touch_mirror_x,
// touch_mirror_y (0/1), devlog=0 (the developer log on a test device,
// devlog.h and docs/x4.md), devlog_stall_ms=100. The reader library reads
// its own keys too (double_tap_ms=300: how long a tap on the page waits for
// a second; 0 = no double tap, taps act at once).
// USB PHY selection registers: the OTG stack (USB drive mode) takes the
// internal PHY, and the choice lives in the RTC domain, so it survives
// esp_restart. See usbPhyToSerialJtag().
#include <vector>
#include <hal/gpio_ll.h>
#include <soc/gpio_struct.h>
#include <soc/rtc_cntl_reg.h>
#include <soc/soc.h>

static void usbPhyToSerialJtag();  // defined above setup()
#include <Arduino.h>
#include <BatteryMonitor.h>
#include <BoardConfig.h>
#include <EInkDisplay.h>
#include <FrontlightManager.h>
#include <InputManager.h>
#include <PowerManager.h>
#include <SDCardManager.h>
#include <XteinkDetect.h>
#include <esp_heap_caps.h>
#include <esp_sleep.h>
#include <esp_system.h>
#if FREEINK_CAP_USB_MSC
#include <UsbMassStorage.h>
#endif

#include <cstdarg>
#include <cstdlib>
#include <cstring>

#include <driver/gpio.h>
#include <esp_app_desc.h>
#include <esp_ota_ops.h>
#include <sys/time.h>

#include "devlog.h"
#include "rahl.h"
#include "net.h"
#include "ota.h"
#include "panel.h"
#include "rtcclock.h"

#ifndef RAHL_VERSION
#define RAHL_VERSION "dev"
#endif

// The reader runs on the Arduino loop task; the renderer and ttf-parser
// want more than the default 8 KB.
SET_LOOP_TASK_STACK_SIZE(64 * 1024);

// The Arduino core marks a freshly installed build valid as it starts;
// returning true leaves that to ota::markHealthy(), once the build has
// drawn a screen, so a build that cannot is rolled back (ota.cpp).
extern "C" bool verifyRollbackLater() { return true; }

// The id updates are fetched for (rahl-ota device ids).
#if FREEINK_DEVICE_X4CLASSIC
static constexpr const char* kDeviceId = "x4c";
#elif FREEINK_DEVICE_PICCO
static constexpr const char* kDeviceId = "picco";
#else
static constexpr const char* kDeviceId = "x4pro";
#endif

static EInkDisplay display(0, 0, 0, 0, 0, 0);  // pins come from BoardConfig::ACTIVE
static InputManager input;
static FrontlightManager frontlight;
static BatteryMonitor battery;
#if FREEINK_CAP_USB_MSC
static freeink::UsbMassStorage usbMsc;
#endif

static rahl_reader* reader = nullptr;
static uint8_t* planeBase = nullptr;
static uint8_t* planeLsb = nullptr;
static uint8_t* planeMsb = nullptr;
static int rotation = RAHL_ROT_CW;
static bool antialias = true;
static bool touchMirrorX = false;
static bool touchMirrorY = false;
static uint32_t idleSleepMs = 10 * 60 * 1000;
static uint32_t usbAutoMs = 20 * 1000;
static uint32_t bootMs = 0;
static uint32_t lastActivity = 0;
static uint32_t lastPowerPress = 0;  // 0 = not pressed
static uint32_t lastBackPress = 0;
static bool backLongFired = false;
static bool usbWasPresent = false;
#if RAHL_DEV_USB
// Developer build (env x4pro-dev / x4c-dev): commands over the USB serial
// port drive the reader and read the panel back (see devPoll, docs/x4.md
// "Developer USB"). Release builds have none of this.
static bool devShownGray = false;     // the panel shows the gray masks too
static int64_t devClockOffset = 0;    // seconds added to the clock (`time`)
#endif

// Every rahl_* call on `reader`, and every card access, happens under this
// lock: the prefetch task renders the neighbouring pages on the other core
// while this core waits on the panel (SdFat and the library are not
// thread-safe on their own).
static SemaphoreHandle_t readerLock = nullptr;
static TaskHandle_t prefetchTask = nullptr;
// Input is being handled and its screen drawn: the prefetch stays paused
// from the events to the render (redraw lets it go, then wakes it for the
// new screen).
static bool inputHold = false;
static void holdPrefetch() {
  if (!inputHold) rahl_prefetch_pause(1);
  inputHold = true;
}
static void releasePrefetch() {
  if (!inputHold) return;
  inputHold = false;
  rahl_prefetch_pause(0);
  if (prefetchTask) xTaskNotifyGive(prefetchTask);
}
// The loop's side: when the prefetch holds the lock, it is asked to stop
// after the step it is on (a glyph, a band of rows, or a font read), so a
// key press waits milliseconds rather than for the rest of the page. The
// pause counts waiters and lasts until this one has the lock; on release
// the prefetch is woken to go on where it stopped (unless input holds it
// until the redraw). The prefetch task takes the lock directly (it must
// not pause itself).
struct Locked {
  bool waited = false;
  Locked() {
    if (xSemaphoreTake(readerLock, 0) != pdTRUE) {
      waited = true;
      rahl_prefetch_pause(1);
      xSemaphoreTake(readerLock, portMAX_DELAY);
      rahl_prefetch_pause(0);
    }
  }
  ~Locked() {
    xSemaphoreGive(readerLock);
    if (waited && !inputHold && prefetchTask) xTaskNotifyGive(prefetchTask);
  }
};
// ReaderLock (OTA etc.) waits like Locked. One holder at a time, so the
// waited flag can live here, set once the lock is held.
static bool readerWaited = false;
void reader_lock() {
  bool waited = xSemaphoreTake(readerLock, 0) != pdTRUE;
  if (waited) {
    rahl_prefetch_pause(1);
    xSemaphoreTake(readerLock, portMAX_DELAY);
    rahl_prefetch_pause(0);
  }
  readerWaited = waited;
}
void reader_unlock() {
  bool waited = readerWaited;
  xSemaphoreGive(readerLock);
  if (waited && !inputHold && prefetchTask) xTaskNotifyGive(prefetchTask);
}

// ------------------------------------------------------------- power key

// The power key while the device looks asleep but is still awake: the
// sleep screen is up and the upkeep runs behind it, or a timer wake draws
// the clock or runs the upkeep. A press there is the user waking it. An
// interrupt catches it: nothing polls the keys while the panel refreshes
// or the network waits.
static volatile bool powerKeyPressed = false;
static bool powerWatched = false;
// The watched pin and its pressed level, in RAM for the interrupt.
static int8_t watchPin = -1;
static uint32_t watchLevel = 0;
static void IRAM_ATTR onPowerKey() {
  // A press holds the line for tens of milliseconds; a glitch from a pin
  // being set up elsewhere is over by the time this runs.
  if (static_cast<uint32_t>(gpio_ll_get_level(&GPIO, static_cast<gpio_num_t>(watchPin))) == watchLevel) {
    powerKeyPressed = true;
  }
}

static bool powerKeyDown() {
  const int8_t pin = BoardConfig::ACTIVE.input.power;
  if (pin < 0) return false;
  return digitalRead(pin) == (BoardConfig::ACTIVE.input.powerActiveHigh ? HIGH : LOW);
}

static void watchPowerKey(bool on) {
  const int8_t pin = BoardConfig::ACTIVE.input.power;
  if (pin < 0 || on == powerWatched) return;
  if (on) {
    const bool high = BoardConfig::ACTIVE.input.powerActiveHigh;
    pinMode(pin, high ? INPUT_PULLDOWN : INPUT_PULLUP);
    watchPin = pin;
    watchLevel = high ? 1 : 0;
    powerKeyPressed = false;
    attachInterrupt(digitalPinToInterrupt(pin), onPowerKey, high ? RISING : FALLING);
  } else {
    detachInterrupt(digitalPinToInterrupt(pin));
  }
  powerWatched = on;
}

// While watched: a press since the watch began, or the key down now.
static bool wakeRequested() { return powerWatched && (powerKeyPressed || powerKeyDown()); }

// The board stays on its battery only while power.latch0 (GPIO1 on the X4
// Pro and Classic) is high. Let go in deep sleep, it switches the whole
// board off: no timer wakes for the clock, and the power key then powers
// it from cold and has to be held until the boot drives the latch again,
// so a tap does nothing (seen 2026-10-31: every wake on battery logged
// "power on"; on USB power the same sleeps woke on the key). Held high
// through sleep, as CrossPoint does for its fast wake, the timer and a
// tap of the key wake it. The cost is the board's sleep current.
static void holdPowerLatch() {
  for (const int8_t pin : {BoardConfig::ACTIVE.power.latch0, BoardConfig::ACTIVE.power.latch1}) {
    if (pin < 0) continue;
    const auto g = static_cast<gpio_num_t>(pin);
    gpio_hold_dis(g);
    pinMode(pin, OUTPUT);
    digitalWrite(pin, HIGH);
    gpio_hold_en(g);
  }
}

// First thing at boot, while the latch may still be held from sleep: set
// the pad up to drive it high, so that when holdPowerRails() releases the
// hold the line goes straight from held-high to driven-high, never low.
static void driveLatchHigh() {
  for (const int8_t pin : {BoardConfig::ACTIVE.power.latch0, BoardConfig::ACTIVE.power.latch1}) {
    if (pin < 0) continue;
    pinMode(pin, OUTPUT);
    digitalWrite(pin, HIGH);
  }
}

// The key was down when the page came back (the press that woke the
// reader, or another while it woke): that press is not a request to sleep.
static bool powerIgnoreUntilRelease = false;

// planeBase.. hold the reading page as it was last shown (in four tones
// when planesGray): the wake frame keeps them at sleep.
static bool planesArePage = false;
static bool planesGray = false;

// This boot is a timer wake for the daily upkeep: no page, no USB prompt;
// set the clock, check for an update, sleep again.
static bool upkeepWake = false;
// The upkeep ran in this boot (worked or not): going to sleep does not
// try it a second time.
static bool upkeepTried = false;
// The build was installed during sleep: go back to sleep once it works.
static bool sleepAfterInstall = false;
static uint32_t usbPromptSince = 0;  // 0 = no prompt showing

static constexpr int PORTRAIT_W = 480;
static constexpr int PORTRAIT_H = 800;

static void logf(const char* fmt, ...) {
  char buf[200];
  va_list ap;
  va_start(ap, fmt);
  const int n = vsnprintf(buf, sizeof buf, fmt, ap);
  va_end(ap);
  x4_log(reinterpret_cast<const uint8_t*>(buf), n < 0 ? 0 : (n >= static_cast<int>(sizeof buf) ? sizeof buf - 1 : n));
}

// ------------------------------------------------------------- rescue
//
// A hang must not leave the reader dead until the battery runs out. Seen
// 2026-11-16 on the X4 Pro: after a fast gray refresh the UC8179 never
// released BUSY, and the SDK waits for it with no limit (by design: writing
// while it is busy loses data), so the loop stopped with it: no taps, no
// keys, no sleep, for 2.5 hours until a USB reset. Two ways out, both a
// restart with the board kept on its battery: a panel wait far past any
// real refresh (panelWaitSlice), and the power key held 10 s (inputPoll),
// which the loop never sees that long when it is alive (one second sends
// it to sleep, which pauses the input task).

static constexpr uint32_t kPanelStuckMs = 20000;  // a full gray refresh is ~3.5 s
static constexpr uint32_t kPowerRescueMs = 10000;

[[noreturn]] static void rescueRestart(const char* why) {
  devlog::noteRescue(why);  // the next boot logs it, whatever happens here
  char line[80];
  snprintf(line, sizeof line, "rescue: %s; restarting", why);
  // The card only when nobody else is on it: the loop may be the one that
  // is stuck, holding the reader lock or the log's. Each wait is bounded.
  bool took = false, card = false;
  if (readerLock) {
    if (xSemaphoreGetMutexHolder(readerLock) == xTaskGetCurrentTaskHandle()) {
      card = true;
    } else if (xSemaphoreTake(readerLock, pdMS_TO_TICKS(500)) == pdTRUE) {
      card = took = true;
    }
  }
  rahl_log_rescue(line, card, 500);
  if (took) xSemaphoreGive(readerLock);
  holdPowerLatch();  // or on battery the restart is a power-off
  esp_restart();
}

// The SDK's busy-wait hooks (UltraChip panels only: the SSD1677 paths have
// their own 30 s limits). The slice hook runs in the waiting task.
static volatile bool panelWaiting = false;
static volatile uint32_t panelWaitSince = 0;
static void panelWaitBegin() {
  panelWaitSince = millis();
  panelWaiting = true;
}
static void panelWaitEnd() { panelWaiting = false; }
static bool panelWaitSlice(int8_t, uint8_t);

// Resolve the panel controller (SSD1677 / UC8179 / UC8279 by batch) before
// the display driver claims the SPI pins; on an UltraChip panel, whose BUSY
// wait has no limit of its own, install the rescue hooks. Every path that
// drives the panel calls this first (the clock's minute wakes as well as
// the full boot). True on an UltraChip panel.
static bool setUpPanelController() {
  if (!freeink::applyXteinkDisplayController()) return false;
  display.setBusyWaitHooks(panelWaitBegin, panelWaitEnd);
  display.setBusyWaitSliceHook(panelWaitSlice);
  return true;
}

static bool panelWaitSlice(int8_t, uint8_t) {
  if (panelWaiting && static_cast<int32_t>(millis() - panelWaitSince) > static_cast<int32_t>(kPanelStuckMs)) {
    rescueRestart("panel busy for 20 s");
  }
  return false;  // the SDK's own 1 ms delay
}

// Developer log (devlog.h): when each stage of the boot was done, logged
// once the page is up.
struct BootMarks {
  static constexpr int kMax = 12;
  const char* name[kMax];
  uint32_t at[kMax];
  int n = 0;
  void mark(const char* s) {
    if (n < kMax) {
      name[n] = s;
      at[n] = millis();
      n++;
    }
  }
  void log() const {
    if (!devlog::on()) return;
    char buf[200];
    size_t len = 0;
    for (int i = 0; i < n && len < sizeof buf - 1; i++) {
      const int w = snprintf(buf + len, sizeof buf - len, "%s%s %lu", i ? ", " : "", name[i], static_cast<unsigned long>(at[i]));
      if (w > 0) len += static_cast<size_t>(w);
    }
    buf[sizeof buf - 1] = 0;
    rahl_devlogf("boot timeline (ms since the app started): %s", buf);
  }
};
static BootMarks bootMarks;

static const char* evName(int ev) {
  switch (ev) {
    case RAHL_EV_NEXT:
      return "next";
    case RAHL_EV_PREV:
      return "prev";
    case RAHL_EV_MENU:
      return "menu";
    case RAHL_EV_UP:
      return "up";
    case RAHL_EV_DOWN:
      return "down";
    case RAHL_EV_SELECT:
      return "select";
    case RAHL_EV_BACK:
      return "back";
    case RAHL_EV_DIGIT:
      return "digit";
    case RAHL_EV_BOOKMARK:
      return "bookmark";
    case RAHL_EV_TAP:
      return "tap";
    case RAHL_EV_SWIPE:
      return "swipe";
    case RAHL_EV_SCROLL:
      return "scroll";
    default:
      return "?";
  }
}

// What the last redraw cost, for the developer log's latency line.
static uint32_t lastRenderMs = 0, lastPanelMs = 0;
static uint32_t touchDownMs = 0;

// ------------------------------------------------------------------ panel

static size_t frameBytes() { return display.getBufferSize(); }

// Push `planeBase` (and the gray masks when `gray`) to the panel.
static void show(bool full, bool gray) {
  uint8_t* fb = display.getFrameBuffer();
  memcpy(fb, planeBase, frameBytes());
#if RAHL_DEV_USB
  devShownGray = gray;
#endif
  const auto mode = full ? EInkDisplay::FULL_REFRESH : EInkDisplay::FAST_REFRESH;
  if (!gray) {
    display.displayBuffer(mode);
    return;
  }
  // Four tones: B/W base first (the page is readable at once), then the
  // gray pass lightens the masked pixels, then the controller's baseline is
  // put back to the B/W frame for the next differential update.
  if (!display.displayGrayscaleBase(freeink::GrayscaleMode::Overlay, mode)) {
    display.displayBuffer(mode);
    return;
  }
  display.copyGrayscaleBuffers(planeLsb, planeMsb);
  display.displayGrayBuffer();
  display.cleanupGrayscaleBuffers(planeBase);
}

void panel_message(const char* l1, const char* l2, const char* l3) {
  if (!planeBase) return;
  planesArePage = false;
  rahl_message(planeBase, rotation, l1, l2, l3);
  show(true, false);
}

// panel_message for callers that do not hold the reader lock while the
// prefetch task may be reading the card (the message reads the card's
// config). panel_message itself cannot lock: the panic handler calls it,
// perhaps with the lock held.
static void messageLocked(const char* l1, const char* l2, const char* l3) {
  if (!planeBase) return;
  planesArePage = false;
  {
    Locked lock;
    rahl_message(planeBase, rotation, l1, l2, l3);
  }
  show(true, false);
}

static bool panelHasGray() {
  const auto caps = display.grayscaleCapabilities(freeink::GrayscaleMode::Overlay);
  return caps.supported();
}

static void redraw(bool full, bool keepPrefetch) {
  const uint32_t t = millis();
  int kind;
  bool reading;
  {
    Locked lock;
    kind = rahl_render(reader, planeBase, planeLsb, planeMsb, rotation);
    if (kind < 0) {
      planesArePage = false;
      logf("render failed: %s", rahl_error());
      return;
    }
    reading = rahl_is_reading(reader) != 0;
  }
  planesArePage = reading;
  planesGray = kind == 0 && antialias;
  const uint32_t tRender = millis() - t;
  // The neighbouring pages render on the other core while the panel
  // refreshes here, so the next turn in either direction is a copy.
  // A tap still held for a double tap keeps the prefetch paused.
  if (inputHold) {
    if (!keepPrefetch) releasePrefetch();  // wakes it too
  } else if (reading && prefetchTask) {
    xTaskNotifyGive(prefetchTask);
  }
  show(full, kind == 0 && antialias);
  lastRenderMs = tRender;
  lastPanelMs = millis() - t - tRender;
  logf("refresh %s%s %lu ms (render %lu ms)", full ? "full" : "fast", kind == 0 ? " gray" : "",
       static_cast<unsigned long>(millis() - t), static_cast<unsigned long>(tRender));
}

// Core-pinned worker: on each notification, prefetch until the library has
// nothing left to do, one slice per lock hold. A slice draws or converts
// part of a neighbouring page and ends after 30 ms, or after the glyph it
// is on as soon as anyone waits for the lock (rahl_prefetch_pause), so a
// key press gets in even when its frame is cached; a page half drawn is
// picked up where it stopped, or finished by the render that needs it.
static void prefetchTaskFn(void*) {
  for (;;) {
    ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
    for (;;) {
      int more;
      xSemaphoreTake(readerLock, portMAX_DELAY);
      more = rahl_prefetch(reader);
      xSemaphoreGive(readerLock);
      if (!more) break;
      delay(1);
    }
  }
}

// ------------------------------------------------------------------- input

// Panel-native normalized touch (0..1 on the 800x480 scan) → portrait pixels.
static void touchToPortrait(float nx, float ny, int& x, int& y) {
  if (rotation == RAHL_ROT_CCW) {
    x = static_cast<int>(ny * PORTRAIT_W);
    y = static_cast<int>((1.0f - nx) * PORTRAIT_H);
  } else {
    x = static_cast<int>((1.0f - ny) * PORTRAIT_W);
    y = static_cast<int>(nx * PORTRAIT_H);
  }
  if (touchMirrorX) x = PORTRAIT_W - 1 - x;
  if (touchMirrorY) y = PORTRAIT_H - 1 - y;
  x = x < 0 ? 0 : (x >= PORTRAIT_W ? PORTRAIT_W - 1 : x);
  y = y < 0 ? 0 : (y >= PORTRAIT_H ? PORTRAIT_H - 1 : y);
}

struct Pending {
  int ev[8];
  int a[8];
  int b[8];
  int n = 0;
  void push(int e, int x = 0, int y = 0) {
    if (n < 8) {
      ev[n] = e;
      a[n] = x;
      b[n] = y;
      n++;
    }
  }
};

// ------------------------------------------------------------ input task
//
// The keys and the touch panel are read by their own task every 10 ms, so a
// press or a tap while the loop waits on the panel (a page turn is 0.5-3.5 s
// of render and refresh) is kept, not lost: InputManager only reports edges
// it sees on an update, and a tap that begins and ends between two updates
// was never seen. Each update with something in it becomes an InputFrame on
// a queue; the loop takes them in order, with the time they happened.
// After the task starts only it calls input.update(); the loop reads the
// frames (keys still held: the down mask of the last frame it took).

struct InputFrame {
  uint32_t ms;
  uint8_t pressed, released, down;  // button bit masks
  bool touchDown, touchUp, homeDown, homeTap, homeLong, swipe, tap;
  float tx, ty;          // touch down point
  float nx, ny, ex, ey;  // tap point, or swipe start and end
};
static QueueHandle_t inputQueue = nullptr;
static SemaphoreHandle_t inputGate = nullptr;  // held by the task while it polls
static TaskHandle_t inputTask = nullptr;
static volatile bool inputPaused = false;
static volatile uint32_t inputActivity = 0;      // counts polls that saw input
static volatile uint32_t inputDropped = 0;       // frames lost to a full queue
static volatile uint8_t inputLiveDown = 0;       // buttons down at the last poll
static bool powerHeld = false;                   // input task: power down since powerHeldSince
static uint32_t powerHeldSince = 0;

static void inputPoll() {
  input.update();
  InputFrame f{};
  f.ms = millis();
  for (uint8_t b = 0; b < 7; b++) {
    if (input.wasPressed(b)) f.pressed |= 1u << b;
    if (input.wasReleased(b)) f.released |= 1u << b;
    if (input.isPressed(b)) f.down |= 1u << b;
  }
  bool any = f.pressed || f.released;
#if FREEINK_CAP_TOUCH
  f.touchDown = input.wasTouchPressedAt(f.tx, f.ty);
  f.touchUp = input.wasTouchReleased();
  f.homeDown = input.wasHomeKeyPressed();
  f.homeTap = input.wasHomeKeyTapped();
  f.homeLong = input.wasHomeKeyLongPressed();
  f.swipe = input.wasSwipe(f.nx, f.ny, f.ex, f.ey);
  if (!f.swipe) f.tap = input.wasTouchTap(f.nx, f.ny);
  const bool edge = f.touchDown || f.touchUp || f.homeDown || f.homeTap || f.homeLong || f.swipe || f.tap;
  if (edge || input.wasTouchActivity()) inputActivity = inputActivity + 1;
  any = any || edge;
#endif
  if (f.pressed || f.released) inputActivity = inputActivity + 1;
  if (any && xQueueSend(inputQueue, &f, 0) != pdTRUE) inputDropped = inputDropped + 1;
  inputLiveDown = f.down;  // after the frame is queued
  // Power held 10 s: the loop is not listening (see rescueRestart).
  if (f.down & (1u << InputManager::BTN_POWER)) {
    if (!powerHeld) {
      powerHeld = true;
      powerHeldSince = f.ms;
    } else if (static_cast<int32_t>(f.ms - powerHeldSince) >= static_cast<int32_t>(kPowerRescueMs)) {
      rescueRestart("power key held 10 s");
    }
  } else {
    powerHeld = false;
  }
}

static void inputTaskFn(void*) {
  for (;;) {
    xSemaphoreTake(inputGate, portMAX_DELAY);
    if (!inputPaused) inputPoll();
    xSemaphoreGive(inputGate);
    vTaskDelay(pdMS_TO_TICKS(10));
  }
}

static void startInputTask() {
  inputQueue = xQueueCreate(32, sizeof(InputFrame));
  inputGate = xSemaphoreCreateMutex();
  // Above the loop (priority 1) on the loop's core, so it gets its turn
  // while the loop renders or waits on the panel.
  xTaskCreatePinnedToCore(inputTaskFn, "input", 4096, nullptr, 3, &inputTask, CONFIG_ARDUINO_RUNNING_CORE);
}

// Stop polling (before the touch panel and the keys go down for sleep);
// returns once a poll in progress is over.
static void inputPause() {
  if (!inputTask) return;
  xSemaphoreTake(inputGate, portMAX_DELAY);
  inputPaused = true;
  xSemaphoreGive(inputGate);
}

// Poll again, forgetting anything queued before the pause.
static void inputResume() {
  if (!inputTask) return;
  xSemaphoreTake(inputGate, portMAX_DELAY);
  xQueueReset(inputQueue);
  powerHeld = false;  // a hold that began before the pause starts over
  inputPaused = false;
  xSemaphoreGive(inputGate);
}

// Milliseconds from `since` to `now`, signed: a press time taken by the
// input task can be a little after the loop's `now`, and millis() wraps.
static int32_t msSince(uint32_t since, uint32_t now) { return static_cast<int32_t>(now - since); }

// Buttons down as of the last frame the loop took: in step with the press
// times collect() keeps (a later press still queued does not count yet).
static uint8_t seenDown = 0;
static bool keyDown(uint8_t b) { return (seenDown >> b) & 1u; }

// Turn one frame's edges into reader events. Returns true when the power
// key asks for sleep. `at[]` gets each event's time.
static bool collect(const InputFrame& f, Pending& out, uint32_t* at) {
  const uint32_t now = f.ms;
  const int before = out.n;
  bool sleepNow = false;
  seenDown = f.down;
  const auto pressed = [&](uint8_t b) { return (f.pressed >> b) & 1u; };
  const auto released = [&](uint8_t b) { return (f.released >> b) & 1u; };

  // Developer log: every edge the driver reports, as it reports it, so a
  // press that went nowhere (or a tap the driver never resolved) shows.
  if (devlog::on()) {
    static const char* const kKeys[] = {"back", "confirm", "left", "right", "left side", "right side", "power"};
    const uint32_t late = millis() - f.ms;
    for (uint8_t b = 0; b < 7; b++) {
      if (pressed(b)) rahl_devlogf("key %s down (%lu ms ago)", kKeys[b], static_cast<unsigned long>(late));
      if (released(b)) rahl_devlogf("key %s up (%lu ms ago)", kKeys[b], static_cast<unsigned long>(late));
    }
#if FREEINK_CAP_TOUCH
    if (f.touchDown) {
      touchDownMs = now;
      int x, y;
      touchToPortrait(f.tx, f.ty, x, y);
      rahl_devlogf("touch down %d,%d (%lu ms ago)", x, y, static_cast<unsigned long>(late));
    }
    if (f.touchUp) rahl_devlogf("touch up after %lu ms", static_cast<unsigned long>(now - touchDownMs));
    if (f.homeDown) rahl_devlogf("home pad down");
#endif
  }

  // Power: act on the release of a press seen here (the one-second hold
  // fallback is in checkHolds). A press that was already down when the
  // page came back (the one that woke the reader, or another while it
  // woke: a wake takes seconds, and a second press is the natural "did it
  // hear me?") is not a request; it is over once the key is up.
  if (pressed(InputManager::BTN_POWER)) {
    if (powerIgnoreUntilRelease) {
      logf("power key ignored: pressed while waking");
    } else {
      lastPowerPress = now ? now : 1;
    }
  }
  if (released(InputManager::BTN_POWER)) {
    if (lastPowerPress) sleepNow = true;
    lastPowerPress = 0;
    powerIgnoreUntilRelease = false;
  }

  // Side keys: Left (BTN_UP) turns forward, Right (BTN_DOWN) back; the
  // reader applies the direction setting and moves list cursors itself.
#if FREEINK_DEVICE_PICCO
  // One rocker on the right edge: down goes on, up goes back.
  if (pressed(InputManager::BTN_DOWN)) out.push(RAHL_EV_NEXT);
  if (pressed(InputManager::BTN_UP)) out.push(RAHL_EV_PREV);
#else
  if (pressed(InputManager::BTN_UP)) out.push(RAHL_EV_NEXT);
  if (pressed(InputManager::BTN_DOWN)) out.push(RAHL_EV_PREV);
#endif
  // Bottom cluster (X4 Classic, X4 and X3): Left/Right page too so a
  // one-handed grip works either way; Confirm selects / opens the menu.
  if (pressed(InputManager::BTN_LEFT)) out.push(RAHL_EV_NEXT);
  if (pressed(InputManager::BTN_RIGHT)) out.push(RAHL_EV_PREV);
  if (pressed(InputManager::BTN_CONFIRM)) out.push(RAHL_EV_SELECT);
  // Back: short = back, held one second = toggle bookmark (fires once,
  // while held from checkHolds, or here when the release shows the hold).
  if (pressed(InputManager::BTN_BACK)) {
    lastBackPress = now ? now : 1;
    backLongFired = false;
  }
  if (released(InputManager::BTN_BACK)) {
    if (lastBackPress && !backLongFired) out.push(msSince(lastBackPress, now) >= 1000 ? RAHL_EV_BOOKMARK : RAHL_EV_BACK);
    lastBackPress = 0;
  }

#if FREEINK_CAP_TOUCH
  // Capacitive Home pad (X4 Pro): tap = menu, hold = bookmark.
  if (f.homeTap) out.push(RAHL_EV_MENU);
  if (f.homeLong) out.push(RAHL_EV_BOOKMARK);
  if (f.swipe) {
    int x0, y0, x1, y1;
    touchToPortrait(f.nx, f.ny, x0, y0);
    touchToPortrait(f.ex, f.ey, x1, y1);
    const int dx = x1 - x0, dy = y1 - y0;
    if (abs(dx) >= abs(dy)) {
      out.push(RAHL_EV_SWIPE, dx);
    } else {
      out.push(RAHL_EV_SCROLL, dy < 0 ? 1 : 0);
    }
    logf("swipe (%d,%d)->(%d,%d)", x0, y0, x1, y1);
  } else if (f.tap) {
    int x, y;
    touchToPortrait(f.nx, f.ny, x, y);
    out.push(RAHL_EV_TAP, x, y);
    logf("tap %d,%d (raw %.3f,%.3f)", x, y, f.nx, f.ny);
  }
#endif
  for (int i = before; i < out.n; i++) at[i] = f.ms;
  return sleepNow;
}

// Keys still held: power for a second sleeps (for a driver that reports
// the press edge only), Back for a second toggles the bookmark.
static bool checkHolds(Pending& out, uint32_t* at) {
  const uint32_t now = millis();  // after the frames were taken
  if (lastBackPress && !backLongFired && keyDown(InputManager::BTN_BACK) && msSince(lastBackPress, now) >= 1000) {
    backLongFired = true;
    if (out.n < 8) at[out.n] = now;
    out.push(RAHL_EV_BOOKMARK);
  }
  if (powerIgnoreUntilRelease && !keyDown(InputManager::BTN_POWER) && !powerKeyDown()) {
    powerIgnoreUntilRelease = false;
  }
  if (lastPowerPress && msSince(lastPowerPress, now) >= 1000 && keyDown(InputManager::BTN_POWER)) {
    lastPowerPress = 0;
    return true;
  }
  return false;
}

// ------------------------------------------------------------- clock, net

// The system clock (set from the RTC at boot and from the network when it
// syncs), or 0 while it was never set.
static int64_t clockNow() {
  const int64_t t = static_cast<int64_t>(time(nullptr));
#if RAHL_DEV_USB
  if (t >= rahl_time_floor() - 86400) return t + devClockOffset;
#endif
  return t >= rahl_time_floor() - 86400 ? t : 0;
}

static int batteryPercent() {
  uint16_t pct = 0;
  return battery.readPercentageChecked(pct) ? static_cast<int>(pct) : -1;
}

// Tell the library the time (every second) and the battery (every minute).
static void pushTime(bool withBattery) {
  const int b = withBattery ? batteryPercent() : -2;
  Locked lock;
  rahl_set_time(reader, clockNow());
  if (b != -2) rahl_set_battery(reader, b);
}

static bool usbPresent();
static void redraw(bool full, bool keepPrefetch = false);

// The library's time zone, for the developer log's wall-clock stamps.
// Under the reader lock.
static void syncLogZone() {
  char posix[96];
  rahl_zone_posix(reader, posix, sizeof posix);
  devlog::setZone(posix);
}

// Download progress: the "updating" screen's bar, every few seconds (a
// panel refresh costs about a second of the download).
static void installProgress(size_t done, size_t total) {
  static uint32_t last = 0;
  if (millis() - last < 4000 && done < total) return;
  last = millis();
  int res;
  {
    Locked lock;
    res = rahl_reply_progress(reader, done, total);
  }
  if (res & RAHL_RESULT_REDRAW) redraw(false);
}

// "key=value" lines of /v1/time.
static void timeFields(char* body, int64_t* unix, char* tz, size_t tzCap, char* posix, size_t posixCap) {
  for (char* line = strtok(body, "\n"); line; line = strtok(nullptr, "\n")) {
    char* eq = strchr(line, '=');
    if (!eq) continue;
    *eq = 0;
    const char* v = eq + 1;
    if (!strcmp(line, "unix")) *unix = strtoll(v, nullptr, 10);
    if (!strcmp(line, "tz")) snprintf(tz, tzCap, "%s", v);
    if (!strcmp(line, "posix")) snprintf(posix, posixCap, "%s", v);
  }
}

// The signed manifest of the newest release for this device.
static int fetchManifest(char* buf, size_t cap, size_t* len, char* why, size_t whyCap) {
  char path[96];
  snprintf(path, sizeof path, "/v1/manifest/%s/stable?build=%lu", kDeviceId,
           static_cast<unsigned long>(rahl_version(nullptr, 0)));
  return net::get(path, buf, cap, len, why, whyCap);
}

// Do one request and answer it; returns the answer's RAHL_RESULT_* bits.
// An installed update restarts the device and never returns.
static int doRequest(int req, bool background) {
  static char buf[4096];
  char why[160] = {0};
  char ssid[40] = {0}, pass[72] = {0};
  int has;
  {
    Locked lock;
    has = rahl_wifi_target(reader, ssid, sizeof ssid, pass, sizeof pass);
  }
  auto fail = [](const char* w) {
    Locked lock;
    return rahl_reply_failed(reader, w);
  };
  if (req == RAHL_REQ_SCAN) {
    if (net::scan(buf, sizeof buf) < 0) return fail("Wi-Fi could not look for networks.");
    Locked lock;
    return rahl_reply_networks(reader, buf);
  }
  // One app slot (BOOX Picco): the running build cannot replace itself. The
  // reader says so itself; this ends its background check.
  if ((req == RAHL_REQ_CHECK || req == RAHL_REQ_INSTALL) && !ota::canInstall()) {
    return fail("This reader is updated over its USB cable, from a computer.");
  }
  if (!has) return fail("No Wi-Fi network is set up.");
  if (!net::join(ssid, pass, why, sizeof why)) return fail(why);
  switch (req) {
    case RAHL_REQ_JOIN: {
      Locked lock;
      return rahl_reply_joined(reader);
    }
    case RAHL_REQ_SYNC: {
      const int64_t before = clockNow();
      const uint32_t t0 = millis();
      int64_t now = net::sntpTime(8000);
      char tz[64] = {0}, posix[80] = {0};
      int zoneAuto;
      {
        Locked lock;
        zoneAuto = rahl_zone_auto(reader);
      }
      // The server's clock when NTP is blocked; its time-zone guess when
      // the zone is automatic.
      if (zoneAuto || now == 0) {
        size_t len = 0;
        if (net::get("/v1/time", buf, sizeof buf, &len, why, sizeof why) == 200) {
          int64_t unix = 0;
          timeFields(buf, &unix, tz, sizeof tz, posix, sizeof posix);
          if (now == 0 && unix >= rahl_time_floor()) {
            now = unix;
            struct timeval tv = {static_cast<time_t>(now), 0};
            settimeofday(&tv, nullptr);
          }
        }
      }
      if (now == 0) return fail("No time server answered.");
      // How far the clock the RTC kept had drifted since it was last set.
      if (before > 0) {
        logf("clock: moved by %+lld s against the RTC", static_cast<long long>(now - (before + (millis() - t0) / 1000)));
      }
      // The minute's wakes and the next boot take the time from the RTC: a
      // time that did not reach it is not set (one retry for a bus glitch).
      if (rtcclock::present() && !rtcclock::set(now) && !rtcclock::set(now)) {
        return fail("The clock chip did not take the time; try again.");
      }
      Locked lock;
      const int res = rahl_reply_time(reader, now, tz, posix);
      syncLogZone();
      return res;
    }
    case RAHL_REQ_CHECK: {
      size_t len = 0;
      const int code = fetchManifest(buf, sizeof buf, &len, why, sizeof why);
      if (code == 404) return fail("The update server has no release for this reader yet.");
      if (code != 200) return fail(why);
      Locked lock;
      return rahl_reply_manifest(reader, reinterpret_cast<const uint8_t*>(buf), len);
    }
    case RAHL_REQ_INSTALL: {
      const int pct = batteryPercent();
      if (!usbPresent() && pct >= 0 && pct < 25) return fail("Charge the reader to 25% or more (or plug it in) first.");
      bool known;
      {
        Locked lock;
        known = rahl_update_file(reader, nullptr, 0, nullptr, nullptr) != 0;
      }
      if (!known) {
        // After a restart the app remembers the version it found, not the
        // signed manifest: fetch and check that again first.
        size_t len = 0;
        const int code = fetchManifest(buf, sizeof buf, &len, why, sizeof why);
        if (code == 404) return fail("The update server has no release for this reader yet.");
        if (code != 200) return fail(why);
        int res = 0, ready;
        {
          Locked lock;
          ready = rahl_take_manifest(reader, reinterpret_cast<const uint8_t*>(buf), len, &res);
        }
        if (!ready) return res;
      }
      if (!ota::install(reader, background ? nullptr : installProgress, background, why, sizeof why)) return fail(why);
      net::off();
      {
        Locked lock;
        rahl_save(reader);
        rahl_log_flush(true);
      }
      if (!background) messageLocked("UPDATE INSTALLED", "Restarting into the new version.", nullptr);
      delay(300);
      // Woken while it installed (the upkeep runs behind the sleep screen):
      // the new build comes up on the page rather than back to sleep.
      if (background && wakeRequested()) ota::wakeAfterInstall();
      esp_restart();
    }
    default:
      return 0;
  }
}

// Serve the app's requests until none is left (joining leads to setting
// the clock, the upkeep's clock to its update check), then switch Wi-Fi
// off. Upkeep answers change no screen, so nothing is drawn for them.
static void serveRequests(bool background) {
  bool any = false;
  for (;;) {
    int req;
    {
      Locked lock;
      // The upkeep gives way to the power key; what it still had queued is
      // dropped (the next one is due in six hours, see rahl_upkeep_at).
      if (background && wakeRequested()) {
        while (rahl_take_request(reader) != RAHL_REQ_NONE) {
        }
        logf("upkeep stopped: the power key");
        break;
      }
      req = rahl_take_request(reader);
    }
    if (req == RAHL_REQ_NONE) break;
    any = true;
    logf("request %d%s", req, background ? " (upkeep)" : "");
    const int res = doRequest(req, background);
    pushTime(false);
    if (!background && (res & RAHL_RESULT_REDRAW)) redraw((res & RAHL_RESULT_FULL) != 0);
  }
  if (any) net::off();
}

// Daily upkeep: set the clock, check for an update (and install it when
// updates are automatic), with Wi-Fi on for a minute at most. A press of
// the power key (watched by the caller) stops it where it is.
static void upkeep() {
  upkeepTried = true;
  const uint32_t t = millis();
  const int before = devlog::on() ? batteryPercent() : -1;
  {
    Locked lock;
    rahl_start_upkeep(reader);
  }
  net::setCancel(wakeRequested);
  serveRequests(true);
  net::setCancel(nullptr);
  if (devlog::on()) {
    rahl_devlogf("upkeep: %s after %lu ms, battery %d%% -> %d%%", wakeRequested() ? "stopped" : "done",
                  static_cast<unsigned long>(millis() - t), before, batteryPercent());
  }
}

// ------------------------------------------------------------------- power

static bool usbPresent() {
  bool known = false;
  const bool present = battery.isExternalPowerPresent(&known);
  if (known) return present;
  // X4 Pro / Classic: only the charger STAT line (GPIO21) is wired, so a
  // full battery on a cable reads as "not present". The boot-time key hold
  // is the fallback path to the USB drive.
  return battery.isCharging();
}

static void applyFrontlight() {
  if (!frontlight.present()) return;
  int bri, warm;
  {
    Locked lock;
    bri = rahl_get(reader, RAHL_GET_BRIGHTNESS);
    warm = rahl_get(reader, RAHL_GET_WARMTH);
  }
  if (bri <= 0) {
    frontlight.off();
    return;
  }
  if (frontlight.hasColorTemperature()) frontlight.setColorTemperature(static_cast<uint8_t>(warm));
  frontlight.setBrightness(static_cast<uint8_t>(bri));
}

// Draw the sleep screen for the time `t` (0: not set): the clock or a
// hadith card, or the page when there is neither. Returns the kind drawn
// (bit 4: the clock), or -1 when nothing could be drawn.
static int showSleepScreen(int64_t t) {
  int kind;
  planesArePage = false;
  {
    Locked lock;
    rahl_set_time(reader, t);
    kind = rahl_sleep_screen(reader, planeBase, planeLsb, planeMsb, rotation);
    if (kind < 0) {
      // No card: leave the page on the panel, not whatever prompt was up.
      const int k = rahl_render(reader, planeBase, planeLsb, planeMsb, rotation);
      if (k >= 0) kind = k;  // not the clock (no 4 bit)
    }
  }
  if (kind >= 0) show(true, (kind & 3) == 0 && antialias);
  return kind;
}

// ---------------------------------------------------------------- wake frame

// The page as it was on the panel when the reader went to sleep, kept in
// memory and on the card under its rahl_wake_key (with this firmware
// image, the turn and the tones mixed in). A wake whose key still matches
// puts it straight back up, before the reader has loaded a font or drawn
// a glyph: the panel starts changing within a second of the press.
static constexpr const char* kWakeFile = "/rahl/wake.bin";
static constexpr char kWakeMagic[4] = {'M', 'W', 'K', '1'};

struct WakeHeader {
  char magic[4];
  uint32_t size;  // bytes per plane
  uint64_t key;
  uint8_t gray;  // base, lsb and msb, shown in four tones (else the base only)
  uint8_t pad[7];
};

static uint8_t* wakeBuf = nullptr;  // the header, then the planes
static uint64_t wakeKept = 0;       // the key of the frame in wakeBuf (0: none)
static bool wakeOnCard = true;      // the card holds that frame too

static bool wakeAlloc() {
  if (!wakeBuf) {
    wakeBuf = static_cast<uint8_t*>(
        heap_caps_malloc(sizeof(WakeHeader) + 3 * EInkDisplay::MAX_BUFFER_SIZE, MALLOC_CAP_SPIRAM));
  }
  return wakeBuf != nullptr;
}

// Under the reader lock. 0 off the page.
static uint64_t wakeKeyLocked() {
  uint64_t h = rahl_wake_key(reader);
  if (!h) return 0;
  // FNV-1a over what the library does not know.
  auto mix = [&h](uint8_t b) {
    h ^= b;
    h *= 0x100000001b3ULL;
  };
  for (const uint8_t b : esp_app_get_description()->app_elf_sha256) mix(b);
  mix(static_cast<uint8_t>(rotation));
  mix(antialias ? 1 : 0);
  mix(panelHasGray() ? 1 : 0);
  return h ? h : 1;
}

// At sleep, under the reader lock, before the sleep screen replaces it:
// keep the page that is up, in memory (writeWakeFrame puts it on the card
// behind the sleep screen).
static void keepWakeFrame() {
  wakeKept = 0;
  wakeOnCard = true;
  if (!planesArePage || !wakeAlloc()) return;
  const uint64_t key = wakeKeyLocked();
  if (!key) return;
  const uint32_t n = frameBytes();
  const uint8_t gray = planesGray ? 1 : 0;
  WakeHeader old{};
  wakeOnCard =
      x4_file_read(kWakeFile, 0, reinterpret_cast<uint8_t*>(&old), sizeof old) == static_cast<int>(sizeof old) &&
      memcmp(old.magic, kWakeMagic, 4) == 0 && old.key == key && old.size == n && old.gray == gray;
  auto* h = reinterpret_cast<WakeHeader*>(wakeBuf);
  memset(h, 0, sizeof *h);
  memcpy(h->magic, kWakeMagic, 4);
  h->size = n;
  h->key = key;
  h->gray = gray;
  uint8_t* p = wakeBuf + sizeof *h;
  memcpy(p, planeBase, n);
  if (gray) {
    memcpy(p + n, planeLsb, n);
    memcpy(p + 2 * n, planeMsb, n);
  }
  wakeKept = key;
}

// Under the reader lock: the kept frame onto the card, unless it holds it
// already (the page has not moved since the last sleep).
static void writeWakeFrame() {
  if (!wakeKept || wakeOnCard) return;
  wakeOnCard = true;
  const auto* h = reinterpret_cast<const WakeHeader*>(wakeBuf);
  const uint32_t total = sizeof *h + h->size * (h->gray ? 3 : 1);
  const uint32_t t = millis();
  if (x4_file_write(kWakeFile, wakeBuf, total) == 0) {
    logf("wake frame: %lu KiB saved in %lu ms", static_cast<unsigned long>(total / 1024),
         static_cast<unsigned long>(millis() - t));
  } else {
    logf("wake frame: could not be saved");
    SdMan.remove(kWakeFile);
  }
}

// The kept page back on the panel, when it is the page the reader would
// draw now. False when there is none or it no longer matches: render.
static bool showWakeFrame() {
  if (!wakeAlloc()) return false;
  const uint32_t n = frameBytes();
  auto* h = reinterpret_cast<WakeHeader*>(wakeBuf);
  {
    Locked lock;
    const uint64_t key = wakeKeyLocked();
    if (!key) return false;
    if (wakeKept != key) {
      // A boot: from the card.
      wakeKept = 0;
      if (x4_file_read(kWakeFile, 0, wakeBuf, sizeof *h) != static_cast<int>(sizeof *h) ||
          memcmp(h->magic, kWakeMagic, 4) != 0 || h->key != key || h->size != n) {
        return false;
      }
      const uint32_t body = n * (h->gray ? 3 : 1);
      if (x4_file_read(kWakeFile, sizeof *h, wakeBuf + sizeof *h, body) != static_cast<int>(body)) return false;
      wakeKept = key;
      wakeOnCard = true;
    }
  }
  const uint8_t* p = wakeBuf + sizeof *h;
  memcpy(planeBase, p, n);
  planesGray = h->gray != 0;
  if (planesGray) {
    memcpy(planeLsb, p + n, n);
    memcpy(planeMsb, p + 2 * n, n);
  }
  planesArePage = true;
  // The neighbouring pages render on the other core while the panel
  // refreshes, as after a redraw.
  if (prefetchTask) xTaskNotifyGive(prefetchTask);
  const uint32_t t = millis();
  show(true, planesGray);
  logf("wake frame: page up in %lu ms, nothing rendered", static_cast<unsigned long>(millis() - t));
  return true;
}

// ------------------------------------------------------------------ sleep

// The deep-sleep timer runs on the chip's RC oscillator: wake a second
// after the minute, so a timer running a little fast still lands past it
// (an early wake costs another boot to sleep out the rest).
static constexpr uint64_t kWakeMarginUs = 1000000ULL;

// Sleep until the power key, the clock's next minute or the next upkeep.
// Returns only when the reader is woken before it gets there: by a press
// once the sleep screen is up, or during the upkeep behind it (which stops
// for it). When the power key asked for this sleep (`keyAsked`), that
// press and any while the sleep screen goes up are the same request. The
// caller puts the page back (backToPage).
static void goToSleep(const char* why, bool keyAsked) {
  // The keys are watched by the sleep code from here (the power key's
  // interrupt); the touch panel goes down with the rest.
  inputPause();
  pushTime(true);
  if (devlog::on()) devlog::vitals("sleep", prefetchTask, batteryPercent(), battery.readMillivolts(), usbPresent());
  int due, wantClock, wantProgress;
  {
    Locked lock;
    due = rahl_upkeep_due(reader) && !upkeepTried;
    wantClock = rahl_get(reader, RAHL_GET_SLEEP_CLOCK) == 1;
    wantProgress = rahl_get(reader, RAHL_GET_SLEEP_PROGRESS) == 1;
    logf("sleep (%s), page %u", why, rahl_page(reader));
    bool stale;
    {
      devlog::Stage stage("state save");
      stale = rahl_save(reader) == 1;
    }
    // Before the sleep screen replaces it: the page, for a quick wake. Not
    // when the save brought the saved state back: the panel shows the old.
    devlog::Stage stage("wake frame keep");
    if (stale) {
      wakeKept = 0;
      wakeOnCard = true;
    } else {
      keepWakeFrame();
    }
  }
  if (frontlight.present()) frontlight.off();
  // A sleep the user did not ask for gives way to any press at once.
  if (!keyAsked) watchPowerKey(true);
  // The sleep screen goes up at once and the daily upkeep runs behind it
  // (a clock that is not set yet shows a card until the upkeep sets it).
  // `drawn` is the minute the face shows; the clock's wakes move on from it.
  int64_t drawn = clockNow();
  int kind = showSleepScreen(drawn);
  if (keyAsked) {
    // Up now, and for 50 ms on end (a release bounces, and each bounce
    // reads as a press): from here a press wakes it. A key down for ten
    // seconds is stuck.
    const uint32_t t = millis();
    uint32_t up = t;
    while (millis() - t < 10000) {
      if (powerKeyDown()) {
        up = millis();
      } else if (millis() - up >= 50) {
        break;
      }
      delay(5);
    }
    watchPowerKey(true);
  }
  {
    Locked lock;
    devlog::Stage stage("wake frame write", 1500);
    writeWakeFrame();
  }
  bool corrected = false;  // the upkeep may have moved the clock under the face
  if (due && !wakeRequested()) {
    upkeep();
    pushTime(true);
    {
      Locked lock;
      rahl_save(reader);  // the try: a failing upkeep waits before the next
    }
    // The clock set for the first time: the clock face can show, and the
    // reading progress gains its days and finishing date.
    if (drawn == 0 && clockNow() != 0 && (wantClock || wantProgress) && !wakeRequested()) {
      drawn = clockNow();
      const int k = showSleepScreen(drawn);
      if (k >= 0) kind = k;
    } else {
      corrected = true;
    }
  }
  if (wakeRequested()) {
    logf("power key before sleeping: awake again");
    return;
  }
  const bool clock = kind >= 0 && (kind & 4) != 0;
  rahl_prefetch_pause(1);  // the prefetch stops after its current step
  xSemaphoreTake(readerLock, portMAX_DELAY);  // held to the end: deep sleep follows
  rahl_prefetch_pause(0);
  // A build on trial has now drawn its screens: keep it.
  ota::markHealthy();
  const int64_t now = clockNow();
  // What wakes the device besides the power key: the clock's next minute,
  // or the next upkeep (a day after the clock was set; six hours after a
  // try that failed) while a hadith shows.
  const int64_t upkeepAt = rahl_upkeep_at(reader);
  rtcclock::State st{};
  st.isClock = clock ? 1 : 0;
  st.rotation = static_cast<uint8_t>(rotation);
  st.gray = antialias && panelHasGray();
  st.blobLen = static_cast<uint16_t>(rahl_clock_blob(reader, st.blob, sizeof st.blob));
  st.shown = drawn / 60 * 60;
  st.upkeepAt = (upkeepAt > 0 && now > 0) ? (upkeepAt > now + 60 ? upkeepAt : now + 60) : INT64_MAX;
  // The upkeep may have corrected the clock under the face: the first wake
  // redraws all of it.
  if (clock && corrected) st.shown = 0;
  int64_t wakeIn = 0;
  if (clock && now > 0 && st.blobLen > 0) {
    wakeIn = (now / 60 + 1) * 60 - now;
  } else if (st.upkeepAt != INT64_MAX) {
    wakeIn = st.upkeepAt - now;
  }
  if (wakeIn > 0) {
    rtcclock::save(st);
    esp_sleep_enable_timer_wakeup(static_cast<uint64_t>(wakeIn) * 1000000ULL + kWakeMarginUs);
    logf("next wake in %lld s (%s), upkeep in %lld s", static_cast<long long>(wakeIn), clock ? "clock" : "upkeep",
         static_cast<long long>(st.upkeepAt == INT64_MAX ? -1 : st.upkeepAt - now));
  } else {
    rtcclock::clear();
    // Nothing to wake for: no timer either (one may be left armed by a
    // sleep that was called off at the last moment).
    esp_sleep_disable_wakeup_source(ESP_SLEEP_WAKEUP_TIMER);
  }
  rahl_log_flush(true);
  // The last moment the reader can simply carry on.
  if (wakeRequested()) {
    xSemaphoreGive(readerLock);
    logf("power key before sleeping: awake again");
    return;
  }
  // For the next boot's developer log: how long the sleep lasts and what
  // it costs the battery.
  devlog::noteSleep(now, devlog::on() ? batteryPercent() : -1);
  display.deepSleep();
  SdMan.shutdown();
  input.prepareForDeepSleep();
  watchPowerKey(false);
  // A press in these last milliseconds: the panel and the card are down
  // already, so a restart (whose boot ignores the key's release).
  if (powerKeyPressed || powerKeyDown()) esp_restart();
  // The board stays powered through sleep (holdPowerLatch), so the light's
  // pins are parked low and held, not left to float (begin() releases them).
  frontlight.prepareForDeepSleep();
  holdPowerLatch();
  freeink::PowerManager::powerDownRailsForSleep();
  freeink::PowerManager::deepSleepUntilPowerButton();
}

// goToSleep came back: the reader was woken before it slept. The page goes
// back up as after a wake.
static void backToPage() {
  watchPowerKey(false);
  rtcclock::clear();
  esp_sleep_disable_wakeup_source(ESP_SLEEP_WAKEUP_TIMER);
  usbPromptSince = 0;  // a USB prompt that was up is gone with the sleep screen
  applyFrontlight();
  if (!showWakeFrame()) redraw(true);
  lastActivity = millis();
  powerIgnoreUntilRelease = powerKeyDown();
  lastPowerPress = lastBackPress = 0;
  inputResume();
}

// A timer wake while the clock shows: move it on and sleep again, without
// the card, the reader or the touch panel (a second or so awake). The face
// is drawn from the settings saved in RTC memory and the type embedded in
// the firmware. Returns only when this wake needs a full boot (the daily
// upkeep, or no saved state).
static void clockWake() {
  if (esp_sleep_get_wakeup_cause() != ESP_SLEEP_WAKEUP_TIMER) return;
  rtcclock::State st;
  if (!rtcclock::load(st)) return;
  // The power key, pressed as the timer fired or during this wake (a
  // second, a few on the hour): the user wants the reader, so a full boot
  // rather than sleep through the press. Watched from here on, through an
  // upkeep's boot too (which then stops the upkeep and shows the page).
  const int8_t keyPin = BoardConfig::ACTIVE.input.power;
  if (keyPin >= 0) {
    pinMode(keyPin, BoardConfig::ACTIVE.input.powerActiveHigh ? INPUT_PULLDOWN : INPUT_PULLUP);
    if (powerKeyDown()) return;
  }
  watchPowerKey(true);
  int64_t now = rtcclock::syncSystem();
  st.wakes++;
  if (now <= 0) {
    // The RTC did not answer: the chip's own clock (kept through deep
    // sleep, drifting a little) stands in for this minute. Not a full boot:
    // that would wake the reader onto its page. When that time is not
    // plausible either, the upkeep's boot (no page) sets the clock and puts
    // the sleep screen back.
    st.rtcFails++;
    now = static_cast<int64_t>(time(nullptr));
    if (now < rahl_time_floor() || now < st.shown) {
      rtcclock::save(st);  // the counts, for the boot's log
      upkeepWake = true;
      return;
    }
  }
  if (now >= st.upkeepAt || !st.isClock) {
    rtcclock::save(st);
    upkeepWake = true;
    return;
  }
  const int64_t minute = now / 60 * 60;
  if (minute != st.shown) {
    planeBase = static_cast<uint8_t*>(heap_caps_malloc(EInkDisplay::MAX_BUFFER_SIZE, MALLOC_CAP_SPIRAM));
    planeLsb = static_cast<uint8_t*>(heap_caps_malloc(EInkDisplay::MAX_BUFFER_SIZE, MALLOC_CAP_SPIRAM));
    planeMsb = static_cast<uint8_t*>(heap_caps_malloc(EInkDisplay::MAX_BUFFER_SIZE, MALLOC_CAP_SPIRAM));
    uint8_t* oldBase = static_cast<uint8_t*>(heap_caps_malloc(EInkDisplay::MAX_BUFFER_SIZE, MALLOC_CAP_SPIRAM));
    if (!planeBase || !planeLsb || !planeMsb || !oldBase) return;  // a full boot sorts it out
    setUpPanelController();
    display.begin();
    const bool full = st.ticks >= 59 || rahl_clock_needs_full(st.blob, st.blobLen, st.shown, minute) != 0;
    if (full) {
      const int kind = rahl_clock_face(st.blob, st.blobLen, minute, batteryPercent(), planeBase, planeLsb, planeMsb, st.rotation);
      if (kind >= 0) show(true, kind == 0 && st.gray);
      st.ticks = 0;
    } else if (rahl_clock_minute(st.blob, st.blobLen, st.shown, minute, oldBase, planeBase, st.rotation) == 0) {
      // The controller's "previous frame" is the old time box and its "next"
      // the new one, white elsewhere in both, and only the time box's window
      // is refreshed: the rest of the face, grays and all, is not driven at
      // all. (A whole-panel fast update drives the pixels both frames hold
      // as white toward white: on the UC8179 the face wore away a little
      // each minute until only the time was left.) displayWindow, not
      // displayBuffer: after a reset the SSD1677 driver turns the first
      // displayBuffer into a non-differential clean, and skipInitialResync
      // does not reach that flag; its window path always diffs.
      uint16_t wx = 0, wy = 0, ww = 0, wh = 0;
      if (rahl_clock_window(st.blob, st.blobLen, st.rotation, &wx, &wy, &ww, &wh) != 0 || ww == 0 || wh == 0) {
        wx = 0;
        wy = 0;
        ww = display.getDisplayWidth();
        wh = display.getDisplayHeight();
      }
      display.cleanupGrayscaleBuffers(oldBase);
      display.skipInitialResync();
      memcpy(display.getFrameBuffer(), planeBase, frameBytes());
      display.displayWindow(wx, wy, ww, wh);
      st.ticks++;
    }
    display.deepSleep();
    st.shown = minute;
  }
  // How long this wake kept the chip up (from the app's start; the ROM and
  // the bootloader add a little), for the next full boot's log.
  const uint32_t awake = millis();
  st.awakeMsTotal += awake;
  if (awake > st.awakeMsMax) st.awakeMsMax = awake;
  rtcclock::save(st);
  // A restart, not a return: the display is set up already. The boot that
  // follows ignores the key's release.
  if (wakeRequested()) esp_restart();
  watchPowerKey(false);
  const int64_t wakeIn = st.shown + 60 - now;
  esp_sleep_enable_timer_wakeup(static_cast<uint64_t>(wakeIn > 0 ? wakeIn : 1) * 1000000ULL + kWakeMarginUs);
  holdPowerLatch();  // setup's holdPowerRails() released it
  freeink::PowerManager::powerDownRailsForSleep();
  freeink::PowerManager::deepSleepUntilPowerButton();
}

// ------------------------------------------------------------------- USB

#if FREEINK_CAP_USB_MSC
// Hand the card to the host until it ejects or the cable goes; then reboot
// (the pack and state are re-read, and the serial console comes back).
static void usbDrive() {
  inputPause();  // the power key is read here, below
  xSemaphoreTake(readerLock, portMAX_DELAY);  // held to the restart: the host owns the card
  logf("usb drive: handing the card to the host");
  if (reader) rahl_save(reader);
  rahl_log_flush(true);
  rahl_log_pause(true);
  panel_message("USB DRIVE", "The card is open on the computer: quran holds the pack, rahl the settings and log.",
                "Eject or unplug to go back to reading.");
  auto* dev = SdMan.detachFilesystemForRawAccess();
  if (!dev || !usbMsc.begin(dev)) {
    logf("usb drive failed to start");
    rahl_log_pause(false);
    SdMan.begin();
    xSemaphoreGive(readerLock);  // redraw takes it again
    if (reader) redraw(true);
    lastPowerPress = lastBackPress = 0;  // their releases may be lost with the pause
    inputResume();
    return;
  }
  uint32_t suspendedSince = 0;
  uint32_t ejectedAt = 0;
  while (true) {
    delay(100);
    const auto st = usbMsc.state();
    if (st == freeink::UsbMassStorageState::Ejected && !ejectedAt) ejectedAt = millis();
    if (st == freeink::UsbMassStorageState::Disconnected || st == freeink::UsbMassStorageState::IoError) break;
    if (ejectedAt && millis() - ejectedAt > 1500) break;
    // Unplug is invisible to the OTG core on the S3; a bus that stays idle
    // for two seconds is the cable gone (or a host that suspended it).
    if (usbMsc.hostSuspended()) {
      if (!suspendedSince) suspendedSince = millis();
      if (millis() - suspendedSince > 2000 && !usbPresent()) break;
    } else {
      suspendedSince = 0;
    }
    input.update();
    if (input.wasReleased(InputManager::BTN_POWER) && millis() - bootMs > 1500) break;
  }
  usbMsc.end();
  panel_message("USB DRIVE ENDED", "Restarting the reader.", nullptr);
  delay(500);
  usbPhyToSerialJtag();  // or the restarted firmware has no USB at all
  esp_restart();
}
#endif

static void showUsbPrompt() {
  char line[96];
  snprintf(line, sizeof line, "Tap the bottom half to keep reading. Connects by itself in %lu s.",
           static_cast<unsigned long>(usbAutoMs / 1000));
  messageLocked("USB CABLE", "Tap the top half (or Confirm) to open the card on the computer.",
                usbAutoMs ? line : "Tap the bottom half (or Back) to keep reading.");
  usbPromptSince = millis();
}

// ------------------------------------------------------------------- boot

static const char* wakeReason() {
  switch (esp_sleep_get_wakeup_cause()) {
    case ESP_SLEEP_WAKEUP_EXT1:
    case ESP_SLEEP_WAKEUP_GPIO:
      return "power key";
    case ESP_SLEEP_WAKEUP_TIMER:
      return "timer";
    case ESP_SLEEP_WAKEUP_UNDEFINED:
    default:
      switch (esp_reset_reason()) {
        case ESP_RST_POWERON:
          return "power on";
        case ESP_RST_SW:
          return "software restart";
        case ESP_RST_PANIC:
          return "panic";
        case ESP_RST_TASK_WDT:
        case ESP_RST_INT_WDT:
        case ESP_RST_WDT:
          return "watchdog";
        case ESP_RST_BROWNOUT:
          return "brownout";
        default:
          return "other";
      }
  }
}

static void haltWithMessage(const char* l1, const char* l2) {
  panel_message(l1, l2, "sleeping in 60 s");
  rahl_log_flush(true);
  const uint32_t t = millis();
  while (millis() - t < 60000) {
    input.update();
#if FREEINK_CAP_USB_MSC
    if (input.isPressed(InputManager::BTN_DOWN) && SdMan.ready()) {
      reader = nullptr;
      usbDrive();
    }
#endif
    delay(50);
  }
  display.deepSleep();
  freeink::PowerManager::deepSleepUntilPowerButton();
}

// Hand the internal USB PHY back to USB-Serial/JTAG. USB.begin() (the OTG
// stack behind the drive mode) sets RTC_CNTL_SW_HW_USB_PHY_SEL and
// RTC_CNTL_SW_USB_PHY_SEL to route the PHY to OTG; both bits survive
// esp_restart and deep sleep, and the Arduino core only clears them on its
// own "restart into bootloader" path. Without this the unit vanishes from
// the bus after the first drive session until the battery is cut (seen
// 2026-10-29 on the first device run). Same register writes as the core's
// usb_switch_to_cdc_jtag().
static void usbPhyToSerialJtag() {
  CLEAR_PERI_REG_MASK(RTC_CNTL_USB_CONF_REG,
                      RTC_CNTL_SW_HW_USB_PHY_SEL | RTC_CNTL_SW_USB_PHY_SEL | RTC_CNTL_USB_PAD_ENABLE);
}

// The project was called Midad: carry an older card's /midad (settings,
// bookmarks, progress, Wi-Fi) into /rahl. Entry by entry, so a card that
// already has /rahl (make_sd.py, a failed earlier try) still gets the rest;
// what /rahl already holds wins, and /midad goes once it is empty.
static void migrateOldFolder() {
  if (!SdMan.exists("/midad")) return;
  SdMan.mkdir("/rahl");
  std::vector<String> names;
  {
    FsFile dir = SdMan.open("/midad", O_RDONLY);
    if (!dir) return;
    FsFile e;
    char name[96];
    while (e.openNext(&dir, O_RDONLY)) {
      if (e.getName(name, sizeof name)) names.emplace_back(name);
      e.close();
    }
  }
  for (const String& n : names) {
    String to = n == "midad.cfg" ? "rahl.cfg" : n == "midad.log" ? "rahl.log" : n == "midad.1.log" ? "rahl.1.log" : n;
    const String from = "/midad/" + n;
    to = "/rahl/" + to;
    if (!SdMan.exists(to.c_str()) && !SdMan.rename(from.c_str(), to.c_str())) {
      logf("migrate: could not move %s", from.c_str());
    }
  }
  SdMan.rmdir("/midad");  // only when empty: leftovers stay for the next boot
}

void setup() {
  driveLatchHigh();
  BoardConfig::holdPowerRails();
  bootMs = millis();
  // The clock's once-a-minute wake never gets past this unless it is time
  // for the daily upkeep.
  clockWake();
  usbPhyToSerialJtag();
  // A host that has the CDC port enumerated but nobody reading it (a Mac
  // with no terminal open, a charger that enumerates) makes every write
  // block for up to 20 x the timeout once the 256-byte ring fills. The
  // default 100 ms stretched the first boot's panel probe to 23 s; keep
  // the bound at ~40 ms per line and give the ring a boot's worth of log.
  Serial.setTxBufferSize(4096);
  Serial.setTxTimeoutMs(2);
  Serial.begin(115200);
  delay(50);

  planeBase = static_cast<uint8_t*>(heap_caps_malloc(EInkDisplay::MAX_BUFFER_SIZE, MALLOC_CAP_SPIRAM));
  planeLsb = static_cast<uint8_t*>(heap_caps_malloc(EInkDisplay::MAX_BUFFER_SIZE, MALLOC_CAP_SPIRAM));
  planeMsb = static_cast<uint8_t*>(heap_caps_malloc(EInkDisplay::MAX_BUFFER_SIZE, MALLOC_CAP_SPIRAM));

  // Diagnostics first, every boot: everything hardware-related in this port
  // gets answered from this block rather than by guessing.
  {
    char version[32];
    const uint32_t build = rahl_version(version, sizeof version);
    logf("rahl %s (build %lu) on %s, %s, wake: %s%s, heap %u KiB, psram %u KiB", version, static_cast<unsigned long>(build),
         BoardConfig::ACTIVE.name, esp_ota_get_running_partition()->label, wakeReason(), upkeepWake ? " (upkeep)" : "",
         static_cast<unsigned>(ESP.getFreeHeap() / 1024), static_cast<unsigned>(ESP.getFreePsram() / 1024));
  }

  // Resolve the panel controller (SSD1677 / UC8179 / UC8279 by batch) before
  // the display driver claims the SPI pins.
  if (setUpPanelController()) logf("panel controller: UltraChip variant");
  const auto& diag = freeink::getXteinkDisplayProbeDiag();
  logf("panel probe: ver %02x %02x %02x %02x %02x flg %02x verdict %u", diag.ver[0], diag.ver[1], diag.ver[2], diag.ver[3],
       diag.ver[4], diag.flg, diag.verdict);
  display.begin();
  bootMarks.mark("display");
  logf("display %ux%u, gray %s", display.getDisplayWidth(), display.getDisplayHeight(), panelHasGray() ? "yes" : "no");

  input.begin();
  input.update();
  frontlight.begin();
#if FREEINK_DEVICE_PICCO
  // The charger's voltage and current limits; without this some units do
  // not charge at all (the AW32001 starts disabled).
  logf("charger: %s", BatteryMonitor::configureCharger() ? "configured" : "not found");
#endif
  bootMarks.mark("input");
  logf("input: touch %s, frontlight %s", input.hasTouch() ? "yes" : "no", frontlight.present() ? "yes" : "no");
  // Wall-clock time from the RTC (UTC), when it has been set.
  const int64_t rtcTime = rtcclock::syncSystem();
  bootMarks.mark("rtc");
  logf("rtc: %s, time %lld", rtcclock::present() ? "present" : "missing", static_cast<long long>(rtcTime));

  if (!SdMan.begin()) {
    logf("SD card failed to mount");
    haltWithMessage("NO SD CARD", "insert the card with /quran and restart");
  }
  bootMarks.mark("card");
  migrateOldFolder();
  SdMan.mkdir("/rahl");
  rahl_log_setup(rahl_cfg_int("log", 1) != 0, rahl_cfg_int("devlog", 0) != 0,
                  static_cast<uint32_t>(rahl_cfg_int("devlog_stall_ms", 100)));
  // A test device: what the previous run left (a crash's last lines and
  // its core dump, the sleep's length and what it cost the battery).
  devlog::bootReport(clockNow(), batteryPercent());
  {
    // The clock's minute wakes never reach the log themselves.
    rtcclock::State prev;
    if (rtcclock::load(prev) && prev.wakes) {
      logf("clock: %lu minute wakes since the face went up, %lu without an RTC reading, awake %lu ms each on average, %lu at most",
           static_cast<unsigned long>(prev.wakes), static_cast<unsigned long>(prev.rtcFails),
           static_cast<unsigned long>(prev.awakeMsTotal / prev.wakes), static_cast<unsigned long>(prev.awakeMsMax));
    }
  }
  // A build installed over the air counts its boots until it draws a screen.
  ota::bootCheck(&sleepAfterInstall);
  // One installed during sleep goes back to sleep: a press from here on
  // brings the page up instead.
  if (sleepAfterInstall) watchPowerKey(true);
  {
    char server[160];
    rahl_cfg_str("update_server", nullptr, server, sizeof server);
    net::setServer(server);
  }
  rotation = rahl_cfg_int("rotate", RAHL_ROT_CW);
  antialias = rahl_cfg_int("antialias", 1) != 0;
  touchMirrorX = rahl_cfg_int("touch_mirror_x", 0) != 0;
  touchMirrorY = rahl_cfg_int("touch_mirror_y", 0) != 0;
  idleSleepMs = static_cast<uint32_t>(rahl_cfg_int("idle_sleep_min", 10)) * 60u * 1000u;
  usbAutoMs = static_cast<uint32_t>(rahl_cfg_int("usb_auto_s", 20)) * 1000u;
  logf("card %llu MB, battery %u%%, usb %s", static_cast<unsigned long long>(SdMan.sdTotalBytes() >> 20),
       battery.readPercentage(), usbPresent() ? "present" : "absent");
  bootMarks.mark("cfg");

  // Before the first path that may touch the card under it.
  readerLock = xSemaphoreCreateMutex();

#if FREEINK_CAP_USB_MSC
  // The recovery path that needs no working touch or reader: the right side
  // key held at boot hands the card to the host before anything reads it.
  if (!upkeepWake && input.isPressed(InputManager::BTN_DOWN)) {
    logf("%s held at boot: usb drive", FREEINK_DEVICE_PICCO ? "rocker down" : "right side key");
    usbDrive();
  }
#endif

  uint32_t caps = RAHL_CAP_GRAY * (panelHasGray() ? 1 : 0);
  if (frontlight.present()) caps |= RAHL_CAP_FRONTLIGHT;
  if (input.hasTouch()) caps |= RAHL_CAP_TOUCH;
  caps |= RAHL_CAP_WIFI;
  if (rtcclock::present()) caps |= RAHL_CAP_CLOCK;
  if (ota::otherSlot() == ota::Other::Foreign) caps |= RAHL_CAP_STOCK_SLOT;
  if (!ota::canInstall()) caps |= RAHL_CAP_USB_UPDATE;
  const uint32_t t = millis();
  reader = rahl_open(caps);
  if (!reader) {
    logf("reader failed to open: %s", rahl_error());
    haltWithMessage(rahl_error(), "put the pack in /quran on the card");
  }
  logf("reader open in %lu ms, page %u", static_cast<unsigned long>(millis() - t), rahl_page(reader));
  bootMarks.mark("reader");
  rahl_set_device(reader, kDeviceId);
  {
    Locked lock;
    syncLogZone();
  }
  // The Arduino loop runs on one core; the prefetch renders on the other.
  xTaskCreatePinnedToCore(prefetchTaskFn, "prefetch", 48 * 1024, nullptr, 1, &prefetchTask,
                          1 - CONFIG_ARDUINO_RUNNING_CORE);
  logf("prefetch task on core %d, free heap %u KiB", 1 - CONFIG_ARDUINO_RUNNING_CORE,
       static_cast<unsigned>(ESP.getFreeHeap() / 1024));
  pushTime(true);
  if (upkeepWake || sleepAfterInstall) {
    // Nothing for the user to see: the upkeep (or the reboot into a build
    // installed during sleep) goes straight back to sleep, unless the power
    // key wakes the reader meanwhile; then it carries on to the page.
    if (upkeepWake && !wakeRequested()) {
      {
        Locked lock;  // it reads (and may remove) the trial file
        ota::markHealthy();
      }
      upkeep();
    }
    if (!wakeRequested()) goToSleep(upkeepWake ? "after upkeep" : "after an update", false);
    logf("power key during the %s: awake", upkeepWake ? "upkeep" : "restart after an update");
  }
  watchPowerKey(false);
  rtcclock::clear();
  applyFrontlight();
  // The page kept at sleep, when it is still the page (up about a second
  // sooner: nothing to render first); else drawn.
  const bool quick = showWakeFrame();
  if (!quick) redraw(true);
  bootMarks.mark(quick ? "page up (wake frame)" : "page up (rendered)");
  bootMarks.log();
  if (devlog::on()) devlog::vitals("boot", prefetchTask, batteryPercent(), battery.readMillivolts(), usbPresent());
  {
    // The build works: it opened the pack and drew a page. Under the lock:
    // the prefetch task is reading the card by now.
    Locked lock;
    ota::markHealthy();
  }
  lastActivity = millis();
  usbWasPresent = usbPresent();
  // A cable already present at start (plug in, then wake) is offered now,
  // the second recovery route that needs no UI.
#if !RAHL_DEV_USB  // the developer build keeps the cable for its commands
  if (usbWasPresent) showUsbPrompt();
#endif
  // A key still down now was pressed to wake the reader (or again while it
  // woke): its release must not put it back to sleep.
  powerIgnoreUntilRelease = powerKeyDown();
  // From here the input task reads the keys and the touch panel.
  startInputTask();
}

#if RAHL_DEV_USB
// ------------------------------------------------------- developer USB
//
// Lines on the serial port, one command each; every answer line starts
// with "@@" so a host tells them from the log (tools/x4dev.py):
//
//   ping                     @@ok ping <version> <device>
//   key next|prev|menu|up|down|select|back|bookmark|0..9
//   tap X Y | dtap X Y       portrait pixels (480 x 800); dtap = double tap
//   swipe DX | scroll up|down
//   time SECONDS             shift the clock by SECONDS (0 = the real time);
//                            what is read meanwhile is saved under those days
//   redraw                   draw the current screen again (full refresh)
//   shot                     the planes on the panel, base64 (below)
//   drive                    open the card on the computer (as the prompt did)
//
// Input commands answer "@@ok" once the screen they lead to is on the
// panel. `shot` answers "@@shot W H ROT GRAY BYTES CRC32" (the panel's
// width and height, rahl rotation, 1 when the gray masks are on the panel,
// the bytes that follow, their zlib CRC-32), then "@@b <base64>" lines of
// the base plane, then the LSB and MSB masks when GRAY, then "@@end".

static char devLine[96];
static size_t devLen = 0;
static bool devAckDue = false;
static char devAckWhat[32];

static uint32_t devCrc(uint32_t crc, const uint8_t* p, size_t n) {
  crc = ~crc;
  while (n--) {
    crc ^= *p++;
    for (int k = 0; k < 8; k++) crc = (crc >> 1) ^ (0xEDB88320u & (0u - (crc & 1u)));
  }
  return ~crc;
}

static void devPlane(const uint8_t* p, size_t n) {
  static const char kB64[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  char line[4 + 128 + 2];
  for (size_t off = 0; off < n; off += 96) {
    const size_t m = n - off < 96 ? n - off : 96;
    size_t o = 0;
    line[o++] = '@';
    line[o++] = '@';
    line[o++] = 'b';
    line[o++] = ' ';
    for (size_t i = 0; i < m; i += 3) {
      const uint32_t v = (uint32_t(p[off + i]) << 16) | (i + 1 < m ? uint32_t(p[off + i + 1]) << 8 : 0) |
                         (i + 2 < m ? uint32_t(p[off + i + 2]) : 0);
      line[o++] = kB64[(v >> 18) & 63];
      line[o++] = kB64[(v >> 12) & 63];
      line[o++] = i + 1 < m ? kB64[(v >> 6) & 63] : '=';
      line[o++] = i + 2 < m ? kB64[v & 63] : '=';
    }
    line[o++] = '\n';
    Serial.write(reinterpret_cast<const uint8_t*>(line), o);
  }
}

static void devShot() {
  const size_t n = frameBytes();
  const bool gray = devShownGray;
  uint32_t crc = devCrc(0, planeBase, n);
  if (gray) {
    crc = devCrc(crc, planeLsb, n);
    crc = devCrc(crc, planeMsb, n);
  }
  // The host is reading: let a full ring wait for it rather than drop.
  Serial.setTxTimeoutMs(500);
  Serial.printf("@@shot %u %u %d %d %u %08lx\n", display.getDisplayWidth(), display.getDisplayHeight(), rotation,
                gray ? 1 : 0, static_cast<unsigned>(gray ? 3 * n : n), static_cast<unsigned long>(crc));
  devPlane(planeBase, n);
  if (gray) {
    devPlane(planeLsb, n);
    devPlane(planeMsb, n);
  }
  Serial.print("@@end\n");
  Serial.flush();
  Serial.setTxTimeoutMs(2);
}

static int devKey(const char* k) {
  static const struct {
    const char* name;
    int ev;
  } kKeys[] = {{"next", RAHL_EV_NEXT}, {"prev", RAHL_EV_PREV},     {"menu", RAHL_EV_MENU},
               {"up", RAHL_EV_UP},     {"down", RAHL_EV_DOWN},     {"select", RAHL_EV_SELECT},
               {"back", RAHL_EV_BACK}, {"bookmark", RAHL_EV_BOOKMARK}};
  for (const auto& e : kKeys)
    if (!strcmp(k, e.name)) return e.ev;
  return 0;
}

// Runs one command line. Input becomes `pending` (handled this pass, like
// a key), answered on a later pass once it is drawn.
static void devRun(char* line, Pending& pending, uint32_t* at) {
  char* save = nullptr;
  const char* cmd = strtok_r(line, " ", &save);
  const char* a1 = strtok_r(nullptr, " ", &save);
  const char* a2 = strtok_r(nullptr, " ", &save);
  if (!cmd) return;
  const uint32_t now = millis();
  auto input = [&](int ev, int a, int b) {
    if (pending.n >= 8) return false;
    at[pending.n] = now;
    pending.push(ev, a, b);
    return true;
  };
  auto ack = [&](const char* what) {
    devAckDue = true;
    snprintf(devAckWhat, sizeof devAckWhat, "%s", what);
  };
  bool ok = true;
  if (!strcmp(cmd, "ping")) {
    char version[32];
    rahl_version(version, sizeof version);
    Serial.printf("@@ok ping %s %s\n", version, kDeviceId);
    return;
  } else if (!strcmp(cmd, "shot")) {
    devShot();
    return;
  } else if (!strcmp(cmd, "key") && a1) {
    if (a1[0] >= '0' && a1[0] <= '9' && !a1[1]) ok = input(RAHL_EV_DIGIT, a1[0] - '0', 0);
    else if (const int ev = devKey(a1)) ok = input(ev, 0, 0);
    else ok = false;
  } else if ((!strcmp(cmd, "tap") || !strcmp(cmd, "dtap")) && a1 && a2) {
    const int x = atoi(a1), y = atoi(a2);
    const int taps = cmd[0] == 'd' ? 2 : 1;
    // Both taps of a double tap or neither: a refused command changes nothing.
    ok = pending.n + taps <= 8;
    for (int i = 0; ok && i < taps; i++) input(RAHL_EV_TAP, x, y);
  } else if (!strcmp(cmd, "swipe") && a1) {
    ok = input(RAHL_EV_SWIPE, atoi(a1), 0);
  } else if (!strcmp(cmd, "scroll") && a1) {
    ok = input(RAHL_EV_SCROLL, !strcmp(a1, "up") ? 1 : 0, 0);
  } else if (!strcmp(cmd, "time") && a1) {
    devClockOffset = strtoll(a1, nullptr, 10);
    logf("dev: clock shifted by %lld s", static_cast<long long>(devClockOffset));
    pushTime(false);
    redraw(true);
  } else if (!strcmp(cmd, "redraw")) {
    redraw(true);
  } else if (!strcmp(cmd, "drive")) {
#if FREEINK_CAP_USB_MSC
    Serial.print("@@ok drive\n");
    Serial.flush();
    usbDrive();  // restarts the reader when the host lets go
    return;
#else
    ok = false;
#endif
  } else {
    ok = false;
  }
  if (!ok) {
    Serial.printf("@@err %s\n", cmd);
    return;
  }
  ack(cmd);
}

// Once per loop pass: answer the last command when its screen is drawn,
// then take at most one new line (so its answer waits for its own draw).
static void devPoll(Pending& pending, uint32_t* at, bool tapHeld) {
  if (devAckDue) {
    if (tapHeld) return;  // its double-tap wait is still running
    devAckDue = false;
    Serial.printf("@@ok %s\n", devAckWhat);
  }
  while (Serial.available() > 0) {
    const int c = Serial.read();
    if (c < 0) break;
    if (c == '\r') continue;
    if (c != '\n') {
      if (devLen < sizeof devLine - 1) devLine[devLen++] = static_cast<char>(c);
      continue;
    }
    devLine[devLen] = 0;
    devLen = 0;
    lastActivity = millis();  // a session at the desk keeps the reader awake
    devRun(devLine, pending, at);
    return;
  }
}
#endif

void loop() {
  const uint32_t now = millis();
  static uint32_t lastClock = 0, lastBattery = 0;
  if (now - lastClock >= 1000) {
    lastClock = now;
    const bool b = now - lastBattery >= 60000;
    if (b) lastBattery = now;
    {
      devlog::Stage stage("time and battery");
      pushTime(b);
    }
    if (b && devlog::on()) devlog::vitals("awake", prefetchTask, batteryPercent(), battery.readMillivolts(), usbPresent());
  }

  // Input since the last pass, in order (a few frames at most while the
  // loop drew; the rest stay queued for the next pass).
  Pending pending;
  uint32_t at[8] = {};
  bool sleepNow = false;
  InputFrame frame;
  while (!sleepNow && pending.n <= 5 && xQueueReceive(inputQueue, &frame, 0) == pdTRUE) {
    sleepNow = collect(frame, pending, at);
  }
  static uint32_t seenActivity = 0, seenDropped = 0;
  if (inputActivity != seenActivity) {
    seenActivity = inputActivity;
    lastActivity = now;
  }
  // Under the input gate (no poll can queue a frame meanwhile) from the
  // queue check to the hold check: a release queued in between must end
  // its press before the clock can call it a hold.
  xSemaphoreTake(inputGate, portMAX_DELAY);
  const bool drained = uxQueueMessagesWaiting(inputQueue) == 0;
  if (drained && inputDropped != seenDropped) {
    // A lost frame may have been a release: take the keys as they are
    // now, and forget presses whose key is up.
    logf("input: %lu frames lost (queue full)", static_cast<unsigned long>(inputDropped - seenDropped));
    seenDropped = inputDropped;
    seenDown = inputLiveDown;
    if (!keyDown(InputManager::BTN_BACK)) lastBackPress = 0;
    if (!keyDown(InputManager::BTN_POWER)) lastPowerPress = 0;
  }
  if (!sleepNow && drained) sleepNow = checkHolds(pending, at);
  xSemaphoreGive(inputGate);

  // The power key sleeps from any screen, the USB prompt included (the
  // prompt block below returns early, and the release edge is not kept).
  // goToSleep returns when a press wakes the reader before it slept.
  if (sleepNow) {
    goToSleep("power key", true);
    backToPage();
    return;
  }

  // USB prompt: Confirm / top-half tap connects, Back / bottom tap declines,
  // the timeout connects by itself.
  if (usbPromptSince) {
    bool connect = false, decline = false;
    for (int i = 0; i < pending.n; i++) {
      switch (pending.ev[i]) {
        case RAHL_EV_SELECT:
        case RAHL_EV_MENU:
          connect = true;
          break;
        case RAHL_EV_BACK:
        case RAHL_EV_NEXT:
        case RAHL_EV_PREV:
          decline = true;
          break;
        case RAHL_EV_TAP:
          if (pending.b[i] < PORTRAIT_H / 2) connect = true;
          else decline = true;
          break;
        default:
          break;
      }
    }
    if (!connect && !decline && usbAutoMs && now - usbPromptSince >= usbAutoMs) connect = true;
    if (!usbPresent() && now - usbPromptSince > 3000) decline = true;
    if (connect) {
      usbPromptSince = 0;
#if FREEINK_CAP_USB_MSC
      usbDrive();
#else
      redraw(true);
#endif
    } else if (decline) {
      logf("usb declined: keep reading");
      usbPromptSince = 0;
      redraw(true);
    }
    delay(10);
    return;
  }

  int result = 0;
  uint32_t tLock = 0, tEvents = 0;  // waiting for the reader lock, handling
  // A tap on the page is held a moment in case a second one makes it a
  // double tap (magnify a line); the reader hands it over when the wait is
  // over.
  static bool tapHeld = false;
#if RAHL_DEV_USB
  devPoll(pending, at, tapHeld);
#endif
  if (pending.n || tapHeld) holdPrefetch();
  if (pending.n) {
    const uint32_t t = millis();
    Locked lock;
    tLock = millis() - t;
    devlog::Stage stage("event handling");
    for (int i = 0; i < pending.n; i++) {
      result |= rahl_event_at(reader, pending.ev[i], pending.a[i], pending.b[i], at[i]);
    }
    tEvents = millis() - t - tLock;
    if (devlog::on()) syncLogZone();  // a zone picked on the clock screen
    tapHeld = (result & RAHL_RESULT_HELD) != 0;
  } else if (tapHeld) {
    // A tap queued since the drain may be the held tap's second: leave the
    // tick to the next pass, which takes it first. The reader lock before
    // the input gate, so the input task never waits on the reader.
    Locked lock;
    xSemaphoreTake(inputGate, portMAX_DELAY);
    if (uxQueueMessagesWaiting(inputQueue) == 0) {
      result = rahl_tick(reader);
      tapHeld = (result & RAHL_RESULT_HELD) != 0;
    }
    xSemaphoreGive(inputGate);
  }
  // A tap still held for a double tap keeps the hold: it may redraw soon.
  if (!(result & RAHL_RESULT_REDRAW) && !tapHeld) releasePrefetch();
  if (result & RAHL_RESULT_REDRAW) {
    const uint32_t t = millis();
    redraw((result & RAHL_RESULT_FULL) != 0, tapHeld);
    if (!tapHeld) releasePrefetch();  // a failed render returns before letting it go
    if (devlog::on()) {
      // From the update that saw the edge to the panel done with the
      // frame (the press itself was up to a poll earlier).
      char evs[80] = "held tap";  // a tap handed over by rahl_tick
      size_t len = 0;
      for (int i = 0; i < pending.n && len < sizeof evs - 1; i++) {
        const int w = snprintf(evs + len, sizeof evs - len, "%s%s", i ? "+" : "", evName(pending.ev[i]));
        if (w > 0) len += static_cast<size_t>(w);
      }
      uint16_t page;
      {
        Locked lock;
        page = rahl_page(reader);
      }
      rahl_devlogf("latency: %s -> page %u on the panel %lu ms after the input (lock wait %lu, events %lu, redraw %lu: render %lu, panel %lu)",
                    evs, page, static_cast<unsigned long>(millis() - (pending.n ? at[0] : now)), static_cast<unsigned long>(tLock),
                    static_cast<unsigned long>(tEvents), static_cast<unsigned long>(millis() - t), static_cast<unsigned long>(lastRenderMs),
                    static_cast<unsigned long>(lastPanelMs));
    }
    {
      devlog::Stage stage("frontlight");
      applyFrontlight();
    }
    // Network work the event asked for (its "working" screen is up).
    serveRequests(false);
    delay(1);
    return;
  }

  // Cable plugged in while reading: offer the drive.
  static uint32_t lastUsbPoll = 0;
  if (now - lastUsbPoll >= 1000) {
    lastUsbPoll = now;
    const bool present = usbPresent();
    if (present && !usbWasPresent) {
      logf("usb cable detected");
#if !RAHL_DEV_USB  // the developer build keeps the cable for its commands (`drive`)
      showUsbPrompt();
#endif
    }
    usbWasPresent = present;
  }
  if (usbPromptSince) return;

  // Best effort: while the prefetch task holds the lock (a neighbour page
  // rendering on the other core) the loop goes on reading the keys rather
  // than waiting here; the flush comes round again in a moment.
  if (xSemaphoreTake(readerLock, 0) == pdTRUE) {
    devlog::Stage stage("log flush", 300);
    rahl_log_flush(false);
    xSemaphoreGive(readerLock);
  }
  // millis(), not `now`: a command this pass may have set lastActivity later.
  if (idleSleepMs && millis() - lastActivity >= idleSleepMs) {
    goToSleep("idle", false);
    backToPage();
    return;
  }
  delay(10);
}
