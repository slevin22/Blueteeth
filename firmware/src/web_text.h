/*
 * The pure part of the node's own web pages (docs/gui-plan.md, "Small setup
 * and status page on each node"): HTML output with escaping, HTTP request
 * parsing, form fields and the setup token check, and the pages themselves
 * from plain data. No lwIP, no hardware: tested on the host
 * (tests/test_web_text.c). node_page.c serves them.
 *
 * Everything shown that came from outside the firmware (network names from a
 * scan, the room name) goes through web_put_escaped(). Passwords are never
 * part of any page. The status page is open to the whole network, so its data
 * has no place for the Wi-Fi network's name or a device's.
 */

#ifndef WEB_TEXT_H
#define WEB_TEXT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// =============================================================================
// Constants
// =============================================================================

enum {
    WEB_TOKEN_LENGTH   = 32,  // hex digits (128 random bits)
    WEB_MAX_PATH       = 32,  // longer paths are cut (they're 404s anyway)
    WEB_MAX_BODY       = 600, // the setup form: token, names and a password, %-encoded
    WEB_MAX_SSID       = 32,
    WEB_MAX_PASSWORD   = 63,
    WEB_MIN_PASSWORD   = 8,   // WPA2; 0 for an open network
    WEB_REFRESH_S      = 30,  // the status page's meta refresh
};

typedef enum {
    WEB_METHOD_OTHER,
    WEB_METHOD_GET,
    WEB_METHOD_HEAD,
    WEB_METHOD_POST,
} web_method_t;

typedef enum {
    WEB_PARSE_MORE, // not all there yet
    WEB_PARSE_OK,   // headers (and a POST's body) complete
    WEB_PARSE_BAD,  // malformed, or the body is over WEB_MAX_BODY
} web_parse_t;

// =============================================================================
// Types
// =============================================================================

// Output into a fixed buffer; `overflow` once something didn't fit (the
// text stays terminated).
typedef struct {
    char  *data;
    size_t size;
    size_t used;
    bool   overflow;
} web_out_t;

typedef struct {
    web_method_t method;
    char         path[WEB_MAX_PATH + 1]; // without the query
    size_t       header_length;          // up to and including the blank line
    size_t       content_length;         // 0 if none was given
} web_request_t;

// A connected device on the status page.
typedef struct {
    bool        le;   // Bluetooth LE, else Classic Bluetooth
    int8_t      rssi; // dBm, 0 not known yet
} web_device_t;

typedef struct {
    const char         *room;    // the room name from the service, "" if none yet
    const char         *serial4; // the board's serial, last 4 hex digits
    uint8_t             version[3];
    uint32_t            uptime_s;
    bool                wifi_up;
    bool                wifi_stored; // a network is stored
    int8_t              wifi_rssi; // dBm, 0 unknown
    const char         *link;      // "USB", "Wi-Fi" or "Offline: <reason>"
    bool                bluetooth_on;
    const web_device_t *devices;
    int                 device_count;
} web_status_t;

// A network the setup page offers.
typedef struct {
    const char *ssid;
    int8_t      rssi; // dBm, 0 unknown
    bool        secured;
} web_network_t;

typedef struct {
    const char          *serial4;
    const char          *token; // WEB_TOKEN_LENGTH hex digits
    const web_network_t *networks;
    int                  network_count;
    uint32_t             minutes_left;
    const char          *error; // shown above the form, or NULL
} web_setup_t;

// =============================================================================
// Public API: output
// =============================================================================

void web_out_init(web_out_t *out, char *buffer, size_t size);
void web_put(web_out_t *out, const char *text);
void web_putf(web_out_t *out, const char *format, ...)
#if defined(__GNUC__) || defined(__clang__)
    __attribute__((format(printf, 2, 3)))
#endif
    ;
// `length` bytes of `text` (stops early at a NUL), safe in HTML text and in
// a double- or single-quoted attribute: & < > " ' become entities, control
// characters U+FFFD.
void web_put_escaped(web_out_t *out, const char *text, size_t length);

// =============================================================================
// Public API: requests and forms
// =============================================================================

// Parses what has arrived of one request.
web_parse_t web_parse_request(const char *data, size_t length, web_request_t *request);

// The value of `name` in an application/x-www-form-urlencoded body, decoded
// ('+' and %XX) into `out` and terminated. Returns its length; -1 if it's
// missing; -2 if it's badly encoded, holds a NUL or a control character, or
// doesn't fit in `out` (`out` then holds a partial value: don't use it).
int web_form_field(const char *body, size_t length, const char *name, char *out,
                   size_t out_size);

// Whether `given` is the session token (constant time over its length).
bool web_token_equal(const char *token, const char *given);

// Fills `out` (WEB_TOKEN_LENGTH + 1) with the hex form of 16 random bytes.
void web_token_from_bytes(const uint8_t random[16], char *out);

// Checks a network chosen on the setup page; NULL if fine, else the reason
// in words.
const char *web_check_network(const char *ssid, const char *password);

// =============================================================================
// Public API: pages (headers and body)
// =============================================================================

void web_render_status(web_out_t *out, const web_status_t *status);
void web_render_setup(web_out_t *out, const web_setup_t *setup);
// After the setup form was taken: the node leaves the setup network.
void web_render_joining(web_out_t *out, const char *ssid);
// A short page with a status line ("404 Not Found") and one sentence.
void web_render_error(web_out_t *out, const char *status, const char *text);

#endif // WEB_TEXT_H
