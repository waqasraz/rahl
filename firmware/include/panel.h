// Shared between main.cpp and shim.cpp.
#pragma once

// Show up to three lines of text on the panel with a full refresh (the panic
// path and the firmware's own prompts).
void panel_message(const char* l1, const char* l2, const char* l3);

void midad_log_setup(bool enabled);
void midad_log_pause(bool paused);
void midad_log_flush(bool force);
