/*
 * Prints HID input reports to the console at a readable rate. Controllers
 * send hundreds of reports a second, more than a serial terminal can show
 * (or USB stdio can carry without stalling the run loop), so each device's
 * reports are counted and only sampled.
 */

#ifndef REPORT_LOG_H
#define REPORT_LOG_H

#include <stdint.h>

// =============================================================================
// Public API
// =============================================================================

// Logs one report from device `id` on transport `transport` ("classic"/"le").
void report_log_report(const char *transport, uint16_t id, const uint8_t *report, uint16_t len);

// Forgets a device's counters when it disconnects.
void report_log_forget(const char *transport, uint16_t id);

#endif // REPORT_LOG_H
