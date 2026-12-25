/*
 * Little-endian numbers in byte buffers: the tunnel protocol's order
 * (protocol/tunnel.md), and our flash records'. Standards §1.4: never a cast
 * or the host's byte order. No SDK headers, so host tests compile it.
 */

#ifndef BLUETEETH_LE_H
#define BLUETEETH_LE_H

#include <stdint.h>

static inline uint16_t le_rd16(const uint8_t *in)
{
    return (uint16_t)(in[0] | (in[1] << 8));
}

static inline uint32_t le_rd32(const uint8_t *in)
{
    return (uint32_t)le_rd16(in) | ((uint32_t)le_rd16(in + 2) << 16);
}

static inline uint64_t le_rd64(const uint8_t *in)
{
    return (uint64_t)le_rd32(in) | ((uint64_t)le_rd32(in + 4) << 32);
}

static inline void le_wr16(uint8_t *out, uint16_t value)
{
    out[0] = (uint8_t)value;
    out[1] = (uint8_t)(value >> 8);
}

static inline void le_wr32(uint8_t *out, uint32_t value)
{
    le_wr16(out, (uint16_t)value);
    le_wr16(out + 2, (uint16_t)(value >> 16));
}

static inline void le_wr64(uint8_t *out, uint64_t value)
{
    le_wr32(out, (uint32_t)value);
    le_wr32(out + 4, (uint32_t)(value >> 32));
}

#endif
