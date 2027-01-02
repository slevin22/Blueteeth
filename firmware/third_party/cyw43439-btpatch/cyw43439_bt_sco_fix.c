/*
 * cyw43439_bt_sco_fix - implementation. See cyw43439_bt_sco_fix.h and FIX.md.
 * License: Apache-2.0.
 *
 * All addresses below are in the CYW43439 BT core's own address space (the host
 * reaches them over the SDIO backplane at 0x19000000 + addr). They are facts
 * about Infineon's firmware; none of Infineon's code is reproduced here. The
 * redirect stub (STUB_WORDS) is our own position-independent ARM Thumb-2 code.
 */
#include "cyw43439_bt_sco_fix.h"

/* --- Patchram unit (ROM->RAM redirect) layout in BT-core memory --------------
 * VALUE table : 0x000D0000 + 4*slot   -> the 32-bit value substituted for the
 *                                        ROM dword at the target (here: a b.w).
 * TARGET table: 0x00310000 + 4*slot    -> (ROM byte address of the patched dword) >> 2.
 * ENABLE bitmap: 0x00310204 (slots 0-31) / 0x00310208 (slots 32-63), bit = slot%32.
 * Infineon uses slots 1-19; 20+ are free. We use slot 51. */
#define PATCH_SLOT        51u
#define VALUE_ADDR        (0x000D0000u + 4u * PATCH_SLOT)   /* 0x000D00CC */
#define TARGET_ADDR       (0x00310000u + 4u * PATCH_SLOT)   /* 0x003100CC */
#define BITMAP_ADDR       0x00310208u                        /* slots 32-63 */
#define BITMAP_BIT        (PATCH_SLOT - 32u)                 /* bit 19 */

/* Hook site: the SCO buffer allocator front-end 0x5AEE6 (`push {r4-r6,lr}`,
 * unaligned), so we patch the next aligned dword at 0x5AEE8 and return into the
 * body at 0x5AEEC. The patch value is `b.w STUB_ADDR`. */
#define HOOK_SITE_ADDR    0x0005AEE8u
#define HOOK_SITE_EXPECT  0x48154601u   /* `mov r1,r0 ; ldr r0,=0x2082B0` - the dword we overwrite */
#define TARGET_WORD       (HOOK_SITE_ADDR >> 2)             /* 0x00016BBA */

/* Where the redirect stub lives: the last 256 bytes of patch RAM (0xD0000-0xD8000).
 * The ROM never touches this; only the host-downloaded patch does. Position
 * independent, so these exact bytes work here. */
#define STUB_ADDR         0x000D7F00u
#define PATCH_VALUE       0xB80AF07Du   /* `b.w 0xD7F00` encoded for a patched dword at 0x5AEE8 */

/*
 * The redirect stub (our own code). Pseudocode:
 *     if (*(u32*)0x2082B4 == 0) {          // SCO buffer pool not created yet?
 *         *(u32*)0x202598 = POOL_SIZE;     // set the payload size the ROM left 0
 *         ((void(*)(void))0x5AC1C)();       // run the (previously-skipped) pool init
 *     }
 *     r1 = r0; r0 = &0x2082B0;             // replay the two overwritten instructions
 *     return to 0x5AEEC;                    // continue the original allocator
 * Word 3 holds the `movw r2,#POOL_SIZE`; it is the only size-dependent word.
 */
#define STUB_NWORDS 14u
static const uint32_t STUB_WORDS[STUB_NWORDS] = {
    0x68094908u, /* 00: ldr r1,[pc,#...](0x2082B4 ptr via lit) ; ldr r1,[r1]   */
    0xB403B949u, /* 04: cbnz r1,.+ (pool exists -> skip) ; push {r0,r1}         */
    0x680A4907u, /* 08: ldr r1,[pc,#...] ; ldr r2,[r1]                          */
    0xF641B912u, /* 0C: cbnz r2,.+ ; movw r2,#0x1800  <-- size word (default)   */
    0x600A0200u, /* 10: (movw r2 cont) ; str r2,[r1]                            */
    0x47984B05u, /* 14: ldr r3,[pc,#...](0x5AC1C|1) ; blx r3                     */
    0x4601BC03u, /* 18: pop {r0,r1} ; mov r1,r0                                 */
    0xF8DF4804u, /* 1C: ldr r0,[pc,#...](0x2082B0) ; (ldr.w pc cont)            */
    0x4760C014u, /* 20: ldr.w ip,[pc,#0x14](0x5AEEC|1) ; bx ip                  */
    0x002082B4u, /* 24: literal: &pool_block_ptr                               */
    0x00202598u, /* 28: literal: &pool_payload_size                           */
    0x0005AC1Du, /* 2C: literal: 0x5AC1C | 1 (pool init, thumb)                */
    0x002082B0u, /* 30: literal: &pool_free_ptr                               */
    0x0005AEEDu, /* 34: literal: 0x5AEEC | 1 (return into allocator body)      */
};

/* Size-dependent value of STUB_WORDS[3] (`movw r2,#size`). */
void cyw43439_bt_sco_log(const char *msg);
void cyw43439_bt_sco_logv(const char *msg);
static uint32_t stub_word3_for_size(cyw43439_sco_pool_size_t size) {
    switch (size) {
        case CYW43439_SCO_POOL_1CONN: return 0xF241B912u; /* movw r2,#0x1000 */
        case CYW43439_SCO_POOL_3CONN: return 0xF242B912u; /* movw r2,#0x2000 */
        case CYW43439_SCO_POOL_DEFAULT:
        default:                      return 0xF641B912u; /* movw r2,#0x1800 */
    }
}

cyw43439_sco_fix_result_t cyw43439_bt_sco_fix_apply(
    cyw43439_bt_read32_fn  read32,
    cyw43439_bt_write32_fn write32,
    void                  *ctx,
    cyw43439_sco_pool_size_t size) {

    if (!cyw43439_bt_sco_core_ready(read32, ctx)) { cyw43439_bt_sco_log("core not ready (BT not up)"); return CYW43439_SCO_FIX_ERR_NOT_READY; }

    /* 1. Slot 51 already enabled? Then it must be ours (idempotent re-apply) - not a collision with another patch.
     *    NOTE: once enabled, a backplane read of the hook site returns the PATCHED word (patchram is applied in
     *    the memory view), so the original-firmware signature can only be checked while the slot is still free. */
    uint32_t bitmap = read32(ctx, BITMAP_ADDR);
    if (bitmap & (1u << BITMAP_BIT)) {
        if (read32(ctx, TARGET_ADDR) != TARGET_WORD ||
            read32(ctx, VALUE_ADDR)  != PATCH_VALUE) {
            cyw43439_bt_sco_log("pool: slot 51 held by another patch");
            return CYW43439_SCO_FIX_ERR_SLOT_BUSY;
        }
        if (read32(ctx, STUB_ADDR + 4u * 3u) == stub_word3_for_size(size)) {
            return CYW43439_SCO_FIX_OK;   /* already installed with this size: leave the live stub untouched */
        }
        /* ours but a different pool size: fall through and rewrite the stub */
    } else if (read32(ctx, HOOK_SITE_ADDR) != HOOK_SITE_EXPECT) {
        /* 2. Free slot: verify the hook-site signature so we never patch an unknown firmware. */
        cyw43439_bt_sco_log("pool: hook-site signature mismatch (unsupported firmware)");
        return CYW43439_SCO_FIX_ERR_SIGNATURE;
    }

    /* 3. Write the redirect stub into patch RAM (size-adjusted word 3). */
    for (uint32_t i = 0; i < STUB_NWORDS; i++) {
        uint32_t w = (i == 3) ? stub_word3_for_size(size) : STUB_WORDS[i];
        write32(ctx, STUB_ADDR + 4u * i, w);
    }

    /* 4. Install the patchram slot: value, then target, then enable LAST. */
    write32(ctx, VALUE_ADDR,  PATCH_VALUE);
    write32(ctx, TARGET_ADDR, TARGET_WORD);
    write32(ctx, BITMAP_ADDR, bitmap | (1u << BITMAP_BIT));

    /* 5. Verify the install stuck. */
    if (read32(ctx, VALUE_ADDR)  != PATCH_VALUE ||
        read32(ctx, TARGET_ADDR) != TARGET_WORD ||
        !(read32(ctx, BITMAP_ADDR) & (1u << BITMAP_BIT)) ||
        read32(ctx, STUB_ADDR + 4u * 3u) != stub_word3_for_size(size)) {
        cyw43439_bt_sco_log("pool: readback verify failed");
        return CYW43439_SCO_FIX_ERR_VERIFY;
    }
    cyw43439_bt_sco_logv("pool fix installed");
    return CYW43439_SCO_FIX_OK;
}

const char *cyw43439_btpatch_version(void) { return CYW43439_BTPATCH_VERSION; }

const char *cyw43439_sco_fix_result_str(cyw43439_sco_fix_result_t r) {
    switch (r) {
        case CYW43439_SCO_FIX_OK:            return "ok";
        case CYW43439_SCO_FIX_ERR_SIGNATURE: return "unsupported firmware (hook-site signature mismatch, nothing written)";
        case CYW43439_SCO_FIX_ERR_SLOT_BUSY: return "patchram slot in use by another patch (nothing written)";
        case CYW43439_SCO_FIX_ERR_NOT_READY: return "BT core not up yet (nothing written)";
        case CYW43439_SCO_FIX_ERR_VERIFY:    return "readback mismatch after install (patch may be partial)";
        default:                             return "unknown error";
    }
}

/* Read-only: 1 = pool fix installed (ours), 0 = free + original signature, -1 = unsupported firmware, -2 = slot busy. */
int cyw43439_bt_sco_fix_state(cyw43439_bt_read32_fn read32, void *ctx) {
    if (read32(ctx, BITMAP_ADDR) & (1u << BITMAP_BIT))
        return (read32(ctx, TARGET_ADDR) == TARGET_WORD && read32(ctx, VALUE_ADDR) == PATCH_VALUE) ? 1 : -2;
    return read32(ctx, HOOK_SITE_ADDR) == HOOK_SITE_EXPECT ? 0 : -1;
}

static cyw43439_sco_log_fn s_log; static void *s_log_user;
void cyw43439_bt_sco_set_log_callback(cyw43439_sco_log_fn fn, void *user) { s_log = fn; s_log_user = user; }
void cyw43439_bt_sco_log(const char *msg) { if (s_log) s_log(msg, s_log_user); }

static int s_log_level;
void cyw43439_bt_sco_set_log_level(int level) { s_log_level = level; }
void cyw43439_bt_sco_logv(const char *msg) { if (s_log_level > 0) cyw43439_bt_sco_log(msg); }

bool cyw43439_bt_sco_core_ready(cyw43439_bt_read32_fn read32, void *ctx) {
    uint32_t sp = read32(ctx, 0), rv = read32(ctx, 4);
    return sp >= 0x200000u && sp < 0x230000u && (rv & 1u) && rv < 0x90000u;
}
