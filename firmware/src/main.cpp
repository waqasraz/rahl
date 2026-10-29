// Midād on the Xteink X4 family: hardware glue around the quran-x4 library.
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
//                 = menu, swipe = turn, vertical swipe = page a list
//   power         release = sleep (ignored for 1.5 s after a wake)
//   Right side key held at boot = USB drive without touching the card
//
// Config keys read here (/midad/midad.cfg): rotate=1|2 (CW default),
// idle_sleep_min=10, usb_auto_s=20, log=1, antialias=1, touch_mirror_x,
// touch_mirror_y (0/1).
// USB PHY selection registers: the OTG stack (USB drive mode) takes the
// internal PHY, and the choice lives in the RTC domain, so it survives
// esp_restart. See usbPhyToSerialJtag().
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

#include "midad.h"
#include "panel.h"

#ifndef MIDAD_VERSION
#define MIDAD_VERSION "dev"
#endif

// The reader runs on the Arduino loop task; the renderer and ttf-parser
// want more than the default 8 KB.
SET_LOOP_TASK_STACK_SIZE(64 * 1024);

static EInkDisplay display(0, 0, 0, 0, 0, 0);  // pins come from BoardConfig::ACTIVE
static InputManager input;
static FrontlightManager frontlight;
static BatteryMonitor battery;
#if FREEINK_CAP_USB_MSC
static freeink::UsbMassStorage usbMsc;
#endif

static midad_reader* reader = nullptr;
static uint8_t* planeBase = nullptr;
static uint8_t* planeLsb = nullptr;
static uint8_t* planeMsb = nullptr;
static int rotation = MIDAD_ROT_CW;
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

// Every midad_* call on `reader`, and every card access, happens under this
// lock: the prefetch task renders the neighbouring pages on the other core
// while this core waits on the panel (SdFat and the library are not
// thread-safe on their own).
static SemaphoreHandle_t readerLock = nullptr;
static TaskHandle_t prefetchTask = nullptr;
struct Locked {
  Locked() { xSemaphoreTake(readerLock, portMAX_DELAY); }
  ~Locked() { xSemaphoreGive(readerLock); }
};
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

// ------------------------------------------------------------------ panel

static size_t frameBytes() { return display.getBufferSize(); }

// Push `planeBase` (and the gray masks when `gray`) to the panel.
static void show(bool full, bool gray) {
  uint8_t* fb = display.getFrameBuffer();
  memcpy(fb, planeBase, frameBytes());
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
  midad_message(planeBase, rotation, l1, l2, l3);
  show(true, false);
}

static bool panelHasGray() {
  const auto caps = display.grayscaleCapabilities(freeink::GrayscaleMode::Overlay);
  return caps.supported();
}

static void redraw(bool full) {
  const uint32_t t = millis();
  int kind;
  bool reading;
  {
    Locked lock;
    kind = midad_render(reader, planeBase, planeLsb, planeMsb, rotation);
    if (kind < 0) {
      logf("render failed: %s", midad_error());
      return;
    }
    reading = midad_is_reading(reader) != 0;
  }
  const uint32_t tRender = millis() - t;
  // The neighbouring pages render on the other core while the panel
  // refreshes here, so the next turn in either direction is a copy.
  if (reading && prefetchTask) xTaskNotifyGive(prefetchTask);
  show(full, kind == 0 && antialias);
  logf("refresh %s%s %lu ms (render %lu ms)", full ? "full" : "fast", kind == 0 ? " gray" : "",
       static_cast<unsigned long>(millis() - t), static_cast<unsigned long>(tRender));
}

// Core-pinned worker: on each notification, render until the library has
// nothing left to prefetch, one page per lock hold so key presses get in.
static void prefetchTaskFn(void*) {
  for (;;) {
    ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
    for (;;) {
      int more;
      {
        Locked lock;
        more = midad_prefetch(reader);
      }
      if (!more) break;
      delay(1);
    }
  }
}

// ------------------------------------------------------------------- input

// Panel-native normalized touch (0..1 on the 800x480 scan) → portrait pixels.
static void touchToPortrait(float nx, float ny, int& x, int& y) {
  if (rotation == MIDAD_ROT_CCW) {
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

// Gather this update's button and touch edges as reader events. Returns
// true when the power key asks for sleep.
static bool collect(Pending& out) {
  const uint32_t now = millis();
  bool sleepNow = false;

  // Power: act on release, with a one-second press fallback for a driver
  // that only reports one edge. The press that woke us is not a request.
  if (input.wasPressed(InputManager::BTN_POWER)) lastPowerPress = now;
  const bool powerReleased = input.wasReleased(InputManager::BTN_POWER);
  const bool powerHeld = lastPowerPress && (now - lastPowerPress >= 1000) && input.isPressed(InputManager::BTN_POWER);
  if (powerReleased || powerHeld) {
    lastPowerPress = 0;
    if (now - bootMs < 1500) {
      logf("power key ignored right after boot");
    } else {
      sleepNow = true;
    }
  }

  // Side keys: Left (BTN_UP) turns forward, Right (BTN_DOWN) back; the
  // reader applies the direction setting and moves list cursors itself.
  if (input.wasPressed(InputManager::BTN_UP)) out.push(MIDAD_EV_NEXT);
  if (input.wasPressed(InputManager::BTN_DOWN)) out.push(MIDAD_EV_PREV);
  // Bottom cluster (X4 Classic, X4 and X3): Left/Right page too so a
  // one-handed grip works either way; Confirm selects / opens the menu.
  if (input.wasPressed(InputManager::BTN_LEFT)) out.push(MIDAD_EV_NEXT);
  if (input.wasPressed(InputManager::BTN_RIGHT)) out.push(MIDAD_EV_PREV);
  if (input.wasPressed(InputManager::BTN_CONFIRM)) out.push(MIDAD_EV_SELECT);
  // Back: short = back, held one second = toggle bookmark (fires once).
  if (input.wasPressed(InputManager::BTN_BACK)) {
    lastBackPress = now;
    backLongFired = false;
  }
  if (lastBackPress && !backLongFired && input.isPressed(InputManager::BTN_BACK) && now - lastBackPress >= 1000) {
    backLongFired = true;
    out.push(MIDAD_EV_BOOKMARK);
  }
  if (input.wasReleased(InputManager::BTN_BACK)) {
    if (!backLongFired) out.push(MIDAD_EV_BACK);
    lastBackPress = 0;
  }

#if FREEINK_CAP_TOUCH
  // Capacitive Home pad (X4 Pro): tap = menu, hold = bookmark.
  if (input.wasHomeKeyTapped()) out.push(MIDAD_EV_MENU);
  if (input.wasHomeKeyLongPressed()) out.push(MIDAD_EV_BOOKMARK);
  float nx, ny, ex, ey;
  if (input.wasSwipe(nx, ny, ex, ey)) {
    int x0, y0, x1, y1;
    touchToPortrait(nx, ny, x0, y0);
    touchToPortrait(ex, ey, x1, y1);
    const int dx = x1 - x0, dy = y1 - y0;
    if (abs(dx) >= abs(dy)) {
      out.push(MIDAD_EV_SWIPE, dx);
    } else {
      out.push(MIDAD_EV_SCROLL, dy < 0 ? 1 : 0);
    }
    logf("swipe (%d,%d)->(%d,%d)", x0, y0, x1, y1);
  } else if (input.wasTouchTap(nx, ny)) {
    int x, y;
    touchToPortrait(nx, ny, x, y);
    out.push(MIDAD_EV_TAP, x, y);
    logf("tap %d,%d (raw %.3f,%.3f)", x, y, nx, ny);
  }
#endif
  return sleepNow;
}

static bool anyInput() {
  if (input.wasAnyPressed() || input.wasAnyReleased()) return true;
#if FREEINK_CAP_TOUCH
  if (input.wasTouchActivity()) return true;
#endif
  return false;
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
    bri = midad_get(reader, MIDAD_GET_BRIGHTNESS);
    warm = midad_get(reader, MIDAD_GET_WARMTH);
  }
  if (bri <= 0) {
    frontlight.off();
    return;
  }
  if (frontlight.hasColorTemperature()) frontlight.setColorTemperature(static_cast<uint8_t>(warm));
  frontlight.setBrightness(static_cast<uint8_t>(bri));
}

static void goToSleep(const char* why) {
  xSemaphoreTake(readerLock, portMAX_DELAY);  // held to the end: deep sleep follows
  logf("sleep (%s), page %u", why, midad_page(reader));
  midad_save(reader);
  if (frontlight.present()) frontlight.off();
  // A hadith card while asleep; the page stays when there are none.
  const int kind = midad_sleep_card(reader, planeBase, planeLsb, planeMsb, rotation);
  if (kind >= 0) {
    show(true, kind == 0 && antialias);
  } else {
    // No card: leave the page on the panel, not whatever prompt was up
    // (the lock is held, so not through redraw()).
    const int k = midad_render(reader, planeBase, planeLsb, planeMsb, rotation);
    if (k >= 0) show(true, k == 0 && antialias);
  }
  midad_log_flush(true);
  display.deepSleep();
  SdMan.shutdown();
  input.prepareForDeepSleep();
  freeink::PowerManager::powerDownRailsForSleep();
  freeink::PowerManager::deepSleepUntilPowerButton();
}

// ------------------------------------------------------------------- USB

#if FREEINK_CAP_USB_MSC
// Hand the card to the host until it ejects or the cable goes; then reboot
// (the pack and state are re-read, and the serial console comes back).
static void usbDrive() {
  xSemaphoreTake(readerLock, portMAX_DELAY);  // held to the restart: the host owns the card
  logf("usb drive: handing the card to the host");
  if (reader) midad_save(reader);
  midad_log_flush(true);
  midad_log_pause(true);
  panel_message("USB DRIVE", "The card is open on the computer: quran holds the pack, midad the settings and log.",
                "Eject or unplug to go back to reading.");
  auto* dev = SdMan.detachFilesystemForRawAccess();
  if (!dev || !usbMsc.begin(dev)) {
    logf("usb drive failed to start");
    midad_log_pause(false);
    SdMan.begin();
    xSemaphoreGive(readerLock);  // redraw takes it again
    if (reader) redraw(true);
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
  panel_message("USB CABLE", "Tap the top half (or Confirm) to open the card on the computer.",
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
  midad_log_flush(true);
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

void setup() {
  BoardConfig::holdPowerRails();
  bootMs = millis();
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
  logf("midad %s on %s, wake: %s, heap %u KiB, psram %u KiB", MIDAD_VERSION, BoardConfig::ACTIVE.name, wakeReason(),
       static_cast<unsigned>(ESP.getFreeHeap() / 1024), static_cast<unsigned>(ESP.getFreePsram() / 1024));

  // Resolve the panel controller (SSD1677 / UC8179 / UC8279 by batch) before
  // the display driver claims the SPI pins.
  if (freeink::applyXteinkDisplayController()) logf("panel controller: UltraChip variant");
  const auto& diag = freeink::getXteinkDisplayProbeDiag();
  logf("panel probe: ver %02x %02x %02x %02x %02x flg %02x verdict %u", diag.ver[0], diag.ver[1], diag.ver[2], diag.ver[3],
       diag.ver[4], diag.flg, diag.verdict);
  display.begin();
  logf("display %ux%u, gray %s", display.getDisplayWidth(), display.getDisplayHeight(), panelHasGray() ? "yes" : "no");

  input.begin();
  input.update();
  frontlight.begin();
  logf("input: touch %s, frontlight %s", input.hasTouch() ? "yes" : "no", frontlight.present() ? "yes" : "no");

  if (!SdMan.begin()) {
    logf("SD card failed to mount");
    haltWithMessage("NO SD CARD", "insert the card with /quran and restart");
  }
  SdMan.mkdir("/midad");
  midad_log_setup(midad_cfg_int("log", 1) != 0);
  rotation = midad_cfg_int("rotate", MIDAD_ROT_CW);
  antialias = midad_cfg_int("antialias", 1) != 0;
  touchMirrorX = midad_cfg_int("touch_mirror_x", 0) != 0;
  touchMirrorY = midad_cfg_int("touch_mirror_y", 0) != 0;
  idleSleepMs = static_cast<uint32_t>(midad_cfg_int("idle_sleep_min", 10)) * 60u * 1000u;
  usbAutoMs = static_cast<uint32_t>(midad_cfg_int("usb_auto_s", 20)) * 1000u;
  logf("card %llu MB, battery %u%%, usb %s", static_cast<unsigned long long>(SdMan.sdTotalBytes() >> 20),
       battery.readPercentage(), usbPresent() ? "present" : "absent");

  // Before the first path that may touch the card under it.
  readerLock = xSemaphoreCreateMutex();

#if FREEINK_CAP_USB_MSC
  // The recovery path that needs no working touch or reader: the right side
  // key held at boot hands the card to the host before anything reads it.
  if (input.isPressed(InputManager::BTN_DOWN)) {
    logf("right side key held at boot: usb drive");
    usbDrive();
  }
#endif

  uint32_t caps = MIDAD_CAP_GRAY * (panelHasGray() ? 1 : 0);
  if (frontlight.present()) caps |= MIDAD_CAP_FRONTLIGHT;
  const uint32_t t = millis();
  reader = midad_open(caps);
  if (!reader) {
    logf("reader failed to open: %s", midad_error());
    haltWithMessage(midad_error(), "put the pack in /quran on the card");
  }
  logf("reader open in %lu ms, page %u", static_cast<unsigned long>(millis() - t), midad_page(reader));
  // The Arduino loop runs on one core; the prefetch renders on the other.
  xTaskCreatePinnedToCore(prefetchTaskFn, "prefetch", 48 * 1024, nullptr, 1, &prefetchTask,
                          1 - CONFIG_ARDUINO_RUNNING_CORE);
  logf("prefetch task on core %d, free heap %u KiB", 1 - CONFIG_ARDUINO_RUNNING_CORE,
       static_cast<unsigned>(ESP.getFreeHeap() / 1024));
  applyFrontlight();
  redraw(true);
  lastActivity = millis();
  usbWasPresent = usbPresent();
  // A cable already present at start (plug in, then wake) is offered now,
  // the second recovery route that needs no UI.
  if (usbWasPresent) showUsbPrompt();
}

void loop() {
  input.update();
  const uint32_t now = millis();

  Pending pending;
  const bool sleepNow = collect(pending);
  if (anyInput()) lastActivity = now;

  // The power key sleeps from any screen, the USB prompt included (the
  // prompt block below returns early, and the release edge is not kept).
  if (sleepNow) goToSleep("power key");

  // USB prompt: Confirm / top-half tap connects, Back / bottom tap declines,
  // the timeout connects by itself.
  if (usbPromptSince) {
    bool connect = false, decline = false;
    for (int i = 0; i < pending.n; i++) {
      switch (pending.ev[i]) {
        case MIDAD_EV_SELECT:
        case MIDAD_EV_MENU:
          connect = true;
          break;
        case MIDAD_EV_BACK:
        case MIDAD_EV_NEXT:
        case MIDAD_EV_PREV:
          decline = true;
          break;
        case MIDAD_EV_TAP:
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
  if (pending.n) {
    Locked lock;
    for (int i = 0; i < pending.n; i++) {
      result |= midad_event(reader, pending.ev[i], pending.a[i], pending.b[i]);
    }
  }
  if (result & MIDAD_RESULT_REDRAW) {
    redraw((result & MIDAD_RESULT_FULL) != 0);
    applyFrontlight();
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
      showUsbPrompt();
    }
    usbWasPresent = present;
  }
  if (usbPromptSince) return;

  {
    Locked lock;
    midad_log_flush(false);
  }
  if (idleSleepMs && now - lastActivity >= idleSleepMs) goToSleep("idle");
  delay(10);
}
