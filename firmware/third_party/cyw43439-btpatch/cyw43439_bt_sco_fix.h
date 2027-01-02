/*
 * cyw43439_bt_sco_fix - make HFP/SCO (eSCO voice) work on the Infineon CYW43439
 *
 * The CYW43439 Bluetooth firmware shipped with pico-sdk (RM2 module; e.g. the
 * Pimoroni Pico Plus 2 W) crashes when a Synchronous_Connection (SCO/eSCO, used
 * by HFP voice) is set up: the controller resets ~tens of ms into link setup and
 * the host (BTstack) is never told, so the connection appears to hang. This is
 * pico-sdk issue #1461, which Infineon has not fixed.
 *
 * ROOT CAUSE (reverse-engineered from the BT-core firmware, confirmed on hardware):
 * the controller's SCO audio-buffer POOL is never created. The boot-time pool
 * initialiser bails out because its payload-size word is left at 0, and neither
 * the ROM nor Infineon's RAM patch ever sets it. When SCO link-start tries to
 * allocate the connection's two audio buffers, the allocator finds no pool and
 * executes a firmware assert that re-arms the controller watchdog and spins -
 * i.e. a deliberate panic, not a hardware fault. The watchdog then resets the
 * BT core. (This is why disabling the watchdog from the host did not help: the
 * panic re-arms it.)
 *
 * THE FIX: install a tiny redirect (via the firmware's own "patchram" ROM->RAM
 * hook unit) at the SCO buffer allocator so that, on the first SCO allocation, it
 * sets the pool payload size and runs the (otherwise-skipped) pool initialiser.
 * Once the pool exists the allocation succeeds, no assert fires, and SCO link
 * setup proceeds. The buffers are freed back to the pool on disconnect, so the
 * fix is stable across repeated calls.
 *
 * This is original work: the redirect stub is our own ARM Thumb-2 code and the
 * install sequence is our own. It references fixed addresses in Infineon's
 * firmware but contains none of Infineon's code. See FIX.md for the full writeup.
 *
 * TARGET FIRMWARE: the CYW43439 BT firmware in pico-sdk 2.1.1 (BT-core ChipID
 * 0x1545A9AF). The patch verifies a signature at the hook site before applying
 * and refuses on mismatch, so it will not corrupt a different firmware build.
 *
 * License: Apache-2.0.
 */
#ifndef CYW43439_BT_SCO_FIX_H
#define CYW43439_BT_SCO_FIX_H

#include <stdint.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Library version. Runtime getter: cyw43439_btpatch_version(). */
#define CYW43439_BTPATCH_VERSION_MAJOR 0
#define CYW43439_BTPATCH_VERSION_MINOR 3
#define CYW43439_BTPATCH_VERSION_PATCH 6
#define CYW43439_BTPATCH_VERSION       "0.4.0"
const char *cyw43439_btpatch_version(void);

/*
 * ORDERING CONTRACT (read this before calling anything below)
 *  0. DO NOT CALL ANYTHING THAT TOUCHES THE BACKPLANE (apply*, probe, poll, read_stats, read_diag, core_ready,
 *     debug_force_reset) BEFORE THE FIRST HCI_STATE_WORKING. Measured on hardware: a backplane read between
 *     cyw43_arch_init() and the first BT power-on hard-faults (UsageFault, then a watchdog boot loop) - the cyw43
 *     bus is not usable until BTstack first powers HCI on. The NOT_READY / ERR_NOT_READY / CORE_DOWN / valid==false
 *     results can NOT protect that window (the call faults before it can answer); gate on your own "HCI up" flag.
 *  1. Apply only AFTER the BT firmware (and Infineon's RAM patch) is downloaded and the BT core is running
 *     (e.g. btstack HCI_STATE_WORKING), and BEFORE the first SCO/eSCO link is set up.
 *  2. Call from the cyw43 async context: inside CYW43_THREAD_ENTER/EXIT (or from a btstack/cyw43 callback
 *     already running on that context). The *_cyw43 wrappers do raw cyw43_ll backplane transfers and do NOT
 *     take the lock themselves.
 *  3. The patch lives in BT-core RAM: after ANY BT-core reset or firmware reload it is gone and must be
 *     applied again (cyw43439_bt_sco_poll_cyw43() does this for you). The reset also drops the HCI link
 *     state, so the host must tear down and re-establish SCO.
 *  4. Applying while the patch is already live is a harmless no-op returning OK (running counters kept).
 *  5. CYW43_THREAD_ENTER/EXIT is recursive (pico async_context uses a recursive mutex): adding it when you are
 *     already on the cyw43/BTstack async context is harmless, so wrap every call if unsure.
 *  6. Unknown firmware: the call returns ERR_SIGNATURE and writes NOTHING. Slot owned by someone else:
 *     ERR_SLOT_BUSY, nothing written. Neither is fatal; the controller simply stays unpatched.
 */

/*
 * Backplane word accessors into BT-core memory.
 *
 * The BT core's memory is visible to the host over the CYW43439 SDIO backplane
 * at host address 0x19000000 + bt_addr. These callbacks must perform a single
 * 32-bit read/write at that location. `ctx` is passed through untouched (use it
 * for your cyw43_ll_t* or driver handle). See cyw43439_bt_sco_fix_cyw43.c for a
 * ready-made pico-sdk/cyw43 binding.
 *
 * bt_addr is a BT-core address in [0, 0x01000000); the accessor adds the
 * 0x19000000 window base itself (or not - see the cyw43 binding, which does).
 */
typedef uint32_t (*cyw43439_bt_read32_fn)(void *ctx, uint32_t bt_addr);
typedef void     (*cyw43439_bt_write32_fn)(void *ctx, uint32_t bt_addr, uint32_t value);

/* Pool size to reserve for SCO audio buffers. One SCO connection needs 0x930
 * bytes; DEFAULT (0x1800) covers one link with headroom. Use _3CONN only if you
 * run multiple simultaneous SCO links. The size is carved once from the BT-core
 * heap (~33 KB free) and returned to the pool on each disconnect. */
typedef enum {
    CYW43439_SCO_POOL_1CONN   = 0x1000, /* minimal: one link, ~1.7 KB spare */
    CYW43439_SCO_POOL_DEFAULT = 0x1800, /* recommended: one link + headroom  */
    CYW43439_SCO_POOL_3CONN   = 0x2000, /* multiple simultaneous links       */
} cyw43439_sco_pool_size_t;

typedef enum {
    CYW43439_SCO_FIX_OK = 0,
    CYW43439_SCO_FIX_ERR_SIGNATURE = -1,  /* hook-site signature mismatch: wrong/unknown firmware; nothing written */
    CYW43439_SCO_FIX_ERR_SLOT_BUSY = -2,  /* patchram slot 51 already in use by something else; nothing written  */
    CYW43439_SCO_FIX_ERR_NOT_READY = -4,  /* BT core not up (not powered / firmware not loaded yet): nothing written; retry later */
    CYW43439_SCO_FIX_ERR_VERIFY    = -3,  /* readback after install did not match; patch may be partial          */
} cyw43439_sco_fix_result_t;

/* NOTE: only call this after the first HCI_STATE_WORKING (see ordering contract 0); it cannot guard the pre-power window.
 * Measured: after the first power-on it stays true across BTstack HCI_POWER_OFF/ON (the BT core is NOT reset by an HCI
 * power cycle on CYW43, and the patch survives it - the next apply returns OK "already applied"). It goes false only
 * when the chip itself loses power (WL_REG_ON toggle). Practical meaning: poll()'s reset recovery is for a genuine
 * controller crash (the rare silent reset), not for HCI power cycling.
 *
 * True when the BT core answers on the backplane (ROM vector table readable: initial SP in RAM, odd reset vector in ROM).
 * Before the first HCI_STATE_WORKING / while HCI is powered off the window reads as garbage or zeros: this is how the
 * library tells "controller not up" from "up but unpatched". Firmware-independent. Cheap (2 reads). */
bool cyw43439_bt_sco_core_ready(cyw43439_bt_read32_fn read32, void *ctx);
bool cyw43439_bt_sco_core_ready_cyw43(void *cyw43_ll);

/* Human-readable text for a result code ("ok", "unknown firmware (signature mismatch)", ...). Never NULL. */
const char *cyw43439_sco_fix_result_str(cyw43439_sco_fix_result_t r);

/*
 * Apply the SCO buffer-pool fix.
 *
 * Call this ONCE after the BT firmware (and Infineon's RAM patch, if any) have
 * been downloaded and the BT core is up, and BEFORE any SCO/HFP use. It writes a
 * redirect stub into BT-core patch RAM and enables a patchram slot; it does not
 * disturb the vendor's own patch slots.
 *
 * The patch lives in BT-core RAM and is therefore lost if the BT core is reset
 * or the firmware is re-downloaded. With the fix in place SCO setup no longer
 * resets the core, but if you otherwise reset/reload the BT core, call this again.
 *
 * `size` selects the pool size (CYW43439_SCO_POOL_DEFAULT is a good default).
 *
 * Returns CYW43439_SCO_FIX_OK on success, or a negative code (see enum) on which
 * NOTHING harmful has been left behind except as noted for ERR_VERIFY.
 */
cyw43439_sco_fix_result_t cyw43439_bt_sco_fix_apply(
    cyw43439_bt_read32_fn  read32,
    cyw43439_bt_write32_fn write32,
    void                  *ctx,
    cyw43439_sco_pool_size_t size);

/*
 * Optional ready-made pico-sdk / cyw43 binding (link cyw43439_bt_sco_fix_cyw43.c).
 * Pass the cyw43_ll_t* (e.g. &cyw43_state.cyw43_ll) as a void*; the binding adds
 * the 0x19000000 BT-core window base and uses cyw43_ll_{read,write}_backplane_mem.
 * Must be called from the cyw43 async context (same rules as other cyw43_ll calls).
 */
cyw43439_sco_fix_result_t cyw43439_bt_sco_fix_apply_cyw43(void *cyw43_ll,
                                                          cyw43439_sco_pool_size_t size);

/*
 * SCO/eSCO voice OVER HCI (mic + playback). Requires the pool fix (apply it first, or use
 * cyw43439_bt_sco_apply_all). Installs six patchram hooks (slots 52,55,56,57,58,61; stubs at patch RAM
 * 0xD7400-0xD7F00, scratch 0xD6C00-0xD6C7F) so the controller (1) accepts host->controller SCO packets
 * instead of raising Hardware_Error and (2) delivers decoded voice to the host as 60-byte HCI SCO
 * packets (CVSD: 2 per 7.5 ms; mSBC: 1 x 60-byte frame), with correct Number_Of_Completed_Packets flow control. Call after BT bring-up,
 * from the cyw43 context, like the pool fix; re-apply after any controller reset. Same result codes.
 * Host side: BTstack with ENABLE_SCO_OVER_HCI, HCI_HOST_SCO_PACKET_LEN 120 (see README).
 */
cyw43439_sco_fix_result_t cyw43439_bt_sco_hci_apply(cyw43439_bt_read32_fn read32,
                                                    cyw43439_bt_write32_fn write32, void *ctx);

/* Pool fix + SCO-over-HCI in one call (what most users want). */
cyw43439_sco_fix_result_t cyw43439_bt_sco_apply_all(cyw43439_bt_read32_fn read32,
                                                    cyw43439_bt_write32_fn write32, void *ctx,
                                                    cyw43439_sco_pool_size_t size);

/* cyw43 bindings (link cyw43439_bt_sco_fix_cyw43.c): pass &cyw43_state.cyw43_ll. */
/* Diagnostics for the SCO-over-HCI hooks. The counters live in controller RAM (patch RAM 0xD6010..0xD601C) and are
 * only reachable over the backplane: poll at <= 1 Hz while audio runs. */
typedef struct {
    bool     valid;           /* FALSE = BT core not up, nothing below is meaningful (all zero). "active == false" with valid == true means: up, but hooks gone (reset) */
    bool     active;          /* all hooks still installed; FALSE after a controller reset (patchram is volatile) */
    uint32_t tx_overflow;     /* host SCO packets dropped because the controller's playback ring was full */
    uint32_t tx_underrun;     /* 7.5 ms intervals in which the playback ring held less than one frame (audible gap) */
    uint32_t mic_skipped;     /* mic frames not forwarded because the host-bound HCI ring was nearly full */
    uint32_t mic_alloc_fail;  /* mic frames lost because the controller was out of message buffers */
} cyw43439_sco_hci_stats_t;

bool cyw43439_bt_sco_hci_is_active(cyw43439_bt_read32_fn read32, void *ctx);
void cyw43439_bt_sco_hci_read_stats(cyw43439_bt_read32_fn read32, void *ctx, cyw43439_sco_hci_stats_t *st);
void cyw43439_bt_sco_hci_clear_stats(cyw43439_bt_write32_fn write32, void *ctx);
bool cyw43439_bt_sco_hci_is_active_cyw43(void *cyw43_ll);
void cyw43439_bt_sco_hci_read_stats_cyw43(void *cyw43_ll, cyw43439_sco_hci_stats_t *st);
void cyw43439_bt_sco_hci_clear_stats_cyw43(void *cyw43_ll);

/* ---- Read-only state probe (no writes): tells "unsupported firmware" apart from "not applied" / "applied". ---- */
typedef enum {
    CYW43439_SCO_STATE_UNSUPPORTED_FIRMWARE = 0, /* hook-site signature mismatch: not the pico-sdk 2.1.1 BT firmware; apply is a no-op error */
    CYW43439_SCO_STATE_NOT_APPLIED          = 1, /* supported firmware, patch absent (never applied, or lost to a controller reset)           */
    CYW43439_SCO_STATE_APPLIED              = 2, /* pool fix + all SCO-over-HCI hooks installed                                               */
    CYW43439_SCO_STATE_PARTIAL              = 3, /* some of our hooks installed, not all (interrupted apply)                                  */
    CYW43439_SCO_STATE_SLOT_BUSY            = 4, /* a patchram slot we need holds someone else's patch                                        */
    CYW43439_SCO_STATE_CORE_DOWN            = 5, /* BT core not up yet (not powered / firmware not loaded); nothing can be said about the patch */
} cyw43439_sco_state_t;
cyw43439_sco_state_t cyw43439_bt_sco_probe(cyw43439_bt_read32_fn read32, void *ctx);
const char *cyw43439_sco_state_str(cyw43439_sco_state_t s);
cyw43439_sco_state_t cyw43439_bt_sco_probe_cyw43(void *cyw43_ll);

/* ---- One-call reset recovery ---- */
typedef enum {
    CYW43439_SCO_POLL_NONE            = 0, /* hooks live (or nothing was ever applied): nothing to do                              */
    CYW43439_SCO_POLL_RESET_RECOVERED = 1, /* controller had reset; hooks re-applied OK, stats cleared. Host MUST drop/redo SCO.     */
    CYW43439_SCO_POLL_NOT_READY       = 3, /* BT core not up (pre-HCI_STATE_WORKING, or HCI powered off): nothing done; stays armed, recovers when it returns */
    CYW43439_SCO_POLL_RECOVER_FAILED  = 2, /* controller had reset and re-apply failed (see cyw43439_bt_sco_last_error()); retry later */
} cyw43439_sco_poll_t;
/* poll() cost/safety: when the hooks are live it does 18 four-byte backplane reads (value/target/enable per hook) and
 * no writes. It is safe at any time after a successful apply - in A2DP, idle or SCO - and also catches a reset
 * while idle (the patch is gone either way). Call it from a ~1 Hz timer; no need to gate it on SCO being up. */
/* Optional: called from inside poll() right after a successful recovery (same context as the poll call). */
typedef void (*cyw43439_sco_reset_cb)(void *user);
void cyw43439_bt_sco_set_reset_callback(cyw43439_sco_reset_cb cb, void *user);
/* Call at ~1 Hz while a SCO link is up (cheap: 3 backplane words per hook when live). Only acts after a successful
 * cyw43439_bt_sco_apply_all*() / hci_apply*() in this boot. */
cyw43439_sco_poll_t cyw43439_bt_sco_poll(cyw43439_bt_read32_fn read32, cyw43439_bt_write32_fn write32, void *ctx,
                                         cyw43439_sco_pool_size_t size);
cyw43439_sco_poll_t cyw43439_bt_sco_poll_cyw43(void *cyw43_ll, cyw43439_sco_pool_size_t size);
uint32_t cyw43439_bt_sco_reset_count(void);                 /* resets detected+recovered since boot */
cyw43439_sco_fix_result_t cyw43439_bt_sco_last_error(void); /* result of the most recent failed (re-)apply */

/* ---- Reset diagnostics ----
 * Healthy value: hooks_mask == CYW43439_SCO_HOOKS_MASK_FULL (0xBF: hooks 0-5 + pool fix). 0 after a reset.
 * hooks_mask: bit i = SCO-over-HCI hook i (table order in cyw43439_bt_sco_hci_data.h) still installed; bit 7 = pool fix.
 * After a controller reset it reads 0 (patchram is volatile) - the hooks do not die one by one; the whole core restarts.
 * flight_*: last-stage markers written by the EXPERIMENTAL instrumented stubs in tools/patch/flight/ (see
 * SCO-OVER-HCI.md). They stay 0 with the shipped stubs. */
#define CYW43439_SCO_HOOKS_MASK_FULL 0xBFu
typedef struct {
    bool     valid;              /* FALSE = BT core not up: hooks_mask etc. are 0 and mean nothing */
    uint32_t hooks_mask;
    uint32_t flight_prod_stage, flight_tx_stage, flight_prod_heartbeat;
    uint32_t resets_recovered;   /* same as cyw43439_bt_sco_reset_count() */
    /* Recovery record, to tell a real crash from a false positive. poll() re-reads once before declaring a reset, so a single
     * transient bad read is filtered (counted in glitches_filtered) and never re-applies. For the last REAL recovery: */
    uint32_t glitches_filtered;           /* transient bad reads that cleared on the immediate re-read */
    uint32_t last_reset_hooks_seen;       /* hooks_mask observed at detection (0 = whole patch gone = core restart; partial = odd) */
    uint32_t last_reset_tx_active_before; /* controller's TX-active flag at the last healthy poll before the loss (nonzero = SCO playback was running) */
    uint32_t last_reset_polls_ok_before;  /* consecutive healthy polls before the loss (how long it was stable) */
} cyw43439_sco_hci_diag_t;
void cyw43439_bt_sco_hci_read_diag(cyw43439_bt_read32_fn read32, void *ctx, cyw43439_sco_hci_diag_t *d);
void cyw43439_bt_sco_hci_read_diag_cyw43(void *cyw43_ll, cyw43439_sco_hci_diag_t *d);

/* ---- Debug helpers ---- */
/* DEBUG ONLY. Simulates the symptom of a controller reset (patchram enable bits of all our slots cleared, exactly what
 * a restart leaves) so a consumer can prove poll() -> RESET_RECOVERED. It is NOT a real BT-core reset: SCO state is
 * untouched. Call only with NO SCO link up (disabling the hooks under live audio can wedge the controller). */
/* Returns the probe state read back right afterwards (expect CYW43439_SCO_STATE_NOT_APPLIED), so proof needs no second read. */
cyw43439_sco_state_t cyw43439_bt_sco_debug_force_reset(cyw43439_bt_read32_fn read32, cyw43439_bt_write32_fn write32, void *ctx);
cyw43439_sco_state_t cyw43439_bt_sco_debug_force_reset_cyw43(void *cyw43_ll);

/* Optional log sink: apply/verify failures name the hook and step ("hci:tx check: signature mismatch"). The string is
 * only valid during the call. Pass NULL to disable. */
typedef void (*cyw43439_sco_log_fn)(const char *msg, void *user);
void cyw43439_bt_sco_set_log_callback(cyw43439_sco_log_fn fn, void *user);
/* 0 = failures only (default); 1 = verbose: also "pool fix installed", "hci:<hook> installed", "already applied",
 * "reset detected: recovered (#n)" / "recover failed: <reason>", "core not ready". */
void cyw43439_bt_sco_set_log_level(int level);

cyw43439_sco_fix_result_t cyw43439_bt_sco_hci_apply_cyw43(void *cyw43_ll);
cyw43439_sco_fix_result_t cyw43439_bt_sco_apply_all_cyw43(void *cyw43_ll, cyw43439_sco_pool_size_t size);

/* Convenience wrapper using CYW43439_SCO_POOL_DEFAULT. */
static inline cyw43439_sco_fix_result_t cyw43439_bt_sco_fix_apply_default(
    cyw43439_bt_read32_fn read32, cyw43439_bt_write32_fn write32, void *ctx) {
    return cyw43439_bt_sco_fix_apply(read32, write32, ctx, CYW43439_SCO_POOL_DEFAULT);
}

#ifdef __cplusplus
}
#endif
#endif /* CYW43439_BT_SCO_FIX_H */
