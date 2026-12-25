// Over-the-air updates on the X4. See ota.h.
//
// Slots: the stock table has app0 and app1. `flash.py install` put Raḥl in
// the slot stock did not boot from; the first update therefore goes into
// the stock firmware's slot (the user is warned, and the computer backup
// restores it), and from then on updates alternate between the two.
//
// Trial: the Arduino core's own "mark this build valid at boot" is turned
// off (verifyRollbackLater in main.cpp), so a build installed here stays
// PENDING_VERIFY until markHealthy(). A bootloader with rollback support
// then boots the previous slot after any reset before that point; for one
// without, bootCheck() counts boots and switches back after three.
#include "ota.h"

#include <Arduino.h>
#include <SDCardManager.h>
#include <esp_app_desc.h>
#include <esp_ota_ops.h>
#include <esp_partition.h>

#include <cstdio>
#include <cstring>

#include "net.h"
#include "panel.h"

namespace ota {
namespace {

constexpr const char* kTrial = "/rahl/ota_trial.txt";
constexpr int kMaxTrialBoots = 3;

struct Trial {
  uint32_t build = 0;
  char slot[17] = {0};
  char prev[17] = {0};
  int boots = 0;
  bool sleep = false;
};

bool readTrial(Trial& t) {
  char buf[200];
  const int n = x4_file_read(kTrial, 0, reinterpret_cast<uint8_t*>(buf), sizeof buf - 1);
  if (n <= 0) return false;
  buf[n] = 0;
  for (char* line = strtok(buf, "\n"); line; line = strtok(nullptr, "\n")) {
    char* eq = strchr(line, '=');
    if (!eq) continue;
    *eq = 0;
    const char* v = eq + 1;
    if (!strcmp(line, "build")) t.build = strtoul(v, nullptr, 10);
    if (!strcmp(line, "slot")) snprintf(t.slot, sizeof t.slot, "%s", v);
    if (!strcmp(line, "prev")) snprintf(t.prev, sizeof t.prev, "%s", v);
    if (!strcmp(line, "boots")) t.boots = atoi(v);
    if (!strcmp(line, "sleep")) t.sleep = atoi(v) != 0;
  }
  return t.slot[0] != 0;
}

bool writeTrial(const Trial& t) {
  char buf[200];
  const int n = snprintf(buf, sizeof buf, "build=%lu\nslot=%s\nprev=%s\nboots=%d\nsleep=%d\n",
                         static_cast<unsigned long>(t.build), t.slot, t.prev, t.boots, t.sleep ? 1 : 0);
  return x4_file_write(kTrial, reinterpret_cast<const uint8_t*>(buf), n) == 0;
}

struct Download {
  esp_ota_handle_t handle;
  rahl_reader* reader;
  void (*progress)(size_t, size_t);
  esp_err_t err;
};

bool toFlash(void* ctx, const uint8_t* data, size_t len) {
  auto* d = static_cast<Download*>(ctx);
  {
    ReaderLock lock;
    rahl_hash_update(d->reader, data, len);
  }
  d->err = esp_ota_write(d->handle, data, len);
  return d->err == ESP_OK;
}

void onProgress(void* ctx, size_t done, size_t total) {
  auto* d = static_cast<Download*>(ctx);
  if (d->progress) d->progress(done, total);
}

}  // namespace

bool canInstall() {
  const esp_partition_t* next = esp_ota_get_next_update_partition(nullptr);
  return next && next != esp_ota_get_running_partition();
}

Other otherSlot() {
  const esp_partition_t* run = esp_ota_get_running_partition();
  const esp_partition_t* next = esp_ota_get_next_update_partition(nullptr);
  if (!next || next == run) return Other::Empty;
  uint8_t magic = 0xFF;
  if (esp_partition_read(next, 0, &magic, 1) != ESP_OK || magic != 0xE9) return Other::Empty;
  esp_app_desc_t desc;
  if (esp_ota_get_partition_description(next, &desc) != ESP_OK) return Other::Foreign;
  const esp_app_desc_t* mine = esp_app_get_description();
  const bool same = strncmp(desc.project_name, mine->project_name, sizeof desc.project_name) == 0;
  rahl_logf("ota: running %s, other slot %s holds \"%s\" %s (%s)", run->label, next->label, desc.project_name, desc.version,
             same ? "Rahl" : "another firmware");
  return same ? Other::Rahl : Other::Foreign;
}

void bootCheck(bool* sleepAfter) {
  *sleepAfter = false;
  Trial t;
  if (!readTrial(t)) return;
  const esp_partition_t* run = esp_ota_get_running_partition();
  if (strcmp(run->label, t.slot) != 0) {
    // The bootloader went back on its own, or the unit was reflashed.
    rahl_logf("ota: build %lu in %s did not stay; running %s", static_cast<unsigned long>(t.build), t.slot, run->label);
    SdMan.remove(kTrial);
    return;
  }
  t.boots++;
  rahl_logf("ota: build %lu on trial, boot %d", static_cast<unsigned long>(t.build), t.boots);
  if (t.boots > kMaxTrialBoots) {
    const esp_partition_t* prev = esp_partition_find_first(ESP_PARTITION_TYPE_APP, ESP_PARTITION_SUBTYPE_ANY, t.prev);
    if (prev && esp_ota_set_boot_partition(prev) == ESP_OK) {
      rahl_logf("ota: build %lu never reached a page in %d boots: back to %s", static_cast<unsigned long>(t.build),
                 kMaxTrialBoots, t.prev);
      SdMan.remove(kTrial);
      rahl_log_flush(true);
      panel_message("UPDATE FAILED", "The new version did not start. Going back to the previous one.", nullptr);
      delay(2000);
      esp_restart();
    }
  }
  writeTrial(t);
  *sleepAfter = t.sleep;
}

void markHealthy() {
  static bool done = false;
  if (done) return;
  done = true;
  const esp_partition_t* run = esp_ota_get_running_partition();
  esp_ota_img_states_t st;
  // PENDING_VERIFY under a bootloader with rollback; NEW under one without
  // (it never moves the state on), kept tidy all the same.
  if (esp_ota_get_state_partition(run, &st) == ESP_OK && (st == ESP_OTA_IMG_PENDING_VERIFY || st == ESP_OTA_IMG_NEW)) {
    esp_ota_mark_app_valid_cancel_rollback();
    rahl_logf("ota: %s marked good", run->label);
  }
  Trial t;
  if (readTrial(t)) {
    rahl_logf("ota: build %lu works", static_cast<unsigned long>(t.build));
    SdMan.remove(kTrial);
  }
}

void wakeAfterInstall() {
  ReaderLock lock;
  Trial t;
  if (!readTrial(t) || !t.sleep) return;
  t.sleep = false;
  if (writeTrial(t)) rahl_logf("ota: woken during the install: build %lu will show the page", static_cast<unsigned long>(t.build));
}

bool install(rahl_reader* r, void (*progress)(size_t, size_t), bool duringSleep, char* why, size_t whyCap) {
  char path[160];
  uint32_t size = 0, build = 0;
  {
    ReaderLock lock;
    if (!rahl_update_file(r, path, sizeof path, &size, &build)) {
      snprintf(why, whyCap, "Check for updates first.");
      return false;
    }
  }
  const esp_partition_t* run = esp_ota_get_running_partition();
  const esp_partition_t* next = esp_ota_get_next_update_partition(nullptr);
  if (!next || next == run) {
    snprintf(why, whyCap, "There is no second app slot to install into.");
    return false;
  }
  if (size == 0 || size > next->size) {
    snprintf(why, whyCap, "The update (%lu KB) does not fit the slot.", static_cast<unsigned long>(size / 1024));
    return false;
  }
  rahl_logf("ota: installing build %lu (%lu bytes) into %s", static_cast<unsigned long>(build),
             static_cast<unsigned long>(size), next->label);
  Download d{0, r, progress, ESP_OK};
  // Erases as it writes, so a big slot does not cost a long erase up front.
  esp_err_t e = esp_ota_begin(next, OTA_WITH_SEQUENTIAL_WRITES, &d.handle);
  if (e != ESP_OK) {
    snprintf(why, whyCap, "Could not open the update slot (%s).", esp_err_to_name(e));
    return false;
  }
  {
    ReaderLock lock;
    rahl_hash_begin(r);
  }
  const uint32_t t = millis();
  const long got = net::download(path, size, toFlash, onProgress, &d, why, whyCap);
  bool ok;
  {
    ReaderLock lock;
    ok = rahl_hash_ok(r) != 0;
  }
  if (got < 0 || d.err != ESP_OK || !ok) {
    esp_ota_abort(d.handle);
    if (d.err != ESP_OK) snprintf(why, whyCap, "Writing the update failed (%s).", esp_err_to_name(d.err));
    else if (got >= 0) snprintf(why, whyCap, "The download does not match the signed release; nothing was installed.");
    rahl_logf("ota: failed after %ld bytes: %s", got, why);
    return false;
  }
  // esp_ota_end checks the image itself (header, segments, its SHA-256).
  e = esp_ota_end(d.handle);
  if (e != ESP_OK) {
    snprintf(why, whyCap, "The new firmware failed its image check (%s).", esp_err_to_name(e));
    return false;
  }
  Trial trial;
  trial.build = build;
  snprintf(trial.slot, sizeof trial.slot, "%s", next->label);
  snprintf(trial.prev, sizeof trial.prev, "%s", run->label);
  trial.sleep = duringSleep;
  {
    ReaderLock lock;  // the card: the prefetch task may be reading it
    if (!writeTrial(trial)) rahl_logf("ota: could not write the trial file (no boot counting)");
  }
  e = esp_ota_set_boot_partition(next);
  if (e != ESP_OK) {
    {
      ReaderLock lock;
      SdMan.remove(kTrial);
    }
    snprintf(why, whyCap, "Could not switch to the new firmware (%s).", esp_err_to_name(e));
    return false;
  }
  rahl_logf("ota: build %lu installed in %lu ms; restarting into %s", static_cast<unsigned long>(build),
             static_cast<unsigned long>(millis() - t), next->label);
  return true;
}

}  // namespace ota
