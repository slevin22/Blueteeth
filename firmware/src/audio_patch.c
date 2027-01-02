/*
 * The patch that makes voice links work on the CYW43439. See audio_patch.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "audio_patch.h"

#include <stdio.h>

#include "cyw43439_bt_sco_fix.h"
#include "pico/cyw43_arch.h"

// =============================================================================
// Public API
// =============================================================================

bool audio_patch_load(void)
{
    cyw43_thread_enter();
    cyw43439_sco_fix_result_t result =
        cyw43439_bt_sco_apply_all_cyw43(&cyw43_state.cyw43_ll, CYW43439_SCO_POOL_DEFAULT);
    cyw43_thread_exit();
    printf("[audio] radio patch: %s\n", cyw43439_sco_fix_result_str(result));
    return result == CYW43439_SCO_FIX_OK;
}

bool audio_patch_radio_restarted(void)
{
    cyw43_thread_enter();
    cyw43439_sco_poll_t state =
        cyw43439_bt_sco_poll_cyw43(&cyw43_state.cyw43_ll, CYW43439_SCO_POOL_DEFAULT);
    cyw43_thread_exit();
    return state == CYW43439_SCO_POLL_RESET_RECOVERED || state == CYW43439_SCO_POLL_RECOVER_FAILED;
}
