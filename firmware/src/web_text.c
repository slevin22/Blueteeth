/*
 * The node's own web pages, pure part. See web_text.h.
 */

#include "web_text.h"

#include <stdarg.h>
#include <stdio.h>
#include <string.h>

// =============================================================================
// Constants
// =============================================================================

// Sent with every page: nothing but inline styles, no framing, forms only
// back to the node, nothing cached, no Referer.
static const char WEB_HEADERS[] =
    "Content-Type: text/html; charset=utf-8\r\n"
    "Cache-Control: no-store\r\n"
    "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; "
    "form-action 'self'; frame-ancestors 'none'\r\n"
    "X-Content-Type-Options: nosniff\r\n"
    "Referrer-Policy: no-referrer\r\n"
    "Connection: close\r\n\r\n";

static const char WEB_HEAD[] =
    "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">"
    "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">";

static const char WEB_STYLE[] =
    "<style>body{font:16px system-ui,sans-serif;margin:1em auto;max-width:34em;padding:0 1em;"
    "color:#222;background:#fff}h1{font-size:1.4em}h2{font-size:1.1em;margin-top:1.5em}"
    "table{border-collapse:collapse;width:100%}td,th{text-align:left;padding:.35em .4em;"
    "border-bottom:1px solid #ddd;vertical-align:top}th{font-weight:600}.m{color:#555;"
    "font-size:.9em}.e{color:#a00;font-weight:600}label{display:block;margin:.5em 0}"
    "input[type=text],input[type=password]{font:inherit;width:100%;box-sizing:border-box;"
    "padding:.4em}button{font:inherit;padding:.5em 1.5em;margin-top:.5em}"
    "fieldset{border:1px solid #ddd}</style></head><body>";

static const char WEB_END[] = "</body></html>";

// =============================================================================
// Output
// =============================================================================

void web_out_init(web_out_t *out, char *buffer, size_t size)
{
    out->data     = buffer;
    out->size     = size;
    out->used     = 0;
    out->overflow = size == 0;
    if (size > 0) {
        buffer[0] = '\0';
    }
}

static void web_put_bytes(web_out_t *out, const char *bytes, size_t length)
{
    if (out->size == 0) {
        return;
    }
    size_t room = out->size - 1 - out->used;
    if (length > room) {
        length        = room;
        out->overflow = true;
    }
    memcpy(out->data + out->used, bytes, length);
    out->used += length;
    out->data[out->used] = '\0';
}

void web_put(web_out_t *out, const char *text)
{
    web_put_bytes(out, text, strlen(text));
}

void web_putf(web_out_t *out, const char *format, ...)
{
    if (out->size == 0) {
        return;
    }
    size_t  room = out->size - out->used; // with the terminator
    va_list args;
    va_start(args, format);
    int n = vsnprintf(out->data + out->used, room, format, args);
    va_end(args);
    if (n < 0) {
        out->overflow = true;
        return;
    }
    if ((size_t)n >= room) {
        out->used     = out->size - 1;
        out->overflow = true;
    } else {
        out->used += (size_t)n;
    }
}

void web_put_escaped(web_out_t *out, const char *text, size_t length)
{
    for (size_t i = 0; i < length && text[i] != '\0'; i++) {
        unsigned char c = (unsigned char)text[i];
        switch (c) {
        case '&':
            web_put(out, "&amp;");
            break;
        case '<':
            web_put(out, "&lt;");
            break;
        case '>':
            web_put(out, "&gt;");
            break;
        case '"':
            web_put(out, "&quot;");
            break;
        case '\'':
            web_put(out, "&#39;");
            break;
        default:
            if (c < 0x20 || c == 0x7F) {
                web_put(out, "&#xFFFD;");
            } else {
                web_put_bytes(out, (const char *)&c, 1);
            }
            break;
        }
    }
}

static void web_put_text(web_out_t *out, const char *text)
{
    web_put_escaped(out, text, strlen(text));
}

// "-55 dBm (good)", or "not read yet".
static void web_put_signal(web_out_t *out, int8_t rssi)
{
    if (rssi == 0) {
        web_put(out, "not read yet");
        return;
    }
    const char *word = rssi >= -60 ? "good" : rssi >= -75 ? "fair" : "weak";
    web_putf(out, "%d dBm (%s)", rssi, word);
}

static void web_put_title(web_out_t *out, const char *room, const char *serial4)
{
    if (room != NULL && room[0] != '\0') {
        web_put_text(out, room);
    } else {
        web_put(out, "Blueteeth node ");
        web_put_text(out, serial4);
    }
}

// =============================================================================
// Requests and forms
// =============================================================================

static bool web_starts_with_nocase(const char *text, size_t length, const char *prefix)
{
    size_t n = strlen(prefix);
    if (length < n) {
        return false;
    }
    for (size_t i = 0; i < n; i++) {
        char a = text[i];
        char b = prefix[i];
        if (a >= 'A' && a <= 'Z') {
            a = (char)(a - 'A' + 'a');
        }
        if (b >= 'A' && b <= 'Z') {
            b = (char)(b - 'A' + 'a');
        }
        if (a != b) {
            return false;
        }
    }
    return true;
}

web_parse_t web_parse_request(const char *data, size_t length, web_request_t *request)
{
    memset(request, 0, sizeof *request);
    // The end of the headers.
    size_t end = 0;
    for (size_t i = 0; i + 3 < length; i++) {
        if (data[i] == '\r' && data[i + 1] == '\n' && data[i + 2] == '\r' && data[i + 3] == '\n') {
            end = i + 4;
            break;
        }
    }
    if (end == 0) {
        return WEB_PARSE_MORE;
    }
    request->header_length = end;

    // Request line: METHOD SP target SP version.
    size_t line_end = 0;
    while (line_end < end && data[line_end] != '\r') {
        line_end++;
    }
    const char *space = memchr(data, ' ', line_end);
    if (space == NULL) {
        return WEB_PARSE_BAD;
    }
    size_t method_length = (size_t)(space - data);
    if (method_length == 3 && memcmp(data, "GET", 3) == 0) {
        request->method = WEB_METHOD_GET;
    } else if (method_length == 4 && memcmp(data, "HEAD", 4) == 0) {
        request->method = WEB_METHOD_HEAD;
    } else if (method_length == 4 && memcmp(data, "POST", 4) == 0) {
        request->method = WEB_METHOD_POST;
    } else {
        request->method = WEB_METHOD_OTHER;
    }
    size_t at = method_length + 1;
    if (at >= line_end || data[at] != '/') {
        // Absolute-form targets ("http://host/path") are proxies' business.
        return WEB_PARSE_BAD;
    }
    size_t path_length = 0;
    while (at < line_end && data[at] != ' ' && data[at] != '?') {
        if (path_length < WEB_MAX_PATH) {
            request->path[path_length++] = data[at];
        }
        at++;
    }
    request->path[path_length] = '\0';

    // Headers: only Content-Length matters.
    size_t line = line_end + 2;
    while (line + 2 <= end) {
        size_t next = line;
        while (next < end && data[next] != '\r') {
            next++;
        }
        if (next == line) {
            break; // the blank line
        }
        if (web_starts_with_nocase(&data[line], next - line, "content-length:")) {
            size_t value = 0;
            bool   digit = false;
            for (size_t i = line + 15; i < next; i++) {
                char c = data[i];
                if (c == ' ' || c == '\t') {
                    if (digit) {
                        break;
                    }
                    continue;
                }
                if (c < '0' || c > '9') {
                    return WEB_PARSE_BAD;
                }
                digit = true;
                value = value * 10 + (size_t)(c - '0');
                if (value > WEB_MAX_BODY) {
                    return WEB_PARSE_BAD;
                }
            }
            if (!digit) {
                return WEB_PARSE_BAD;
            }
            request->content_length = value;
        }
        line = next + 2;
    }
    if (request->method == WEB_METHOD_POST && length < end + request->content_length) {
        return WEB_PARSE_MORE;
    }
    return WEB_PARSE_OK;
}

static int web_hex_value(char c)
{
    if (c >= '0' && c <= '9') {
        return c - '0';
    }
    if (c >= 'a' && c <= 'f') {
        return c - 'a' + 10;
    }
    if (c >= 'A' && c <= 'F') {
        return c - 'A' + 10;
    }
    return -1;
}

int web_form_field(const char *body, size_t length, const char *name, char *out, size_t out_size)
{
    size_t name_length = strlen(name);
    size_t at          = 0;
    while (at < length) {
        size_t pair_end = at;
        while (pair_end < length && body[pair_end] != '&') {
            pair_end++;
        }
        if (pair_end - at > name_length && body[at + name_length] == '=' &&
            memcmp(&body[at], name, name_length) == 0) {
            size_t used = 0;
            for (size_t i = at + name_length + 1; i < pair_end; i++) {
                int c = (unsigned char)body[i];
                if (c == '+') {
                    c = ' ';
                } else if (c == '%') {
                    int high = i + 2 < pair_end ? web_hex_value(body[i + 1]) : -1;
                    int low  = i + 2 < pair_end ? web_hex_value(body[i + 2]) : -1;
                    if (high < 0 || low < 0) {
                        return -2;
                    }
                    c = high * 16 + low;
                    i += 2;
                }
                if (c < 0x20 || c == 0x7F || used + 1 >= out_size) {
                    return -2; // NUL, control characters, or too long
                }
                out[used++] = (char)c;
            }
            if (out_size == 0) {
                return -2;
            }
            out[used] = '\0';
            return (int)used;
        }
        if (pair_end - at == name_length && memcmp(&body[at], name, name_length) == 0) {
            if (out_size == 0) {
                return -2;
            }
            out[0] = '\0'; // "name" with no "=": empty
            return 0;
        }
        at = pair_end + 1;
    }
    return -1;
}

bool web_token_equal(const char *token, const char *given)
{
    if (given == NULL) {
        return false;
    }
    size_t        given_length = strlen(given);
    unsigned char difference   = given_length == WEB_TOKEN_LENGTH ? 0 : 1;
    for (size_t i = 0; i < WEB_TOKEN_LENGTH; i++) {
        unsigned char g = i < given_length ? (unsigned char)given[i] : 0;
        difference |= (unsigned char)((unsigned char)token[i] ^ g);
    }
    return difference == 0;
}

void web_token_from_bytes(const uint8_t random[16], char *out)
{
    static const char digits[] = "0123456789abcdef";
    for (int i = 0; i < 16; i++) {
        out[2 * i]     = digits[random[i] >> 4];
        out[2 * i + 1] = digits[random[i] & 0xF];
    }
    out[WEB_TOKEN_LENGTH] = '\0';
}

const char *web_check_network(const char *ssid, const char *password)
{
    size_t ssid_length     = strlen(ssid);
    size_t password_length = strlen(password);
    if (ssid_length == 0) {
        return "Choose a network, or type its name.";
    }
    if (ssid_length > WEB_MAX_SSID) {
        return "That network name is too long (at most 32 bytes).";
    }
    if (password_length > 0 && password_length < WEB_MIN_PASSWORD) {
        return "Wi-Fi passwords have at least 8 characters (leave it empty for an open network).";
    }
    if (password_length > WEB_MAX_PASSWORD) {
        return "That password is too long (at most 63 characters).";
    }
    for (size_t i = 0; i < password_length; i++) {
        unsigned char c = (unsigned char)password[i];
        if (c < 0x20 || c > 0x7E) {
            return "Wi-Fi passwords use plain letters, digits and symbols only.";
        }
    }
    return NULL;
}

// =============================================================================
// Pages
// =============================================================================

static void web_put_uptime(web_out_t *out, uint32_t seconds)
{
    uint32_t days    = seconds / 86400;
    uint32_t hours   = seconds / 3600 % 24;
    uint32_t minutes = seconds / 60 % 60;
    if (days > 0) {
        web_putf(out, "%lu d %lu h", (unsigned long)days, (unsigned long)hours);
    } else if (hours > 0) {
        web_putf(out, "%lu h %lu min", (unsigned long)hours, (unsigned long)minutes);
    } else {
        web_putf(out, "%lu min", (unsigned long)minutes);
    }
}

void web_render_status(web_out_t *out, const web_status_t *s)
{
    web_put(out, "HTTP/1.1 200 OK\r\n");
    web_put(out, WEB_HEADERS);
    web_put(out, WEB_HEAD);
    web_putf(out, "<meta http-equiv=\"refresh\" content=\"%d\"><title>", WEB_REFRESH_S);
    web_put_title(out, s->room, s->serial4);
    web_put(out, " &#183; Blueteeth</title>");
    web_put(out, WEB_STYLE);
    web_put(out, "<h1>");
    web_put_title(out, s->room, s->serial4);
    web_put(out, "</h1><p class=\"m\">");
    if (s->room != NULL && s->room[0] != '\0') {
        web_put(out, "Blueteeth node ");
        web_put_text(out, s->serial4);
        web_put(out, ". ");
    }
    web_putf(out, "This page refreshes every %d s. Settings are in the Blueteeth window.</p>",
             WEB_REFRESH_S);

    web_put(out, "<table>");
    web_putf(out, "<tr><th>Firmware</th><td>%u.%u.%u</td></tr>", s->version[0], s->version[1],
             s->version[2]);
    web_put(out, "<tr><th>Running for</th><td>");
    web_put_uptime(out, s->uptime_s);
    web_put(out, "</td></tr><tr><th>Wi-Fi</th><td>");
    if (s->wifi_ssid == NULL || s->wifi_ssid[0] == '\0') {
        web_put(out, "No network stored");
    } else {
        web_put(out, "&#8220;");
        web_put_text(out, s->wifi_ssid);
        web_put(out, "&#8221;, ");
        if (s->wifi_up) {
            web_put_signal(out, s->wifi_rssi);
        } else {
            web_put(out, "not connected");
        }
    }
    web_put(out, "</td></tr><tr><th>Blueteeth computer</th><td>");
    web_put_text(out, s->link);
    web_put(out, "</td></tr><tr><th>Bluetooth</th><td>");
    web_put(out, s->bluetooth_on ? "On" : "Off");
    web_put(out, "</td></tr></table>");

    web_putf(out, "<h2>Devices connected here (%d)</h2>", s->device_count);
    if (s->device_count == 0) {
        web_put(out, "<p>None right now.</p>");
    } else {
        web_put(out, "<table><tr><th>Device</th><th>Bluetooth</th><th>Signal</th></tr>");
        for (int i = 0; i < s->device_count; i++) {
            const web_device_t *d = &s->devices[i];
            web_put(out, "<tr><td>");
            if (d->name == NULL || d->name[0] == '\0') {
                web_put(out, "(no name)");
            } else {
                web_put_text(out, d->name);
            }
            web_put(out, "</td><td>");
            web_put(out, d->le ? "Bluetooth LE" : "Classic Bluetooth");
            web_put(out, "</td><td>");
            web_put_signal(out, d->rssi);
            web_put(out, "</td></tr>");
        }
        web_put(out, "</table>");
    }
    web_put(out, WEB_END);
}

void web_render_setup(web_out_t *out, const web_setup_t *s)
{
    web_put(out, "HTTP/1.1 200 OK\r\n");
    web_put(out, WEB_HEADERS);
    web_put(out, WEB_HEAD);
    web_put(out, "<title>Set up Wi-Fi &#183; Blueteeth</title>");
    web_put(out, WEB_STYLE);
    web_put(out, "<h1>Set up Wi-Fi</h1><p>Blueteeth node ");
    web_put_text(out, s->serial4);
    web_put(out, ". Choose the network this node should join.</p>");
    if (s->error != NULL) {
        web_put(out, "<p class=\"e\">");
        web_put_text(out, s->error);
        web_put(out, "</p>");
    }
    web_put(out, "<form method=\"post\" action=\"/join\" accept-charset=\"utf-8\">"
                 "<input type=\"hidden\" name=\"t\" value=\"");
    web_put_text(out, s->token);
    web_put(out, "\"><fieldset><legend>Networks the node can see</legend>");
    if (s->network_count == 0) {
        web_put(out, "<p>None found. Type the name below.</p>");
    }
    for (int i = 0; i < s->network_count; i++) {
        const web_network_t *n = &s->networks[i];
        web_put(out, "<label><input type=\"radio\" name=\"s\" value=\"");
        web_put_text(out, n->ssid);
        web_put(out, "\"> ");
        web_put_text(out, n->ssid);
        web_put(out, " <span class=\"m\">");
        web_put_signal(out, n->rssi);
        web_put(out, n->secured ? ", password" : ", open");
        web_put(out, "</span></label>");
    }
    web_put(out, "</fieldset>"
                 "<label>Or type its name<input type=\"text\" name=\"o\" maxlength=\"32\" "
                 "autocomplete=\"off\" autocapitalize=\"none\"></label>"
                 "<label>Password (empty for an open network)<input type=\"password\" "
                 "name=\"p\" maxlength=\"63\" autocomplete=\"off\"></label>"
                 "<button type=\"submit\">Join</button></form>");
    web_putf(out,
             "<p class=\"m\">This setup network is open: anyone nearby can join it while it's "
             "on. It closes when you press Join, or in %lu min. Setting up Wi-Fi from the "
             "Blueteeth window over USB is safer.</p>"
             "<p class=\"m\">Afterwards, plug the node into the Blueteeth computer by USB once to "
             "link it.</p>",
             (unsigned long)s->minutes_left);
    web_put(out, WEB_END);
}

void web_render_joining(web_out_t *out, const char *ssid)
{
    web_put(out, "HTTP/1.1 200 OK\r\n");
    web_put(out, WEB_HEADERS);
    web_put(out, WEB_HEAD);
    web_put(out, "<title>Joining &#183; Blueteeth</title>");
    web_put(out, WEB_STYLE);
    web_put(out, "<h1>Saved</h1><p>The node is closing this setup network and joining &#8220;");
    web_put_text(out, ssid);
    web_put(out, "&#8221;. Your phone goes back to its usual network.</p>"
                 "<p>Plug the node into the Blueteeth computer by USB once to link it. After that "
                 "it works over Wi-Fi.</p><p class=\"m\">If it can't join (a wrong password), "
                 "hold its BOOTSEL button for 5 s again after a few minutes to start over.</p>");
    web_put(out, WEB_END);
}

void web_render_error(web_out_t *out, const char *status, const char *text)
{
    web_putf(out, "HTTP/1.1 %s\r\n", status);
    web_put(out, WEB_HEADERS);
    web_put(out, WEB_HEAD);
    web_put(out, "<title>Blueteeth</title>");
    web_put(out, WEB_STYLE);
    web_put(out, "<p>");
    web_put_text(out, text);
    web_put(out, "</p>");
    web_put(out, WEB_END);
}
