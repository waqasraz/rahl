// Wi-Fi, SNTP and HTTPS on the X4 (ESP32-S3, Arduino core 3.3 on
// ESP-IDF 5.5). The radio is on only while the reader serves a request;
// nothing is written to NVS (the stock firmware's calibration lives there).
//
// HTTPS uses the core's mbedTLS (TLS 1.2) against the roots in certs.h.
// Every release the library installs is Ed25519-signed and hashed, so when
// a verified handshake fails (a CA change) the request is retried without
// verification instead of leaving the device unable to update.
//
// The core's mbedTLS takes its buffers from internal RAM (~40 KB a
// connection), which the reader has mostly spent by the time the radio
// comes on: handshakes failed with -32512 and downloads died mid-way with
// -76 (internal heap down to 3 KB). TLS allocations go to PSRAM instead,
// falling back to internal RAM on a board without it.
#include "net.h"

#include <Arduino.h>
#include <HTTPClient.h>
#include <NetworkClientSecure.h>
#include <WiFi.h>
#include <esp_heap_caps.h>
#include <esp_sntp.h>
#include <esp_wifi.h>
#include <mbedtls/platform.h>

#include <cstdlib>
#include <cstring>

#include "certs.h"
#include "rahl.h"
#include "panel.h"

#ifndef RAHL_UPDATE_SERVER
#define RAHL_UPDATE_SERVER "https://rahl-ota-production.up.railway.app"
#endif

namespace net {
namespace {

String gServer = RAHL_UPDATE_SERVER;
bool gOn = false;
uint32_t gOnSince = 0;
bool (*gCancel)() = nullptr;
// Why the station last disconnected (WIFI_REASON_*), for the user's message.
volatile int gDisconnectReason = 0;

void setWhy(char* why, size_t cap, const char* fmt, ...) {
  if (!why || !cap) return;
  va_list ap;
  va_start(ap, fmt);
  vsnprintf(why, cap, fmt, ap);
  va_end(ap);
}

void* tlsCalloc(size_t n, size_t size) {
  return heap_caps_calloc_prefer(n, size, 2, MALLOC_CAP_SPIRAM | MALLOC_CAP_8BIT, MALLOC_CAP_INTERNAL | MALLOC_CAP_8BIT);
}

void tlsFree(void* p) { heap_caps_free(p); }

void onEvent(arduino_event_id_t event, arduino_event_info_t info) {
  if (event == ARDUINO_EVENT_WIFI_STA_DISCONNECTED) gDisconnectReason = info.wifi_sta_disconnected.reason;
}

const char* userAgent() {
  static char ua[48];
  if (!ua[0]) {
    char v[24];
    rahl_version(v, sizeof v);
    snprintf(ua, sizeof ua, "rahl-x4/%s", v);
  }
  return ua;
}

}  // namespace

void setServer(const char* base) {
  if (base && *base) gServer = base;
  while (gServer.endsWith("/")) gServer.remove(gServer.length() - 1);
}

void setCancel(bool (*cancel)()) { gCancel = cancel; }

bool cancelled() { return gCancel && gCancel(); }

bool on() {
  if (gOn) return true;
  const uint32_t t = millis();
  WiFi.persistent(false);  // keep NVS untouched
  static bool hooked = false;
  if (!hooked) {
    // Before any TLS context exists, so every block is freed by its own allocator.
    mbedtls_platform_set_calloc_free(tlsCalloc, tlsFree);
    WiFi.onEvent(onEvent);
    hooked = true;
  }
  if (!WiFi.mode(WIFI_STA)) {
    rahl_logf("wifi: could not start the radio");
    return false;
  }
  // The default would put the stack's config in NVS; RAM is enough.
  esp_wifi_set_storage(WIFI_STORAGE_RAM);
  WiFi.setSleep(true);
  gOn = true;
  gOnSince = t;
  rahl_logf("wifi: on in %lu ms, free heap %u KiB", static_cast<unsigned long>(millis() - t),
             static_cast<unsigned>(ESP.getFreeHeap() / 1024));
  return true;
}

void off() {
  if (!gOn) return;
  WiFi.disconnect(true, true);
  WiFi.mode(WIFI_OFF);
  gOn = false;
  rahl_logf("wifi: off after %lu s on, free heap %u KiB", static_cast<unsigned long>((millis() - gOnSince) / 1000),
             static_cast<unsigned>(ESP.getFreeHeap() / 1024));
}

bool isJoined() { return gOn && WiFi.status() == WL_CONNECTED; }

int scan(char* out, size_t cap) {
  if (!on() || !out || !cap) return -1;
  out[0] = 0;
  const int n = WiFi.scanNetworks(/*async=*/false, /*show_hidden=*/false);
  if (n < 0) {
    rahl_logf("wifi: scan failed (%d)", n);
    return -1;
  }
  size_t len = 0;
  for (int i = 0; i < n; i++) {
    const String ssid = WiFi.SSID(i);
    if (ssid.isEmpty() || ssid.indexOf('\n') >= 0 || ssid.indexOf('\t') >= 0) continue;
    const int secure = WiFi.encryptionType(i) == WIFI_AUTH_OPEN ? 0 : 1;
    const int w = snprintf(out + len, cap - len, "%d\t%d\t%s\n", static_cast<int>(WiFi.RSSI(i)), secure, ssid.c_str());
    if (w < 0 || static_cast<size_t>(w) >= cap - len) break;
    len += w;
  }
  WiFi.scanDelete();
  rahl_logf("wifi: %d networks", n);
  return n;
}

bool join(const char* ssid, const char* pass, char* why, size_t whyCap) {
  if (!on()) {
    setWhy(why, whyCap, "Wi-Fi could not be started.");
    return false;
  }
  if (WiFi.status() == WL_CONNECTED && WiFi.SSID() == ssid) return true;
  WiFi.disconnect(false, true);
  gDisconnectReason = 0;
  const uint32_t t = millis();
  WiFi.begin(ssid, (pass && *pass) ? pass : nullptr);
  while (millis() - t < 20000) {
    if (cancelled()) {
      rahl_logf("wifi: join %s cancelled after %lu ms", ssid, static_cast<unsigned long>(millis() - t));
      setWhy(why, whyCap, "Cancelled.");
      WiFi.disconnect(false, true);
      return false;
    }
    const wl_status_t st = WiFi.status();
    if (st == WL_CONNECTED) {
      rahl_logf("wifi: joined %s in %lu ms, %s, rssi %d", ssid, static_cast<unsigned long>(millis() - t),
                 WiFi.localIP().toString().c_str(), static_cast<int>(WiFi.RSSI()));
      return true;
    }
    const int r = gDisconnectReason;
    if (r == WIFI_REASON_AUTH_FAIL || r == WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT || r == WIFI_REASON_HANDSHAKE_TIMEOUT ||
        r == WIFI_REASON_802_1X_AUTH_FAILED) {
      setWhy(why, whyCap, "%s did not accept the password.", ssid);
      WiFi.disconnect(false, true);
      return false;
    }
    // Not found on any channel: the driver retries the scan by itself, so
    // give that a few seconds, but not the whole connection deadline.
    if (r == WIFI_REASON_NO_AP_FOUND && millis() - t > 5000) break;
    delay(100);
  }
  const int r = gDisconnectReason;
  rahl_logf("wifi: join %s failed, status %d, reason %d", ssid, static_cast<int>(WiFi.status()), r);
  if (r == WIFI_REASON_NO_AP_FOUND) {
    setWhy(why, whyCap, "%s is not in reach. Move closer or choose another Wi-Fi network.", ssid);
  } else {
    setWhy(why, whyCap, "Could not join %s (reason %d).", ssid, r);
  }
  WiFi.disconnect(false, true);
  return false;
}

int64_t sntpTime(uint32_t timeoutMs) {
  if (!isJoined()) return 0;
  esp_sntp_stop();
  esp_sntp_setoperatingmode(ESP_SNTP_OPMODE_POLL);
  esp_sntp_setservername(0, "pool.ntp.org");
  esp_sntp_setservername(1, "time.google.com");
  esp_sntp_setservername(2, "time.cloudflare.com");
  sntp_set_sync_status(SNTP_SYNC_STATUS_RESET);
  esp_sntp_init();
  const uint32_t t = millis();
  while (millis() - t < timeoutMs && !cancelled()) {
    if (sntp_get_sync_status() == SNTP_SYNC_STATUS_COMPLETED) {
      esp_sntp_stop();
      const int64_t now = static_cast<int64_t>(time(nullptr));
      rahl_logf("sntp: %lld in %lu ms", static_cast<long long>(now), static_cast<unsigned long>(millis() - t));
      return now;
    }
    delay(50);
  }
  esp_sntp_stop();
  rahl_logf("sntp: no answer in %lu ms", static_cast<unsigned long>(timeoutMs));
  return 0;
}

namespace {

constexpr uint32_t kStallMs = 15000;

// Wait until `s` has data; false when it stalls, the connection ends or
// the wait is cancelled.
bool waitData(NetworkClient* s, const uint32_t& lastData) {
  while (!s->available()) {
    if (!s->connected() || millis() - lastData > kStallMs || cancelled()) return false;
    delay(2);
  }
  return true;
}

// One CRLF-terminated line (a chunk header), without the line end.
bool readLine(NetworkClient* s, char* out, size_t cap, uint32_t& lastData) {
  size_t n = 0;
  for (;;) {
    if (!waitData(s, lastData)) return false;
    const int c = s->read();
    if (c < 0) {
      if (millis() - lastData > kStallMs) return false;
      delay(2);
      continue;
    }
    lastData = millis();
    if (c == '\n') break;
    if (c != '\r' && n + 1 < cap) out[n++] = static_cast<char>(c);
  }
  out[n] = 0;
  return true;
}

// One GET of `path` on the update server; the body goes to `sink`. Returns
// the HTTP status, or < 0 on failure; `*got` is how many bytes reached the
// sink either way (a retry must not repeat them).
int fetch(const char* path, bool verify, size_t expect, Sink sink, Progress progress, void* ctx, size_t* got, char* why,
          size_t whyCap) {
  *got = 0;
  const String url = gServer + path;
  const bool https = gServer.startsWith("https://");
  NetworkClientSecure tls;
  NetworkClient plain;
  if (https) {
    if (verify) {
      tls.setCACert(kUpdateRootCAs);
    } else {
      tls.setInsecure();
    }
    tls.setHandshakeTimeout(20);
  }
  HTTPClient http;
  http.setReuse(false);
  http.setConnectTimeout(10000);
  http.setTimeout(15000);
  http.setUserAgent(userAgent());
  if (!http.begin(https ? static_cast<NetworkClient&>(tls) : plain, url)) {
    setWhy(why, whyCap, "Bad update server address.");
    return -1;
  }
  const uint32_t tStart = millis();
  // The body is read off the stream here, so the framing is ours to undo.
  static const char* kHeaders[] = {"Transfer-Encoding"};
  http.collectHeaders(kHeaders, 1);
  if (cancelled()) {
    setWhy(why, whyCap, "Cancelled.");
    http.end();
    return -1;
  }
  const int code = http.GET();
  rahl_devlogf("https %s: %d after %lu ms%s", path, code, static_cast<unsigned long>(millis() - tStart), verify ? "" : " (unverified)");
  if (code <= 0) {
    setWhy(why, whyCap, "Could not reach the update server (%s).", http.errorToString(code).c_str());
    rahl_logf("https %s%s: %s", path, verify ? "" : " (unverified)", http.errorToString(code).c_str());
    http.end();
    return code < 0 ? code : -1;
  }
  if (code != 200 && code != 206) {
    setWhy(why, whyCap, "The update server answered %d.", code);
    http.end();
    return code;
  }
  const bool chunked = http.header("Transfer-Encoding").equalsIgnoreCase("chunked");
  const int size = chunked ? -1 : http.getSize();  // -1 when the length is not known
  const size_t total = size > 0 ? static_cast<size_t>(size) : expect;
  NetworkClient* stream = http.getStreamPtr();
  static uint8_t buf[4096];
  size_t done = 0;
  uint32_t lastData = millis();
  // Pass up to `want` bytes from the stream to the sink. Returns how many,
  // 0 when the connection has ended, -1 on a stall or when the sink
  // refuses (`why` set).
  auto pass = [&](size_t want) -> long {
    for (;;) {
      if (cancelled()) {
        setWhy(why, whyCap, "Cancelled.");
        return -1;
      }
      if (!waitData(stream, lastData)) {
        if (!stream->connected() && !stream->available()) return 0;
        setWhy(why, whyCap, "The download stalled.");
        return -1;
      }
      size_t n = stream->available();
      if (n > want) n = want;
      if (n > sizeof buf) n = sizeof buf;
      const int r = stream->readBytes(buf, n);
      if (r <= 0) {
        if (millis() - lastData > kStallMs) {
          setWhy(why, whyCap, "The download stalled.");
          return -1;
        }
        delay(2);
        continue;
      }
      lastData = millis();
      if (!sink(ctx, buf, r)) {
        setWhy(why, whyCap, "Download stopped.");
        return -1;
      }
      done += r;
      *got = done;
      if (progress) progress(ctx, done, total);
      return r;
    }
  };
  bool ok = true;
  if (chunked) {
    // Size line (hex, maybe ";extensions"), data, CRLF; size 0 ends it.
    char line[40];
    while (ok) {
      if (!readLine(stream, line, sizeof line, lastData)) {
        setWhy(why, whyCap, "The download was cut off.");
        ok = false;
        break;
      }
      size_t left = strtoul(line, nullptr, 16);
      if (left == 0) break;
      while (left) {
        const long r = pass(left);
        if (r <= 0) {
          if (r == 0) setWhy(why, whyCap, "The download was cut off.");
          ok = false;
          break;
        }
        left -= static_cast<size_t>(r);
      }
      if (ok && !readLine(stream, line, sizeof line, lastData)) {
        setWhy(why, whyCap, "The download was cut off.");
        ok = false;
      }
    }
  } else {
    // A body without a length ends when the server closes.
    while (size < 0 || done < static_cast<size_t>(size)) {
      const long r = pass(size < 0 ? sizeof buf : static_cast<size_t>(size) - done);
      if (r < 0) ok = false;
      if (r <= 0) break;
    }
  }
  http.end();
  rahl_devlogf("https %s: %u bytes in %lu ms%s", path, static_cast<unsigned>(done), static_cast<unsigned long>(millis() - tStart),
                ok ? "" : " (incomplete)");
  if (!ok) {
    if (cancelled()) setWhy(why, whyCap, "Cancelled.");
    return -1;
  }
  const size_t want = size > 0 ? static_cast<size_t>(size) : expect;
  if (want && done != want) {
    setWhy(why, whyCap, "The download ended early (%u of %u bytes).", static_cast<unsigned>(done),
           static_cast<unsigned>(want));
    return -1;
  }
  return code;
}

struct Buffer {
  char* buf;
  size_t cap;
  size_t len;
};

bool toBuffer(void* ctx, const uint8_t* data, size_t len) {
  auto* b = static_cast<Buffer*>(ctx);
  if (b->len + len + 1 > b->cap) return false;
  memcpy(b->buf + b->len, data, len);
  b->len += len;
  b->buf[b->len] = 0;
  return true;
}

}  // namespace

int get(const char* path, char* buf, size_t cap, size_t* len, char* why, size_t whyCap) {
  if (!isJoined()) {
    setWhy(why, whyCap, "Not connected to Wi-Fi.");
    return -1;
  }
  for (int verify = 1; verify >= 0; verify--) {
    if (cancelled()) {
      setWhy(why, whyCap, "Cancelled.");
      return -1;
    }
    Buffer b{buf, cap, 0};
    buf[0] = 0;
    size_t got = 0;
    const int code = fetch(path, verify != 0, 0, toBuffer, nullptr, &b, &got, why, whyCap);
    // A transport failure with verification is retried without it: the
    // library checks the signature of anything that matters.
    if (code < 0 && verify) continue;
    if (len) *len = b.len;
    return code;
  }
  return -1;
}

long download(const char* path, size_t expect, Sink sink, Progress progress, void* ctx, char* why, size_t whyCap) {
  if (!isJoined()) {
    setWhy(why, whyCap, "Not connected to Wi-Fi.");
    return -1;
  }
  if (cancelled()) {
    setWhy(why, whyCap, "Cancelled.");
    return -1;
  }
  size_t got = 0;
  int code = fetch(path, true, expect, sink, progress, ctx, &got, why, whyCap);
  // Retried unverified only when nothing reached the sink (the handshake
  // itself failed); the library's hash check guards the bytes.
  if (code < 0 && got == 0 && !cancelled()) code = fetch(path, false, expect, sink, progress, ctx, &got, why, whyCap);
  if (code != 200) return -1;
  return static_cast<long>(got);
}

}  // namespace net
