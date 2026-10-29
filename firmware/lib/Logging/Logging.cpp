#include "Logging.h"

#include <cstring>

// From the quran-x4 library's platform contract (include/midad.h); declared
// here because PlatformIO builds lib/ without the project include path.
extern "C" void x4_log(const uint8_t* msg, size_t len);

void logPrintf(const char* level, const char* origin, const char* format, ...) {
  char buf[200];
  int n = snprintf(buf, sizeof buf, "%s %s: ", level, origin);
  if (n < 0) return;
  if (n > static_cast<int>(sizeof buf) - 1) n = sizeof buf - 1;
  va_list ap;
  va_start(ap, format);
  const int m = vsnprintf(buf + n, sizeof buf - n, format, ap);
  va_end(ap);
  if (m < 0) return;
  n += m;
  if (n > static_cast<int>(sizeof buf) - 1) n = sizeof buf - 1;
  // The SDK's format strings end in a newline now and then; the log adds its own.
  while (n > 0 && (buf[n - 1] == '\n' || buf[n - 1] == '\r')) n--;
  x4_log(reinterpret_cast<const uint8_t*>(buf), n);
}
