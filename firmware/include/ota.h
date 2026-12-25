// Over-the-air updates on the X4: the release the library verified is
// written to the app slot the device is not running, checked, and made the
// boot slot; the new build is then on trial until it shows its first screen.
#pragma once

#include <stddef.h>
#include <stdint.h>

#include "rahl.h"

namespace ota {

// What the other app slot holds: nothing, an earlier Raḥl, or another
// firmware (the stock Xteink one, which an update replaces).
enum class Other { Empty, Rahl, Foreign };
Other otherSlot();

// Is there a second app slot to update into? The BOOX Picco's table has one
// slot only, so its updates come over the USB cable.
bool canInstall();

// Early in setup, with the card mounted. A build installed over the air
// counts its boots in /rahl/ota_trial.txt; three that never reach a
// screen switch back to the build before it. `sleepAfter` is set when the
// update was installed during sleep (go back to sleep once it works).
void bootCheck(bool* sleepAfter);

// The reader drew a screen: this build works. Cancels the bootloader's
// rollback (when it has one) and ends the trial.
void markHealthy();

// Download the release the library verified (rahl_update_file), write it
// to the other slot, check its signature hash and image, and switch the
// boot slot to it. `progress(done, total)` as it downloads. On failure
// nothing is switched and `why` says what happened; on success the caller
// restarts into the new build.
bool install(rahl_reader* r, void (*progress)(size_t done, size_t total), bool duringSleep, char* why, size_t whyCap);

// After install() during sleep, when the reader was woken meanwhile: the
// new build shows the page instead of going back to sleep. Takes the
// reader lock (the trial file is on the card).
void wakeAfterInstall();

}  // namespace ota
