/*
 * Stand-in for lwIP's headers: IPv4 addresses, an interface and the raw TCP
 * calls node_page.c makes. The test provides them.
 */

#ifndef TEST_STUB_LWIP_H
#define TEST_STUB_LWIP_H

#include <stdbool.h>
#include <stdint.h>

typedef uint8_t  u8_t;
typedef uint16_t u16_t;
typedef int8_t   err_t;

enum { ERR_OK = 0, ERR_VAL = -6, ERR_ABRT = -13 };
enum { IPADDR_TYPE_V4 = 0 };

typedef struct {
    uint32_t addr;
} ip4_addr_t;
typedef ip4_addr_t ip_addr_t;

struct netif {
    bool       up;
    ip4_addr_t address;
    ip4_addr_t netmask;
};

struct pbuf {
    u16_t       tot_len;
    const char *payload;
};

struct tcp_pcb;
typedef err_t (*tcp_accept_fn)(void *arg, struct tcp_pcb *pcb, err_t err);
typedef err_t (*tcp_recv_fn)(void *arg, struct tcp_pcb *pcb, struct pbuf *p, err_t err);
typedef err_t (*tcp_sent_fn)(void *arg, struct tcp_pcb *pcb, u16_t length);
typedef err_t (*tcp_poll_fn)(void *arg, struct tcp_pcb *pcb);
typedef void (*tcp_err_fn)(void *arg, err_t err);

struct tcp_pcb {
    ip_addr_t     local_ip;
    ip_addr_t     remote_ip;
    void         *arg;
    tcp_accept_fn accept;
    tcp_recv_fn   recv;
    tcp_sent_fn   sent;
    tcp_poll_fn   poll;
    tcp_err_fn    error;
    const char   *data; // written and not acknowledged; not copied
    u16_t         length;
    bool          closed;
    bool          aborted;
};

#define IP_ANY_TYPE                     ((const ip_addr_t *)0)
#define ip_addr_get_ip4_u32(ip)         ((ip)->addr)
#define ip4_addr_get_u32(ip)            ((ip)->addr)
#define ip4_addr_set_u32(ip, value)     ((ip)->addr = (value))
#define ip4_addr_netcmp(a, b, mask)     (((a)->addr & (mask)->addr) == ((b)->addr & (mask)->addr))
#define netif_is_up(netif)              ((netif)->up)
#define netif_ip4_addr(netif)           (&(netif)->address)
#define netif_ip4_netmask(netif)        (&(netif)->netmask)
#define tcp_sndqueuelen(pcb)            ((pcb)->data != 0 ? 1 : 0)
#define tcp_nagle_disable(pcb)          ((void)(pcb))

u16_t           pbuf_copy_partial(const struct pbuf *p, void *out, u16_t length, u16_t offset);
u8_t            pbuf_free(struct pbuf *p);
struct tcp_pcb *tcp_new_ip_type(u8_t type);
err_t           tcp_bind(struct tcp_pcb *pcb, const ip_addr_t *address, u16_t port);
struct tcp_pcb *tcp_listen_with_backlog(struct tcp_pcb *pcb, u8_t backlog);
void            tcp_accept(struct tcp_pcb *pcb, tcp_accept_fn accept);
void            tcp_arg(struct tcp_pcb *pcb, void *arg);
void            tcp_recv(struct tcp_pcb *pcb, tcp_recv_fn recv);
void            tcp_sent(struct tcp_pcb *pcb, tcp_sent_fn sent);
void            tcp_err(struct tcp_pcb *pcb, tcp_err_fn error);
void            tcp_poll(struct tcp_pcb *pcb, tcp_poll_fn poll, u8_t interval);
err_t           tcp_write(struct tcp_pcb *pcb, const void *data, u16_t length, u8_t flags);
err_t           tcp_output(struct tcp_pcb *pcb);
void            tcp_recved(struct tcp_pcb *pcb, u16_t length);
err_t           tcp_close(struct tcp_pcb *pcb);
void            tcp_abort(struct tcp_pcb *pcb);

#endif
