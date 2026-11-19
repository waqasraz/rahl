// C ABI of the quran-x4 Rust library (crates/quran-x4/src/lib.rs).
//
// The firmware calls midad_* and implements x4_* (src/shim.cpp). Frames are
// packed 1 bpp, MSB first, one row after another: 1 = white in the base
// plane; the gray masks use the FreeInk overlay encoding (LSB set = dark
// gray, MSB set = dark or light gray; the base is black there).
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct midad_reader midad_reader;

// Capability bits for midad_open().
#define MIDAD_CAP_FRONTLIGHT 1u
#define MIDAD_CAP_REFLOW 2u
#define MIDAD_CAP_GRAY 4u
#define MIDAD_CAP_TOUCH 8u        // a touch screen (else the keyboard shows a cursor)
#define MIDAD_CAP_STOCK_SLOT 16u  // the other app slot holds the stock firmware
#define MIDAD_CAP_WIFI 32u
#define MIDAD_CAP_CLOCK 64u       // an RTC keeps time through deep sleep

// Events for midad_event(). `a`/`b` carry the argument where noted.
#define MIDAD_EV_NEXT 1
#define MIDAD_EV_PREV 2
#define MIDAD_EV_MENU 3
#define MIDAD_EV_UP 4
#define MIDAD_EV_DOWN 5
#define MIDAD_EV_SELECT 6
#define MIDAD_EV_BACK 7
#define MIDAD_EV_DIGIT 8     // a = 0..9
#define MIDAD_EV_BOOKMARK 9  // toggle on the current page
#define MIDAD_EV_TAP 10      // a = x, b = y in portrait (480x800) pixels
#define MIDAD_EV_SWIPE 11    // a = dx (< 0 leftwards)
#define MIDAD_EV_SCROLL 12   // a = 1 when the finger moved up (reveal what follows)

// Bits returned by midad_event() and midad_tick().
#define MIDAD_RESULT_REDRAW 1
#define MIDAD_RESULT_FULL 2
#define MIDAD_RESULT_HELD 4  // a tap on the page waits for a double tap: call midad_tick until clear

// Rotation for midad_render() and friends.
#define MIDAD_ROT_NONE 0
#define MIDAD_ROT_CW 1   // panel x = y, panel y = 479 - x (CrossPoint "Portrait")
#define MIDAD_ROT_CCW 2  // panel x = 799 - y, panel y = x

// Keys for midad_get().
#define MIDAD_GET_BRIGHTNESS 0  // 0..100
#define MIDAD_GET_WARMTH 1      // 0..100
#define MIDAD_GET_ONEBIT 2
#define MIDAD_GET_FULL_EVERY 3
#define MIDAD_GET_SLEEP_CLOCK 4  // 1: the clock is the chosen sleep screen (set or not)
#define MIDAD_GET_SLEEP_PROGRESS 5  // 1: the reading progress is the chosen sleep screen

// Reader lifecycle. midad_open reads /quran/pack.idx, /quran/pages.bin,
// /midad/state.txt and /midad/midad.cfg; null on failure (see midad_error).
midad_reader* midad_open(uint32_t caps);
void midad_close(midad_reader* r);
const char* midad_error(void);

int midad_event(midad_reader* r, int ev, int a, int b);
// midad_event for input that happened at at_ms (millis()), queued while the
// loop was drawing: double taps are told by these times.
int midad_event_at(midad_reader* r, int ev, int a, int b, uint32_t at_ms);
// Hands over a tap held for a double tap once its wait (double_tap_ms) is over.
int midad_tick(midad_reader* r);
// 0 = gray planes written, 1 = B/W only (lsb/msb untouched, may be null), -1 = error.
int midad_render(midad_reader* r, uint8_t* base, uint8_t* lsb, uint8_t* msb, int rotation);
// One slice of idle work (30 ms at most): the neighbouring screens' frames,
// drawn a glyph and converted a band of rows at a time. 1 = work was done,
// call again (with the lock let go in between); 0 = nothing left, or paused.
int midad_prefetch(midad_reader* r);
// 1 = the prefetch stops after the glyph, band of rows or font read it is on
// (input waits for the lock), 0 = it may run again. Needs no reader lock.
void midad_prefetch_pause(int on);
int midad_sleep_card(midad_reader* r, uint8_t* base, uint8_t* lsb, uint8_t* msb, int rotation);
void midad_invalidate(midad_reader* r);
void midad_save(midad_reader* r);
int midad_is_reading(midad_reader* r);
// Fingerprint of everything the reading page depends on (never 0 on the
// page, 0 off it): a frame kept under the same key is what midad_render
// would draw now.
uint64_t midad_wake_key(midad_reader* r);
uint16_t midad_page(midad_reader* r);
int midad_get(midad_reader* r, int key);

// Integer value of a key in /midad/midad.cfg, or `def`.
int midad_cfg_int(const char* key, int def);
// String value of a key in /midad/midad.cfg into `out` (NUL-terminated);
// returns 1 when the key is present, else 0 and `out` holds `def`.
int midad_cfg_str(const char* key, const char* def, char* out, size_t cap);

// ---- Wi-Fi, clock and updates (crates/quran-x4/src/online.rs) ----------
// Requests from midad_take_request().
#define MIDAD_REQ_NONE 0
#define MIDAD_REQ_SCAN 1     // answer midad_reply_networks
#define MIDAD_REQ_JOIN 2     // join midad_wifi_target; answer midad_reply_joined
#define MIDAD_REQ_SYNC 3     // set the clock; answer midad_reply_time
#define MIDAD_REQ_CHECK 4    // fetch the manifest; answer midad_reply_manifest
#define MIDAD_REQ_INSTALL 5  // download midad_update_file, hash, flash, restart

void midad_set_time(midad_reader* r, int64_t utc);  // 0 = the clock is not set
void midad_set_battery(midad_reader* r, int pct);   // -1 = unknown
void midad_set_device(midad_reader* r, const char* id);
int midad_take_request(midad_reader* r);
int midad_wifi_target(midad_reader* r, char* ssid, size_t ssid_cap, char* pass, size_t pass_cap);
int midad_zone_auto(midad_reader* r);
// The POSIX rule of the time zone in effect (empty when none is set) into
// `out`, NUL-terminated; returns 1 when a zone is set.
int midad_zone_posix(midad_reader* r, char* out, size_t cap);
int midad_upkeep_due(midad_reader* r);
// When the next daily upkeep is due (Unix seconds), 0 for none.
int64_t midad_upkeep_at(midad_reader* r);
void midad_start_upkeep(midad_reader* r);
// Each reply returns MIDAD_RESULT_* bits.
int midad_reply_networks(midad_reader* r, const char* list);  // "rssi\tsecure\tssid\n" lines
int midad_reply_joined(midad_reader* r);
int midad_reply_time(midad_reader* r, int64_t utc, const char* tz, const char* posix);
int midad_reply_progress(midad_reader* r, uint32_t done, uint32_t total);
int midad_reply_failed(midad_reader* r, const char* why);
int midad_reply_manifest(midad_reader* r, const uint8_t* text, size_t len);
// For an install after a restart (the version found is remembered, the
// signed manifest is not): 1 = verified, newer, install it (the app is not
// told); 0 = the app was answered instead, *result = its MIDAD_RESULT_* bits.
int midad_take_manifest(midad_reader* r, const uint8_t* text, size_t len, int* result);
int midad_update_file(midad_reader* r, char* path, size_t cap, uint32_t* size, uint32_t* build);
void midad_hash_begin(midad_reader* r);
void midad_hash_update(midad_reader* r, const uint8_t* data, size_t len);
int midad_hash_ok(midad_reader* r);
uint32_t midad_version(char* out, size_t cap);  // returns the build number
int64_t midad_time_floor(void);
// Sleep screen: kind (0 gray, 1 B/W) | 4 when it is the clock; -1 = none.
// The reading progress is drawn once (no 4: nothing to wake for).
int midad_sleep_screen(midad_reader* r, uint8_t* base, uint8_t* lsb, uint8_t* msb, int rotation);
// The clock without the reader (deep-sleep wakes): settings blob for RTC
// memory, the whole face, or the two B/W frames of a minute change.
size_t midad_clock_blob(midad_reader* r, uint8_t* out, size_t cap);
int midad_clock_face(const uint8_t* blob, size_t len, int64_t utc, int battery, uint8_t* base, uint8_t* lsb, uint8_t* msb, int rotation);
// The panel rectangle a minute's update refreshes (the time box, turned,
// widened to whole bytes along the columns). 0, or -1 on a bad blob.
int midad_clock_window(const uint8_t* blob, size_t len, int rotation, uint16_t* x, uint16_t* y, uint16_t* w, uint16_t* h);
int midad_clock_minute(const uint8_t* blob, size_t len, int64_t utc_old, int64_t utc_new, uint8_t* old_base, uint8_t* new_base, int rotation);
// 1 when going from utc_old to utc_new needs the whole face (a new local day
// or hour), 0 when the time box will do.
int midad_clock_needs_full(const uint8_t* blob, size_t len, int64_t utc_old, int64_t utc_new);
// Up to three centred text lines on a white frame (any line may be null).
void midad_message(uint8_t* base, int rotation, const char* l1, const char* l2, const char* l3);

// Platform services the library imports.
void* x4_alloc(size_t size, size_t align);
void x4_free(void* p);
// Size of a file; -1 if it is not there, -2 if it is but will not open.
int64_t x4_file_size(const char* path);
int x4_file_read(const char* path, uint32_t offset, uint8_t* buf, uint32_t len);
int x4_file_write(const char* path, const uint8_t* buf, uint32_t len);
void x4_log(const uint8_t* msg, size_t len);
uint32_t x4_millis(void);
void x4_panic(const uint8_t* msg, size_t len) __attribute__((noreturn));

#ifdef __cplusplus
}
#endif
