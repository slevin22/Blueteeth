/*
 * Prints HID input reports to the console at a readable rate. Controllers
 * send hundreds of reports a second, more than a serial terminal can show
 * (or USB stdio can carry without stalling the run loop), so each device's
 * reports are counted and only sampled.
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

// Turns the sampled report lines on or off. Timing stats are always kept;
// printing is turned off during capacity tests so it can't disturb them.
void report_log_set_printing(bool enabled);

// Prints report timing stats for every connected device (report_stats.h).
void report_log_print_stats(void);

// Clears every device's timing stats, to start a measurement.
void report_log_reset_stats(void);

#endif // REPORT_LOG_H
