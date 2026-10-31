// Wi-Fi, SNTP and HTTPS for the X4: on only while a request runs.
#pragma once

#include <stddef.h>
#include <stdint.h>

namespace net {

// Radio on in station mode (nothing is written to NVS) / off.
bool on();
void off();
bool isJoined();

// Networks in range as "rssi\tsecure\tssid\n" lines (midad_reply_networks'
// format). Returns how many, or -1 when the scan failed.
int scan(char* out, size_t cap);

// Join a network (empty password = open). On failure `why` holds a
// sentence for the user.
bool join(const char* ssid, const char* pass, char* why, size_t whyCap);

// The time from public NTP servers (Unix seconds, also set as the system
// time), or 0 when none answered within `timeoutMs`.
int64_t sntpTime(uint32_t timeoutMs);

// The update server's base URL, e.g. "https://midad-ota-production.up.railway.app".
void setServer(const char* base);

// While set, joining, NTP and every transfer give up as soon as `cancel`
// returns true ("Cancelled."): the daily upkeep stops when the reader is
// woken. nullptr clears it.
void setCancel(bool (*cancel)());
bool cancelled();

// GET a small resource from the update server into `buf` (NUL-terminated,
// at most cap-1 bytes). Returns the HTTP status, or < 0 when the server
// could not be reached (`why` says what happened).
int get(const char* path, char* buf, size_t cap, size_t* len, char* why, size_t whyCap);

// GET a file of `expect` bytes, handing it to `sink` piece by piece and
// calling `progress(done, total)` as it goes. Returns the byte count, or
// -1 on failure (`why` says what happened; a sink that returns false
// stops the transfer).
using Sink = bool (*)(void* ctx, const uint8_t* data, size_t len);
using Progress = void (*)(void* ctx, size_t done, size_t total);
long download(const char* path, size_t expect, Sink sink, Progress progress, void* ctx, char* why, size_t whyCap);

}  // namespace net
