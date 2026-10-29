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

// Bits returned by midad_event().
#define MIDAD_RESULT_REDRAW 1
#define MIDAD_RESULT_FULL 2

// Rotation for midad_render() and friends.
#define MIDAD_ROT_NONE 0
#define MIDAD_ROT_CW 1   // panel x = y, panel y = 479 - x (CrossPoint "Portrait")
#define MIDAD_ROT_CCW 2  // panel x = 799 - y, panel y = x

// Keys for midad_get().
#define MIDAD_GET_BRIGHTNESS 0  // 0..100
#define MIDAD_GET_WARMTH 1      // 0..100
#define MIDAD_GET_ONEBIT 2
#define MIDAD_GET_FULL_EVERY 3

// Reader lifecycle. midad_open reads /quran/pack.idx, /quran/pages.bin,
// /midad/state.txt and /midad/midad.cfg; null on failure (see midad_error).
midad_reader* midad_open(uint32_t caps);
void midad_close(midad_reader* r);
const char* midad_error(void);

int midad_event(midad_reader* r, int ev, int a, int b);
// 0 = gray planes written, 1 = B/W only (lsb/msb untouched, may be null), -1 = error.
int midad_render(midad_reader* r, uint8_t* base, uint8_t* lsb, uint8_t* msb, int rotation);
int midad_prefetch(midad_reader* r);
int midad_sleep_card(midad_reader* r, uint8_t* base, uint8_t* lsb, uint8_t* msb, int rotation);
void midad_invalidate(midad_reader* r);
void midad_save(midad_reader* r);
int midad_is_reading(midad_reader* r);
uint16_t midad_page(midad_reader* r);
int midad_get(midad_reader* r, int key);

// Integer value of a key in /midad/midad.cfg, or `def`.
int midad_cfg_int(const char* key, int def);
// Up to three centred text lines on a white frame (any line may be null).
void midad_message(uint8_t* base, int rotation, const char* l1, const char* l2, const char* l3);

// Platform services the library imports.
void* x4_alloc(size_t size, size_t align);
void x4_free(void* p);
int64_t x4_file_size(const char* path);
int x4_file_read(const char* path, uint32_t offset, uint8_t* buf, uint32_t len);
int x4_file_write(const char* path, const uint8_t* buf, uint32_t len);
void x4_log(const uint8_t* msg, size_t len);
uint32_t x4_millis(void);
void x4_panic(const uint8_t* msg, size_t len) __attribute__((noreturn));

#ifdef __cplusplus
}
#endif
