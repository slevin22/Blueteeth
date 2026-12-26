/*
 * The setup network's password. See setup_password.h.
 */

#include "setup_password.h"

#include <stdint.h>
#include <string.h>

#include "pico/rand.h"
#include "storage.h"

// "Roam Setup Password".
#define SETUP_PASSWORD_TAG                                                                         \
    (((uint32_t)'R' << 24) | ((uint32_t)'S' << 16) | ((uint32_t)'P' << 8) | 'W')

// No letters or digits that look alike: it's read off a screen and typed on a
// phone. 12 of these are about 59 random bits, which can't be guessed from a
// recorded join in the 10 minutes the network is open, nor in years.
static const char SETUP_PASSWORD_LETTERS[] = "abcdefghjkmnpqrstuvwxyz23456789";

static bool setup_password_valid(const char *password)
{
    for (int i = 0; i < SETUP_PASSWORD_LENGTH; i++) {
        bool dash = i == 4 || i == 9;
        if (dash ? password[i] != '-'
                 : password[i] == '\0' || strchr(SETUP_PASSWORD_LETTERS, password[i]) == NULL) {
            return false;
        }
    }
    return true;
}

bool setup_password_get(char out[SETUP_PASSWORD_LENGTH + 1])
{
    out[SETUP_PASSWORD_LENGTH] = '\0';
    if (storage_get(SETUP_PASSWORD_TAG, out, SETUP_PASSWORD_LENGTH) == SETUP_PASSWORD_LENGTH &&
        setup_password_valid(out)) {
        return true;
    }
    rng_128_t random;
    get_rand_128(&random);
    const uint8_t *bytes = (const uint8_t *)&random;
    for (int i = 0, used = 0; i < SETUP_PASSWORD_LENGTH; i++) {
        out[i] = i == 4 || i == 9
                     ? '-'
                     : SETUP_PASSWORD_LETTERS[bytes[used++] % (sizeof SETUP_PASSWORD_LETTERS - 1)];
    }
    memset(&random, 0, sizeof random);
    if (!storage_set(SETUP_PASSWORD_TAG, out, SETUP_PASSWORD_LENGTH)) {
        memset(out, 0, SETUP_PASSWORD_LENGTH + 1);
        return false;
    }
    return true;
}
