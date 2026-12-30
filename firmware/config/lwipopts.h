/*
 * lwIP settings for the node's Wi-Fi link (gui-plan §7): no OS (the CYW43
 * driver's background async context runs lwIP), IPv4, DHCP, TCP and UDP.
 */

#ifndef LWIPOPTS_H
#define LWIPOPTS_H

#define NO_SYS                      1
#define LWIP_SOCKET                 0
#define LWIP_NETCONN                0
#define MEM_LIBC_MALLOC             0
#define MEM_ALIGNMENT               4
// Larger than TCP_SND_BUF: copied tunnel records come from this heap.
#define MEM_SIZE                    32000
#define MEMP_NUM_TCP_SEG            64
#define MEMP_NUM_ARP_QUEUE          10
// The tunnel's connection, the node's own page (two at once, plus ones
// closing in TIME_WAIT); UDP: DHCP client, beacon, and the setup access
// point's DHCP and DNS servers (node_page.h).
#define MEMP_NUM_TCP_PCB            8
#define MEMP_NUM_UDP_PCB            6
#define PBUF_POOL_SIZE              32
#define LWIP_ARP                    1
#define LWIP_ETHERNET               1
#define LWIP_ICMP                   1
#define LWIP_RAW                    1
#define LWIP_IPV4                   1
#define LWIP_TCP                    1
#define LWIP_UDP                    1
#define LWIP_DNS                    0
#define LWIP_DHCP                   1
#define DHCP_DOES_ARP_CHECK         0
// Requests for an address go every 0.5 s at first: the one sent right after
// joining is often lost, and lwIP waits 2 s. The rest is as in lwIP's dhcp.c,
// which takes all of them from here or none.
#define DHCP_DEFINE_CUSTOM_TIMEOUTS
#define DHCP_REQUEST_BACKOFF_SEQUENCE(tries)                                                       \
    ((u16_t)((tries) < 5 ? 500 : (tries) < 9 ? 1000 << ((tries) - 4) : 60 * 1000))
#define DHCP_NEXT_TIMEOUT_THRESHOLD ((60 + DHCP_COARSE_TIMER_SECS / 2) / DHCP_COARSE_TIMER_SECS)
#define DHCP_TIMEOUT_FROM(result, offered)                                                         \
    do {                                                                                           \
        u32_t timeout = ((offered) + DHCP_COARSE_TIMER_SECS / 2) / DHCP_COARSE_TIMER_SECS;         \
        timeout       = timeout > 0xffff ? 0xffff : timeout == 0 ? 1 : timeout;                    \
        (result)      = (dhcp_timeout_t)timeout;                                                   \
    } while (0)
#define DHCP_SET_TIMEOUT_FROM_OFFERED_T0_LEASE(res, dhcp)                                          \
    DHCP_TIMEOUT_FROM(res, (dhcp)->offered_t0_lease)
#define DHCP_SET_TIMEOUT_FROM_OFFERED_T1_RENEW(res, dhcp)                                          \
    DHCP_TIMEOUT_FROM(res, (dhcp)->offered_t1_renew)
#define DHCP_SET_TIMEOUT_FROM_OFFERED_T2_REBIND(res, dhcp)                                         \
    DHCP_TIMEOUT_FROM(res, (dhcp)->offered_t2_rebind)
#define LWIP_DHCP_DOES_ACD_CHECK    0
#define TCP_MSS                     1460
#define TCP_WND                     (8 * TCP_MSS)
#define TCP_SND_BUF                 (8 * TCP_MSS)
#define TCP_SND_QUEUELEN            ((4 * (TCP_SND_BUF) + (TCP_MSS - 1)) / (TCP_MSS))
#define LWIP_TCP_KEEPALIVE          1
#define LWIP_NETIF_STATUS_CALLBACK  1
#define LWIP_NETIF_LINK_CALLBACK    1
#define LWIP_NETIF_HOSTNAME         1
#define LWIP_NETIF_TX_SINGLE_PBUF   1
#define LWIP_CHKSUM_ALGORITHM       3
#define LWIP_STATS                  0
#define LWIP_DEBUG                  0

#endif // LWIPOPTS_H
