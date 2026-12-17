/*
 * Host tests for web_text.c: HTML escaping (device and network names come
 * from the air), request parsing, form fields, the setup token, and that the
 * pages escape what they show and never carry a password.
 */

#include <string.h>

#include "test_harness.h"
#include "web_text.h"

static char buffer[8192];

static const char *escaped(const char *text)
{
    web_out_t out;
    web_out_init(&out, buffer, sizeof buffer);
    web_put_escaped(&out, text, strlen(text));
    return buffer;
}

static void test_escaping(void)
{
    CHECK_STR(escaped("Pro Controller"), "Pro Controller");
    CHECK_STR(escaped("<script>alert(1)</script>"), "&lt;script&gt;alert(1)&lt;/script&gt;");
    CHECK_STR(escaped("a\"b'c&d"), "a&quot;b&#39;c&amp;d");
    CHECK_STR(escaped("tab\there\x7f"), "tab&#xFFFD;here&#xFFFD;");
    // UTF-8 passes through untouched.
    CHECK_STR(escaped("Manette \xc3\xa9t\xc3\xa9"), "Manette \xc3\xa9t\xc3\xa9");

    // `length` bytes only, and a NUL stops early.
    web_out_t out;
    web_out_init(&out, buffer, sizeof buffer);
    web_put_escaped(&out, "<ab>", 2);
    CHECK_STR(buffer, "&lt;a");

    // Overflow: cut, flagged, still terminated.
    char small[8];
    web_out_init(&out, small, sizeof small);
    web_put_escaped(&out, "<<<<", 4);
    CHECK(out.overflow);
    CHECK(strlen(small) == sizeof small - 1);
    web_out_init(&out, small, sizeof small);
    web_putf(&out, "%s", "0123456789");
    CHECK(out.overflow);
    CHECK_STR(small, "0123456");
}

static void test_requests(void)
{
    web_request_t request;
    const char   *get = "GET /?x=1 HTTP/1.1\r\nHost: 192.168.1.20\r\nAccept: */*\r\n\r\n";
    CHECK(web_parse_request(get, strlen(get), &request) == WEB_PARSE_OK);
    CHECK(request.method == WEB_METHOD_GET);
    CHECK_STR(request.path, "/");
    CHECK(request.header_length == strlen(get));

    CHECK(web_parse_request(get, 20, &request) == WEB_PARSE_MORE);

    const char *post = "POST /join HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\n"
                       "content-length:  9\r\n\r\nt=abc&p=x";
    CHECK(web_parse_request(post, strlen(post), &request) == WEB_PARSE_OK);
    CHECK(request.method == WEB_METHOD_POST);
    CHECK_STR(request.path, "/join");
    CHECK(request.content_length == 9);
    CHECK_STR(post + request.header_length, "t=abc&p=x");
    // The body not all there yet.
    CHECK(web_parse_request(post, strlen(post) - 3, &request) == WEB_PARSE_MORE);

    const char *huge = "POST /join HTTP/1.1\r\nContent-Length: 100000\r\n\r\n";
    CHECK(web_parse_request(huge, strlen(huge), &request) == WEB_PARSE_BAD);
    const char *bad_length = "POST /join HTTP/1.1\r\nContent-Length: 1x\r\n\r\n";
    CHECK(web_parse_request(bad_length, strlen(bad_length), &request) == WEB_PARSE_BAD);
    const char *proxy = "GET http://example.com/ HTTP/1.1\r\n\r\n";
    CHECK(web_parse_request(proxy, strlen(proxy), &request) == WEB_PARSE_BAD);
    const char *other = "DELETE / HTTP/1.1\r\n\r\n";
    CHECK(web_parse_request(other, strlen(other), &request) == WEB_PARSE_OK);
    CHECK(request.method == WEB_METHOD_OTHER);
    const char *long_path = "GET /aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa HTTP/1.1\r\n\r\n";
    CHECK(web_parse_request(long_path, strlen(long_path), &request) == WEB_PARSE_OK);
    CHECK(strlen(request.path) == WEB_MAX_PATH);
}

static void test_form_fields(void)
{
    const char *body = "t=0123&s=My+Home%21&o=&p=p%40ss+w%C3%B6rd";
    size_t      n    = strlen(body);
    char        out[64];
    CHECK(web_form_field(body, n, "s", out, sizeof out) == 8);
    CHECK_STR(out, "My Home!");
    CHECK(web_form_field(body, n, "o", out, sizeof out) == 0);
    CHECK_STR(out, "");
    CHECK(web_form_field(body, n, "p", out, sizeof out) == 10);
    CHECK_STR(out, "p@ss w\xc3\xb6rd");
    CHECK(web_form_field(body, n, "t", out, sizeof out) == 4);
    // Missing (-1) and a name that's only a prefix of another.
    CHECK(web_form_field(body, n, "x", out, sizeof out) == -1);
    CHECK(web_form_field("ss=1", 4, "s", out, sizeof out) == -1);
    // Unusable (-2): bad %, NUL or control characters, too long.
    CHECK(web_form_field("s=%4", 4, "s", out, sizeof out) == -2);
    CHECK(web_form_field("s=%zz", 5, "s", out, sizeof out) == -2);
    CHECK(web_form_field("s=a%00b", 7, "s", out, sizeof out) == -2);
    CHECK(web_form_field("s=a%0Ab", 7, "s", out, sizeof out) == -2);
    char small[4];
    CHECK(web_form_field("s=abcd", 6, "s", small, sizeof small) == -2);
    CHECK(web_form_field("s=abc", 5, "s", small, sizeof small) == 3);
}

static void test_token(void)
{
    const uint8_t random[16] = {0x00, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd,
                                0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32};
    char          token[WEB_TOKEN_LENGTH + 1];
    web_token_from_bytes(random, token);
    CHECK_STR(token, "000123456789abcdeffedcba98765432");
    CHECK(web_token_equal(token, "000123456789abcdeffedcba98765432"));
    CHECK(!web_token_equal(token, "000123456789abcdeffedcba98765433"));
    CHECK(!web_token_equal(token, "000123456789abcdeffedcba9876543"));
    CHECK(!web_token_equal(token, "000123456789abcdeffedcba987654321"));
    CHECK(!web_token_equal(token, ""));
    CHECK(!web_token_equal(token, NULL));
}

static void test_network_checks(void)
{
    CHECK(web_check_network("Home", "") == NULL);
    CHECK(web_check_network("Home", "12345678") == NULL);
    CHECK(web_check_network("", "12345678") != NULL);
    CHECK(web_check_network("Home", "1234567") != NULL);
    CHECK(web_check_network("Home", "p\xc3\xa4ssword") != NULL); // not plain ASCII
    CHECK(web_check_network("123456789012345678901234567890123", "") != NULL);
}

static void test_pages(void)
{
    web_device_t devices[2] = {
        {.name = "<img src=x onerror=alert(1)>", .le = true, .rssi = -58},
        {.name = "", .le = false, .rssi = 0},
    };
    web_status_t status = {
        .room         = "Kid's \"room\"",
        .serial4      = "1A2B",
        .version      = {0, 11, 15},
        .uptime_s     = 2 * 3600 + 13 * 60,
        .wifi_up      = true,
        .wifi_ssid    = "Home<1>",
        .wifi_rssi    = -70,
        .link         = "Offline: can't reach the Blueteeth computer",
        .bluetooth_on = true,
        .devices      = devices,
        .device_count = 2,
    };
    web_out_t out;
    web_out_init(&out, buffer, sizeof buffer);
    web_render_status(&out, &status);
    CHECK(!out.overflow);
    CHECK(strncmp(buffer, "HTTP/1.1 200 OK\r\n", 17) == 0);
    CHECK(strstr(buffer, "<img") == NULL);
    CHECK(strstr(buffer, "&lt;img src=x onerror=alert(1)&gt;") != NULL);
    CHECK(strstr(buffer, "Kid&#39;s &quot;room&quot;") != NULL);
    CHECK(strstr(buffer, "Home&lt;1&gt;") != NULL);
    CHECK(strstr(buffer, "Bluetooth LE") != NULL);
    CHECK(strstr(buffer, "Classic Bluetooth") != NULL);
    CHECK(strstr(buffer, "(no name)") != NULL);
    CHECK(strstr(buffer, "2 h 13 min") != NULL);
    CHECK(strstr(buffer, "0.11.15") != NULL);
    CHECK(strstr(buffer, "Offline: can&#39;t reach the Blueteeth computer") != NULL);
    CHECK(strstr(buffer, "content=\"30\"") != NULL);
    CHECK(strstr(buffer, "<form") == NULL); // read-only
    // The largest status page fits the node's 4 KB buffer.
    web_device_t many[8];
    char         long_name[65];
    memset(long_name, '&', 64);
    long_name[64] = '\0';
    for (int i = 0; i < 8; i++) {
        many[i] = (web_device_t){.name = long_name, .le = false, .rssi = -90};
    }
    status.devices      = many;
    status.device_count = 8;
    web_out_init(&out, buffer, sizeof buffer);
    web_render_status(&out, &status);
    // Escaped "&" is 5 bytes: 8 × 320 bytes of names alone. Measure it.
    size_t worst = out.used;
    CHECK(!out.overflow);
    CHECK(worst < 6144);
    printf("  worst-case status page: %u bytes\n", (unsigned)worst);

    web_network_t networks[2] = {
        {.ssid = "Neighbour\"><script>", .rssi = -80, .secured = true},
        {.ssid = "Cafe", .rssi = 0, .secured = false},
    };
    web_setup_t setup = {
        .serial4       = "1A2B",
        .token         = "000123456789abcdeffedcba98765432",
        .networks      = networks,
        .network_count = 2,
        .minutes_left  = 10,
        .error         = "Wi-Fi passwords have <8",
    };
    web_out_init(&out, buffer, sizeof buffer);
    web_render_setup(&out, &setup);
    CHECK(!out.overflow);
    CHECK(strstr(buffer, "<script>") == NULL);
    CHECK(strstr(buffer, "value=\"Neighbour&quot;&gt;&lt;script&gt;\"") != NULL);
    CHECK(strstr(buffer, "name=\"t\" value=\"000123456789abcdeffedcba98765432\"") != NULL);
    CHECK(strstr(buffer, "method=\"post\" action=\"/join\"") != NULL);
    CHECK(strstr(buffer, "type=\"password\"") != NULL);
    CHECK(strstr(buffer, "have &lt;8") != NULL);
    CHECK(strstr(buffer, "Blueteeth computer by USB once") != NULL);
    CHECK(strstr(buffer, "10 min") != NULL);
    printf("  setup page with 2 networks: %u bytes\n", (unsigned)out.used);

    web_out_init(&out, buffer, sizeof buffer);
    web_render_joining(&out, "Home & Garden");
    CHECK(strstr(buffer, "Home &amp; Garden") != NULL);

    web_out_init(&out, buffer, sizeof buffer);
    web_render_error(&out, "404 Not Found", "Nothing <here>.");
    CHECK(strncmp(buffer, "HTTP/1.1 404 Not Found\r\n", 24) == 0);
    CHECK(strstr(buffer, "Nothing &lt;here&gt;.") != NULL);
}

// The node's page buffer is 6144 bytes (node_page.c): the status page at its
// worst (above) and the setup page with all 24 networks a scan keeps, with
// typical names, must fit. (Names that are all escapes make node_page.c show
// fewer networks.)
static void test_page_sizes(void)
{
    char          page[6144];
    web_network_t networks[24];
    for (int i = 0; i < 24; i++) {
        networks[i] = (web_network_t){.ssid = "Typical network name", .rssi = -67, .secured = true};
    }
    web_setup_t setup = {.serial4       = "1A2B",
                         .token         = "000123456789abcdeffedcba98765432",
                         .networks      = networks,
                         .network_count = 24,
                         .minutes_left  = 10,
                         .error         = "Choose a network, or type its name."};
    web_out_t out;
    web_out_init(&out, page, sizeof page);
    web_render_setup(&out, &setup);
    printf("  setup page with 24 typical networks: %u bytes\n", (unsigned)out.used);
    CHECK(!out.overflow);
}

int main(void)
{
    RUN_TEST(test_escaping);
    RUN_TEST(test_requests);
    RUN_TEST(test_form_fields);
    RUN_TEST(test_token);
    RUN_TEST(test_network_checks);
    RUN_TEST(test_pages);
    RUN_TEST(test_page_sizes);
    return test_harness_summary();
}
