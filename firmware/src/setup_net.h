/*
 * The Wi-Fi setup access point's network services (node_page.h): a DHCP
 * server that leases one address, 192.168.4.2, to the first client only,
 * and a DNS server that answers every name with the node (192.168.4.1), so
 * a phone's sign-in check lands on the setup page. Both listen on the access
 * point's interface only.
 */

#ifndef SETUP_NET_H
#define SETUP_NET_H

#include <stdbool.h>

struct netif;

// Starts both on `ap` (its address must be set). False if they can't start.
bool setup_net_start(struct netif *ap);

// Stops both and forgets the lease.
void setup_net_stop(void);

// Whether a client holds the lease.
bool setup_net_leased(void);

#endif // SETUP_NET_H
