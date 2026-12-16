"""An independent check of the link version 2 and join version 2 vectors
(protocol/tunnel.md §8.1, §19.3): X25519 (RFC 7748), HMAC-SHA256 and
ChaCha20-Poly1305 (RFC 8439) written here from the RFCs in plain Python,
so nothing is shared with the service (RustCrypto, dalek) or the firmware
(mbedtls). Python's own hmac and hashlib are used for HMAC-SHA256.

Run: python protocol/check_link_v2.py   (prints the vectors, checks the text)
"""

import hashlib
import hmac
import pathlib
import struct
import sys

# --- X25519 (RFC 7748 §5) ----------------------------------------------------

P = 2**255 - 19
A24 = 121665


def x25519(k: bytes, u: bytes) -> bytes:
    k = bytearray(k)
    k[0] &= 248
    k[31] &= 127
    k[31] |= 64
    scalar = int.from_bytes(k, "little")
    x1 = int.from_bytes(u, "little") & ((1 << 255) - 1)
    x2, z2, x3, z3, swap = 1, 0, x1, 1, 0
    for t in reversed(range(255)):
        bit = (scalar >> t) & 1
        swap ^= bit
        if swap:
            x2, x3, z2, z3 = x3, x2, z3, z2
        swap = bit
        a, b = (x2 + z2) % P, (x2 - z2) % P
        aa, bb = a * a % P, b * b % P
        e = (aa - bb) % P
        c, d = (x3 + z3) % P, (x3 - z3) % P
        da, cb = d * a % P, c * b % P
        x3 = (da + cb) ** 2 % P
        z3 = x1 * (da - cb) ** 2 % P
        x2 = aa * bb % P
        z2 = e * (aa + A24 * e) % P
    if swap:
        x2, z2 = x3, z3
    return (x2 * pow(z2, P - 2, P) % P).to_bytes(32, "little")


BASE = (9).to_bytes(32, "little")

# --- ChaCha20-Poly1305 (RFC 8439) --------------------------------------------


def _rotl(v, c):
    return ((v << c) & 0xFFFFFFFF) | (v >> (32 - c))


def _quarter(s, a, b, c, d):
    s[a] = (s[a] + s[b]) & 0xFFFFFFFF; s[d] = _rotl(s[d] ^ s[a], 16)
    s[c] = (s[c] + s[d]) & 0xFFFFFFFF; s[b] = _rotl(s[b] ^ s[c], 12)
    s[a] = (s[a] + s[b]) & 0xFFFFFFFF; s[d] = _rotl(s[d] ^ s[a], 8)
    s[c] = (s[c] + s[d]) & 0xFFFFFFFF; s[b] = _rotl(s[b] ^ s[c], 7)


def chacha20_block(key: bytes, counter: int, nonce: bytes) -> bytes:
    state = list(struct.unpack("<4I", b"expand 32-byte k")) + list(struct.unpack("<8I", key))
    state += [counter] + list(struct.unpack("<3I", nonce))
    s = state[:]
    for _ in range(10):
        _quarter(s, 0, 4, 8, 12); _quarter(s, 1, 5, 9, 13)
        _quarter(s, 2, 6, 10, 14); _quarter(s, 3, 7, 11, 15)
        _quarter(s, 0, 5, 10, 15); _quarter(s, 1, 6, 11, 12)
        _quarter(s, 2, 7, 8, 13); _quarter(s, 3, 4, 9, 14)
    return struct.pack("<16I", *[(x + y) & 0xFFFFFFFF for x, y in zip(s, state)])


def chacha20(key, counter, nonce, data):
    out = bytearray()
    for i in range(0, len(data), 64):
        block = chacha20_block(key, counter + i // 64, nonce)
        out += bytes(x ^ y for x, y in zip(data[i:i + 64], block))
    return bytes(out)


def poly1305(key, message):
    r = int.from_bytes(key[:16], "little") & 0x0FFFFFFC0FFFFFFC0FFFFFFC0FFFFFFF
    s = int.from_bytes(key[16:], "little")
    acc, p = 0, (1 << 130) - 5
    for i in range(0, len(message), 16):
        n = int.from_bytes(message[i:i + 16] + b"\x01", "little")
        acc = (acc + n) * r % p
    return ((acc + s) & ((1 << 128) - 1)).to_bytes(16, "little")


def seal(key, counter, plain):
    nonce = struct.pack("<Q", counter) + b"\0\0\0\0"
    otk = chacha20_block(key, 0, nonce)[:32]
    cipher = chacha20(key, 1, nonce, plain)
    pad = lambda b: b + b"\0" * (-len(b) % 16)
    tag = poly1305(otk, pad(b"") + pad(cipher) + struct.pack("<QQ", 0, len(cipher)))
    sealed = cipher + tag
    return struct.pack("<H", len(sealed)) + sealed


def mac(key, *parts):
    return hmac.new(key, b"".join(parts), hashlib.sha256).digest()


# --- Self-checks against the RFCs --------------------------------------------

ALICE = bytes.fromhex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
BOB = bytes.fromhex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
assert x25519(ALICE, BASE).hex() == "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
assert x25519(BOB, BASE).hex() == "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
SHARED = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
assert x25519(ALICE, x25519(BOB, BASE)).hex() == SHARED
# RFC 8439 §2.8.2.
_k = bytes(range(0x80, 0xA0))
_n = bytes.fromhex("070000004041424344454647")
_otk = chacha20_block(_k, 0, _n)[:32]
_ct = chacha20(_k, 1, _n, b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.")
_aad = bytes.fromhex("50515253c0c1c2c3c4c5c6c7")
_p = lambda b: b + b"\0" * (-len(b) % 16)
assert poly1305(_otk, _p(_aad) + _p(_ct) + struct.pack("<QQ", len(_aad), len(_ct))).hex() == "1ae10b594f09e26a7e902ecbd0600691"

# --- §8.1, link version 2 ----------------------------------------------------

node_key = bytes(range(32))
node_nonce, service_nonce = b"\xa0" * 16, b"\xb0" * 16
node_secret, service_secret = ALICE, BOB
node_public, service_public = x25519(node_secret, BASE), x25519(service_secret, BASE)
shared = x25519(node_secret, service_public)
assert shared == x25519(service_secret, node_public)
transcript = node_nonce + service_nonce + shared + node_public + service_public
n2s = mac(node_key, b"roamba v2 n2s", transcript)
s2n = mac(node_key, b"roamba v2 s2n", transcript)
ping = bytes.fromhex("524d2000000004000000000078563412435d")
link = {
    "v2 node secret": node_secret.hex(),
    "v2 node public": node_public.hex(),
    "v2 service secret": service_secret.hex(),
    "v2 service public": service_public.hex(),
    "v2 shared": shared.hex(),
    "v2 n2s key": n2s.hex(),
    "v2 s2n key": s2n.hex(),
    "v2 record 0 (n2s)": seal(n2s, 0, ping).hex(),
    "v2 record 0 (s2n)": seal(s2n, 0, ping).hex(),
}

# --- §19.3, join version 2 ---------------------------------------------------

code = b"KQ7M2XPA9RTVHC4DW8NB"
main_nonce, joined_nonce = b"\xc0" * 16, b"\xd0" * 16
main_secret, joined_secret = b"\xc1" * 32, b"\xd1" * 32
main_public, joined_public = x25519(main_secret, BASE), x25519(joined_secret, BASE)
join_shared = x25519(main_secret, joined_public)
assert join_shared == x25519(joined_secret, main_public)
hellos = main_nonce + joined_nonce + main_public + joined_public
keyed = main_nonce + joined_nonce + join_shared + main_public + joined_public
m2j = mac(code, b"roamba join v2 m2j", keyed)
j2m = mac(code, b"roamba join v2 j2m", keyed)
offer = b"RC0123456789ABCD" + b"\x42" * 32 + bytes([11]) + b"Living room"
accepted = b"\x00" + b"RCFEDCBA98765432" + bytes([4]) + b"Desk"
join = {
    "main public": main_public.hex(),
    "joined public": joined_public.hex(),
    "shared": join_shared.hex(),
    "main proof": mac(code, b"roamba join v2 main", hellos).hex(),
    "joined proof": mac(code, b"roamba join v2 joined", hellos).hex(),
    "K_m2j": m2j.hex(),
    "K_j2m": j2m.hex(),
    "step 5 record": seal(m2j, 0, offer).hex(),
    "step 6 record": seal(j2m, 0, accepted).hex(),
}

for name, value in list(link.items()) + list(join.items()):
    print(f"{name:20}{value}")

text_path = pathlib.Path(__file__).resolve().parent / "tunnel.md"
if text_path.exists():
    text = text_path.read_text(encoding="utf-8")
    missing = [name for name, value in list(link.items()) + list(join.items()) if value not in text]
    if missing:
        sys.exit(f"not in tunnel.md: {', '.join(missing)}")
    print("all in tunnel.md")
