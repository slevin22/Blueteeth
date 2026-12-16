/*
 * The boot-time reset report on the ESP32 (resets.h; docs/ota.md, "extra
 * resets"): why the node restarted, from esp_reset_reason(), and what the
 * previous boot left in RTC memory that a reset keeps (its uptime, the
 * restart it asked for, how far it got). A power cycle loses the history.
 */

#include "resets.h"

#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include "btstack.h"
#include "esp_attr.h"
#include "esp_system.h"

enum {
    RESETS_MAGIC   = 0x52425253, // "RBRS"
    RESETS_TICK_MS = 1000,
};

typedef struct {
    uint32_t magic;
    uint32_t boots;
    uint32_t unexpected;
    uint32_t uptime_ms; // this boot's, last second it ticked
    uint8_t  planned;   // RESET_PLANNED_* this boot asked for
    uint8_t  state;     // RESET_STATE_* this boot reached
    uint32_t check;
} resets_rtc_t;

static RTC_NOINIT_ATTR resets_rtc_t resets_rtc;

// What the previous boot left, read at start.
static bool                   resets_history;
static uint32_t               resets_previous_uptime_ms;
static uint8_t                resets_previous_planned;
static uint8_t                resets_previous_state;
static esp_reset_reason_t     resets_reason;
static btstack_timer_source_t resets_timer;

static uint32_t resets_checksum(const resets_rtc_t *r)
{
    return r->magic ^ r->boots * 31u ^ r->unexpected * 131u ^ r->uptime_ms ^
           ((uint32_t)r->planned << 8 | r->state) * 2654435761u;
}

static void resets_seal(void)
{
    resets_rtc.check = resets_checksum(&resets_rtc);
}

static const char *resets_reason_text(esp_reset_reason_t reason)
{
    switch (reason) {
    case ESP_RST_POWERON:   return "power on";
    case ESP_RST_EXT:       return "reset pin";
    case ESP_RST_SW:        return "restarted by the firmware";
    case ESP_RST_PANIC:     return "crashed (panic)";
    case ESP_RST_INT_WDT:   return "interrupt watchdog: the node had stopped responding";
    case ESP_RST_TASK_WDT:  return "task watchdog: the node had stopped responding";
    case ESP_RST_WDT:       return "watchdog";
    case ESP_RST_DEEPSLEEP: return "woke from deep sleep";
    case ESP_RST_BROWNOUT:  return "brown-out (power dipped)";
    case ESP_RST_SDIO:      return "SDIO reset";
    default:                return "unknown reset";
    }
}

static bool resets_reason_unexpected(esp_reset_reason_t reason)
{
    return reason == ESP_RST_PANIC || reason == ESP_RST_INT_WDT || reason == ESP_RST_TASK_WDT ||
           reason == ESP_RST_WDT || reason == ESP_RST_BROWNOUT;
}

static const char *resets_planned_text(uint8_t planned)
{
    switch (planned) {
    case RESET_PLANNED_UPDATE:  return "into new firmware";
    case RESET_PLANNED_CONSOLE: return "from the console";
    case RESET_PLANNED_WINDOW:  return "from the window";
    default:                    return "none";
    }
}

static void resets_on_tick(btstack_timer_source_t *timer)
{
    resets_rtc.uptime_ms = btstack_run_loop_get_time_ms();
    resets_seal();
    btstack_run_loop_set_timer(timer, RESETS_TICK_MS);
    btstack_run_loop_add_timer(timer);
}

void resets_init(void)
{
    resets_reason  = esp_reset_reason();
    resets_history = resets_rtc.magic == RESETS_MAGIC &&
                     resets_rtc.check == resets_checksum(&resets_rtc) &&
                     resets_reason != ESP_RST_POWERON && resets_reason != ESP_RST_BROWNOUT;
    if (resets_history) {
        resets_previous_uptime_ms = resets_rtc.uptime_ms;
        resets_previous_planned   = resets_rtc.planned;
        resets_previous_state     = resets_rtc.state;
    } else {
        memset(&resets_rtc, 0, sizeof resets_rtc);
        resets_rtc.magic = RESETS_MAGIC;
    }
    resets_rtc.boots++;
    if (resets_reason_unexpected(resets_reason)) {
        resets_rtc.unexpected++;
    }
    resets_rtc.uptime_ms = 0;
    resets_rtc.planned   = RESET_PLANNED_NONE;
    resets_rtc.state     = 0;
    resets_seal();
}

void resets_start(void)
{
    btstack_run_loop_set_timer_handler(&resets_timer, resets_on_tick);
    btstack_run_loop_set_timer(&resets_timer, RESETS_TICK_MS);
    btstack_run_loop_add_timer(&resets_timer);
}

void resets_note(uint8_t state)
{
    resets_rtc.state |= state;
    resets_seal();
}

void resets_planned(uint8_t why)
{
    resets_rtc.planned = why;
    resets_rtc.uptime_ms = btstack_run_loop_get_time_ms();
    resets_seal();
}

bool resets_report(char *text, size_t size)
{
    bool unexpected = resets_reason_unexpected(resets_reason);
    if (resets_history) {
        snprintf(text, size,
                 "reset: %s; the previous boot ran %" PRIu32 " s (planned restart: %s%s%s); "
                 "%" PRIu32 " boots, %" PRIu32 " unexpected, since power on",
                 resets_reason_text(resets_reason), resets_previous_uptime_ms / 1000,
                 resets_planned_text(resets_previous_planned),
                 resets_previous_state & RESET_STATE_TRIAL ? "; it was new firmware on trial" : "",
                 resets_previous_state & RESET_STATE_SERVICE ? "; it had reached the service" : "",
                 resets_rtc.boots, resets_rtc.unexpected);
    } else {
        snprintf(text, size, "reset: %s (no history from before)", resets_reason_text(resets_reason));
    }
    return unexpected && resets_previous_planned == RESET_PLANNED_NONE;
}

void resets_print(void)
{
    char text[256];
    resets_report(text, sizeof text);
    printf("[resets] %s\n", text);
}
