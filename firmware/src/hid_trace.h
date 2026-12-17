/*
 * Traces how a BLE device's HID service is read, to find the request a
 * device stops answering. Only in builds made with -DBLUETEETH_TRACE_HID_START=ON.
 *
 * Prints opcodes, handles and lengths, only for the device being started,
 * never the values: no keys (pairing is on another channel) and no keystrokes.
 */

#ifndef HID_TRACE_H
#define HID_TRACE_H

#include "btstack.h"

#if BLUETEETH_TRACE_HID_START
// Takes over BTstack's packet log, so not together with the HCI dump.
void hid_trace_init(void);

// The link being started, or HCI_CON_HANDLE_INVALID for none.
void hid_trace_link(hci_con_handle_t handle);
#else
static inline void hid_trace_init(void) {}
static inline void hid_trace_link(hci_con_handle_t handle) { (void)handle; }
#endif

#endif
