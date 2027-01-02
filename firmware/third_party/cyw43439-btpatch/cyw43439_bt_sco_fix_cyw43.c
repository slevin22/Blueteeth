/*
 * cyw43439_bt_sco_fix - optional pico-sdk / cyw43 binding.
 *
 * Provides cyw43439_bt_sco_fix_apply_cyw43(), which wires the portable fix to the
 * cyw43 driver's backplane accessors. Link this file only in a pico-sdk project
 * that has the cyw43 driver (pico_cyw43_arch / cyw43-driver). The core files
 * (cyw43439_bt_sco_fix.c/.h) have no pico-sdk dependency.
 *
 * Usage (from within the cyw43 async context / under CYW43_THREAD_ENTER, after BT
 * init and before SCO use):
 *     #include "cyw43439_bt_sco_fix.h"
 *     cyw43439_bt_sco_fix_apply_cyw43(&cyw43_state.cyw43_ll, CYW43439_SCO_POOL_DEFAULT);
 *
 * We use cyw43_ll_{read,write}_backplane_mem (byte-buffer transfers), NOT the
 * _backplane_reg word accessors: on this hardware the _reg path occasionally
 * returned stale values on backplane-register reads, and the fix's readback VERIFY
 * must be trustworthy. The _mem path is the one every on-hardware validation used.
 * Bytes are assembled little-endian explicitly so the result is host-endian-neutral.
 *
 * License: Apache-2.0.
 */
#include "cyw43439_bt_sco_fix.h"
#include "cyw43_ll.h"

/* The BT core's memory appears on the SDIO backplane at this window base. */
#define CYW43439_BT_WINDOW_BASE 0x19000000u

static uint32_t bt_read32(void *ctx, uint32_t bt_addr) {
    uint8_t b[4] = {0, 0, 0, 0};
    (void)cyw43_ll_read_backplane_mem((cyw43_ll_t *)ctx,
                                      CYW43439_BT_WINDOW_BASE + bt_addr, 4, b);
    return (uint32_t)b[0] | ((uint32_t)b[1] << 8) |
           ((uint32_t)b[2] << 16) | ((uint32_t)b[3] << 24);
}

static void bt_write32(void *ctx, uint32_t bt_addr, uint32_t value) {
    const uint8_t b[4] = {
        (uint8_t)(value & 0xFF),
        (uint8_t)((value >> 8) & 0xFF),
        (uint8_t)((value >> 16) & 0xFF),
        (uint8_t)((value >> 24) & 0xFF),
    };
    (void)cyw43_ll_write_backplane_mem((cyw43_ll_t *)ctx,
                                       CYW43439_BT_WINDOW_BASE + bt_addr, 4, b);
}

cyw43439_sco_fix_result_t cyw43439_bt_sco_fix_apply_cyw43(void *cyw43_ll,
                                                          cyw43439_sco_pool_size_t size) {
    return cyw43439_bt_sco_fix_apply(bt_read32, bt_write32, cyw43_ll, size);
}

cyw43439_sco_fix_result_t cyw43439_bt_sco_hci_apply_cyw43(void *cyw43_ll) {
    return cyw43439_bt_sco_hci_apply(bt_read32, bt_write32, cyw43_ll);
}

cyw43439_sco_fix_result_t cyw43439_bt_sco_apply_all_cyw43(void *cyw43_ll, cyw43439_sco_pool_size_t size) {
    return cyw43439_bt_sco_apply_all(bt_read32, bt_write32, cyw43_ll, size);
}

bool cyw43439_bt_sco_hci_is_active_cyw43(void *cyw43_ll) { return cyw43439_bt_sco_hci_is_active(bt_read32, cyw43_ll); }
void cyw43439_bt_sco_hci_read_stats_cyw43(void *cyw43_ll, cyw43439_sco_hci_stats_t *st) { cyw43439_bt_sco_hci_read_stats(bt_read32, cyw43_ll, st); }
void cyw43439_bt_sco_hci_clear_stats_cyw43(void *cyw43_ll) { cyw43439_bt_sco_hci_clear_stats(bt_write32, cyw43_ll); }
cyw43439_sco_state_t cyw43439_bt_sco_probe_cyw43(void *cyw43_ll) { return cyw43439_bt_sco_probe(bt_read32, cyw43_ll); }
cyw43439_sco_poll_t cyw43439_bt_sco_poll_cyw43(void *cyw43_ll, cyw43439_sco_pool_size_t size) { return cyw43439_bt_sco_poll(bt_read32, bt_write32, cyw43_ll, size); }
void cyw43439_bt_sco_hci_read_diag_cyw43(void *cyw43_ll, cyw43439_sco_hci_diag_t *d) { cyw43439_bt_sco_hci_read_diag(bt_read32, cyw43_ll, d); }
cyw43439_sco_state_t cyw43439_bt_sco_debug_force_reset_cyw43(void *cyw43_ll) { return cyw43439_bt_sco_debug_force_reset(bt_read32, bt_write32, cyw43_ll); }
bool cyw43439_bt_sco_core_ready_cyw43(void *cyw43_ll) { return cyw43439_bt_sco_core_ready(bt_read32, cyw43_ll); }
