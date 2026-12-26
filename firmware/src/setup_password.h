/*
 * The password of the node's Wi-Fi setup network (node_page.h): made at random
 * on the node the first time it's needed and kept in flash, so the Blueteeth
 * window can show it later, when the node can't be reached
 * (SETUP_NETWORK, protocol/tunnel.md §8). It protects only that network.
 */

#ifndef SETUP_PASSWORD_H
#define SETUP_PASSWORD_H

#include <stdbool.h>

enum { SETUP_PASSWORD_LENGTH = 14 }; // "abcd-efgh-jkmn"

// The password, made and stored if there is none yet. False if it couldn't be
// stored: the setup network mustn't open then, as nobody could have been told.
bool setup_password_get(char out[SETUP_PASSWORD_LENGTH + 1]);

#endif // SETUP_PASSWORD_H
