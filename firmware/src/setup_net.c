/*
 * DHCP and DNS for the Wi-Fi setup access point. See setup_net.h.
 */

// =============================================================================
// Includes
// =============================================================================

#include "setup_net.h"

#include <stdio.h>
#include <string.h>

#include "lwip/ip4_addr.h"
#include "lwip/netif.h"
#include "lwip/pbuf.h"
#include "lwip/udp.h"

// =============================================================================
// Constants
// =============================================================================

enum {
    SETUP_DHCP_SERVER_PORT = 67,
    SETUP_DHCP_CLIENT_PORT = 68,
    SETUP_DNS_PORT         = 53,
    SETUP_PACKET_MAX       = 576, // DHCP's minimum maximum; DNS over UDP is 512

    SETUP_DHCP_OPTIONS  = 240, // after the fixed BOOTP part and the magic cookie
    SETUP_DHCP_REPLY    = 300, // BOOTP's minimum size
    SETUP_LEASE_S       = 3600,
    SETUP_CLIENT_HOST   = 2, // 192.168.4.2

    SETUP_DHCP_DISCOVER = 1,
    SETUP_DHCP_OFFER    = 2,
    SETUP_DHCP_REQUEST  = 3,
    SETUP_DHCP_ACK      = 5,
    SETUP_DHCP_NAK      = 6,

    SETUP_DNS_HEADER = 12,
    SETUP_DNS_TTL_S  = 60,
};

static const uint8_t SETUP_DHCP_MAGIC[4] = {0x63, 0x82, 0x53, 0x63};

// =============================================================================
// State
// =============================================================================

static struct netif   *setup_ap;
static struct udp_pcb *setup_dhcp;
static struct udp_pcb *setup_dns;
static bool            setup_leased;
static uint8_t         setup_lease_mac[6];
static uint8_t         setup_packet[SETUP_PACKET_MAX];

// =============================================================================
// Helpers
// =============================================================================

static uint32_t setup_server_address(void)
{
    return ip4_addr_get_u32(netif_ip4_addr(setup_ap)); // network order
}

static uint32_t setup_client_address(void)
{
    uint32_t server = lwip_ntohl(setup_server_address());
    return lwip_htonl((server & 0xFFFFFF00u) | SETUP_CLIENT_HOST);
}

static void setup_put_u32(uint8_t *p, uint32_t network_order)
{
    memcpy(p, &network_order, 4);
}

// The value of DHCP option `code`, or NULL.
static const uint8_t *setup_dhcp_option(const uint8_t *packet, size_t length, uint8_t code,
                                        uint8_t *option_length)
{
    size_t at = SETUP_DHCP_OPTIONS;
    while (at < length) {
        uint8_t tag = packet[at];
        if (tag == 255) {
            break;
        }
        if (tag == 0) {
            at++;
            continue;
        }
        if (at + 1 >= length || at + 2 + packet[at + 1] > length) {
            break;
        }
        if (tag == code) {
            *option_length = packet[at + 1];
            return &packet[at + 2];
        }
        at += 2 + (size_t)packet[at + 1];
    }
    return NULL;
}

static void setup_dhcp_reply(const uint8_t *request, uint8_t type)
{
    struct pbuf *p = pbuf_alloc(PBUF_TRANSPORT, SETUP_DHCP_REPLY, PBUF_RAM);
    if (p == NULL) {
        return;
    }
    uint8_t *r = p->payload;
    memset(r, 0, SETUP_DHCP_REPLY);
    r[0] = 2; // BOOTREPLY
    r[1] = 1; // Ethernet
    r[2] = 6;
    memcpy(&r[4], &request[4], 4);   // xid
    memcpy(&r[10], &request[10], 2); // flags (broadcast)
    if (type != SETUP_DHCP_NAK) {
        setup_put_u32(&r[16], setup_client_address()); // yiaddr
        setup_put_u32(&r[20], setup_server_address()); // siaddr
    }
    memcpy(&r[28], &request[28], 16); // chaddr
    memcpy(&r[236], SETUP_DHCP_MAGIC, 4);
    uint8_t *o = &r[SETUP_DHCP_OPTIONS];
    *o++       = 53; // message type
    *o++       = 1;
    *o++       = type;
    *o++       = 54; // server identifier
    *o++       = 4;
    setup_put_u32(o, setup_server_address());
    o += 4;
    if (type != SETUP_DHCP_NAK) {
        *o++ = 51; // lease time
        *o++ = 4;
        setup_put_u32(o, lwip_htonl(SETUP_LEASE_S));
        o += 4;
        *o++ = 1; // subnet mask
        *o++ = 4;
        setup_put_u32(o, ip4_addr_get_u32(netif_ip4_netmask(setup_ap)));
        o += 4;
        *o++ = 3; // router: the node, so phones run their sign-in check
        *o++ = 4;
        setup_put_u32(o, setup_server_address());
        o += 4;
        *o++ = 6; // DNS: the node
        *o++ = 4;
        setup_put_u32(o, setup_server_address());
        o += 4;
    }
    *o = 255;
    udp_sendto_if(setup_dhcp, p, IP_ADDR_BROADCAST, SETUP_DHCP_CLIENT_PORT, setup_ap);
    pbuf_free(p);
}

// =============================================================================
// Callbacks (CYW43 async context)
// =============================================================================

static void setup_on_dhcp(void *arg, struct udp_pcb *pcb, struct pbuf *p, const ip_addr_t *from,
                          u16_t port)
{
    (void)arg, (void)pcb, (void)from, (void)port;
    size_t length = pbuf_copy_partial(p, setup_packet, sizeof setup_packet, 0);
    pbuf_free(p);
    if (length < SETUP_DHCP_OPTIONS || setup_packet[0] != 1 || setup_packet[2] != 6 ||
        memcmp(&setup_packet[236], SETUP_DHCP_MAGIC, 4) != 0) {
        return;
    }
    uint8_t        option_length = 0;
    const uint8_t *type = setup_dhcp_option(setup_packet, length, 53, &option_length);
    if (type == NULL || option_length != 1) {
        return;
    }
    const uint8_t *mac = &setup_packet[28];
    if (setup_leased && memcmp(mac, setup_lease_mac, 6) != 0) {
        return; // one client only: others get no address
    }
    if (*type == SETUP_DHCP_DISCOVER) {
        setup_dhcp_reply(setup_packet, SETUP_DHCP_OFFER);
    } else if (*type == SETUP_DHCP_REQUEST) {
        uint32_t       wanted    = 0;
        const uint8_t *requested = setup_dhcp_option(setup_packet, length, 50, &option_length);
        if (requested != NULL && option_length == 4) {
            memcpy(&wanted, requested, 4);
        } else {
            memcpy(&wanted, &setup_packet[12], 4); // ciaddr, when renewing
        }
        if (wanted != setup_client_address()) {
            setup_dhcp_reply(setup_packet, SETUP_DHCP_NAK);
            return;
        }
        if (!setup_leased) {
            setup_leased = true;
            memcpy(setup_lease_mac, mac, 6);
            printf("[setup] a phone joined the setup network\n");
        }
        setup_dhcp_reply(setup_packet, SETUP_DHCP_ACK);
    }
}

// Answers every A query with the node; other types get no answer records.
static void setup_on_dns(void *arg, struct udp_pcb *pcb, struct pbuf *p, const ip_addr_t *from,
                         u16_t port)
{
    (void)arg;
    size_t length = pbuf_copy_partial(p, setup_packet, 512, 0);
    pbuf_free(p);
    if (length < SETUP_DNS_HEADER || (setup_packet[2] & 0x80) != 0 ||
        ((setup_packet[2] >> 3) & 0x0F) != 0 || setup_packet[4] != 0 || setup_packet[5] == 0) {
        return; // a response, not a standard query, or no question
    }
    size_t at = SETUP_DNS_HEADER;
    while (at < length && setup_packet[at] != 0) {
        if ((setup_packet[at] & 0xC0) != 0) {
            return; // no compression in a question
        }
        at += 1 + (size_t)setup_packet[at];
    }
    if (at + 5 > length) {
        return;
    }
    uint16_t qtype  = (uint16_t)(setup_packet[at + 1] << 8 | setup_packet[at + 2]);
    uint16_t qclass = (uint16_t)(setup_packet[at + 3] << 8 | setup_packet[at + 4]);
    size_t   end    = at + 5; // just the first question
    bool     answer = (qtype == 1 || qtype == 255) && qclass == 1;

    struct pbuf *reply = pbuf_alloc(PBUF_TRANSPORT, (u16_t)(end + (answer ? 16 : 0)), PBUF_RAM);
    if (reply == NULL) {
        return;
    }
    uint8_t *r = reply->payload;
    memcpy(r, setup_packet, end);
    r[2] = (uint8_t)(0x84 | (setup_packet[2] & 0x01)); // response, authoritative, RD kept
    r[3] = 0x80;                                       // recursion available, no error
    r[4] = 0;
    r[5] = 1;
    r[6] = 0;
    r[7] = answer ? 1 : 0;
    memset(&r[8], 0, 4); // no authority or additional records
    if (answer) {
        uint8_t *a = &r[end];
        a[0]       = 0xC0; // the name at offset 12
        a[1]       = SETUP_DNS_HEADER;
        a[2]       = 0;
        a[3]       = 1; // A
        a[4]       = 0;
        a[5]       = 1; // IN
        a[6]       = 0;
        a[7]       = 0;
        a[8]       = 0;
        a[9]       = SETUP_DNS_TTL_S;
        a[10]      = 0;
        a[11]      = 4;
        setup_put_u32(&a[12], setup_server_address());
    }
    udp_sendto_if(pcb, reply, from, port, setup_ap);
    pbuf_free(reply);
}

// =============================================================================
// Public API
// =============================================================================

static struct udp_pcb *setup_open(u16_t port, udp_recv_fn on_receive)
{
    struct udp_pcb *pcb = udp_new_ip_type(IPADDR_TYPE_V4);
    if (pcb == NULL) {
        return NULL;
    }
    udp_bind_netif(pcb, setup_ap);
    if (udp_bind(pcb, IP_ANY_TYPE, port) != ERR_OK) {
        udp_remove(pcb);
        return NULL;
    }
    udp_recv(pcb, on_receive, NULL);
    return pcb;
}

bool setup_net_start(struct netif *ap)
{
    setup_net_stop();
    setup_ap   = ap;
    setup_dhcp = setup_open(SETUP_DHCP_SERVER_PORT, setup_on_dhcp);
    setup_dns  = setup_open(SETUP_DNS_PORT, setup_on_dns);
    if (setup_dhcp == NULL || setup_dns == NULL) {
        setup_net_stop();
        return false;
    }
    return true;
}

void setup_net_stop(void)
{
    if (setup_dhcp != NULL) {
        udp_remove(setup_dhcp);
        setup_dhcp = NULL;
    }
    if (setup_dns != NULL) {
        udp_remove(setup_dns);
        setup_dns = NULL;
    }
    setup_leased = false;
    memset(setup_lease_mac, 0, sizeof setup_lease_mac);
}

bool setup_net_leased(void)
{
    return setup_leased;
}
