// Logging shim for the FreeInk SDK libraries, which were written against
// CrossPoint's lib/Logging. They only use LOG_ERR / LOG_INF / LOG_DBG; the
// lines go to the serial console and to /midad/midad.log through x4_log.
#pragma once

#include <Arduino.h>

#include <cstdarg>
#include <cstdio>

void logPrintf(const char* level, const char* origin, const char* format, ...);

#define LOG_ERR(origin, format, ...) logPrintf("ERR", origin, format, ##__VA_ARGS__)
#define LOG_INF(origin, format, ...) logPrintf("INF", origin, format, ##__VA_ARGS__)
#ifdef MIDAD_LOG_DEBUG
#define LOG_DBG(origin, format, ...) logPrintf("DBG", origin, format, ##__VA_ARGS__)
#else
#define LOG_DBG(origin, format, ...)
#endif
