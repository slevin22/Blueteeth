/*
 * Prints HID input reports to the console at a readable rate. Controllers
 * send hundreds of reports a second, more than a serial terminal can show
 * (or USB stdio can carry without stalling the run loop), so each device's
 * reports are counted and only sampled, when the console asks to see them.
 */

#ifndef REPORT_LOG_H
#define REPORT_LOG_H

#include <stdbool.h>
#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Logs one report from device `id` on transport `transport` ("classic"/"le").
void report_log_report(const char *transport, uint16_t id, const uint8_t *report, uint16_t len);

// Prints a device's final timing stats and forgets it, when it disconnects.
void report_log_forget(const char *transport, uint16_t id);

// Turns the sampled report lines on or off (off at start). They show what a
// device sends, a keyboard's keys included, so they are for a person at the
// console only: see report_log_to_screen(). Timing stats are always kept.
void report_log_set_printing(bool enabled);

// Shows one line that mustn't be kept on the console's screen: report bytes, a
// passkey, a Wi-Fi network's name or password. Drops it if what is printed now
// goes anywhere else (a LOG frame, a log file, the service). Provided by the
// platform: here on the Pico, serial_link.c on the ESP32, pc_main.c on a PC.
void report_log_to_screen(const char *line);

// The same, formatted as printf does (lines over 159 characters are cut).
void report_log_private(const char *format, ...)
#if defined(__GNUC__) || defined(__clang__)
    __attribute__((format(printf, 1, 2)))
#endif
    ;

// Prints report timing stats for every connected device (report_stats.h).
void report_log_print_stats(void);

// Clears every device's timing stats, to start a measurement.
void report_log_reset_stats(void);

#endif // REPORT_LOG_H
