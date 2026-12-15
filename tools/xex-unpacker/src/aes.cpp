// aes.cpp - see aes.hpp.
#include "aes.hpp"

#include <cstring>

namespace aes {
namespace {

uint8_t xtime(uint8_t x) { return static_cast<uint8_t>((x << 1) ^ ((x & 0x80) ? 0x1B : 0x00)); }

uint8_t gmul(uint8_t a, uint8_t b) {
    uint8_t p = 0;
    while (b) {
        if (b & 1) p ^= a;
        a = xtime(a);
        b >>= 1;
    }
    return p;
}

uint8_t rotl8(uint8_t x, int n) { return static_cast<uint8_t>((x << n) | (x >> (8 - n))); }

// S-boxes and InvMixColumns multiplication tables, generated once from their
// mathematical definitions rather than typed in.
struct Tables {
    uint8_t sbox[256];
    uint8_t inv_sbox[256];
    uint8_t mul9[256], mul11[256], mul13[256], mul14[256];

    Tables() {
        // Walk GF(2^8)* with generator 3, pairing each element with its
        // inverse, then apply the AES affine transform.
        uint8_t p = 1, q = 1;
        do {
            p = static_cast<uint8_t>(p ^ xtime(p));  // p *= 3
            q ^= static_cast<uint8_t>(q << 1);       // q /= 3
            q ^= static_cast<uint8_t>(q << 2);
            q ^= static_cast<uint8_t>(q << 4);
            if (q & 0x80) q ^= 0x09;
            const uint8_t x =
                static_cast<uint8_t>(q ^ rotl8(q, 1) ^ rotl8(q, 2) ^ rotl8(q, 3) ^ rotl8(q, 4));
            sbox[p] = static_cast<uint8_t>(x ^ 0x63);
        } while (p != 1);
        sbox[0] = 0x63;

        for (int i = 0; i < 256; ++i) {
            inv_sbox[sbox[i]] = static_cast<uint8_t>(i);
            mul9[i] = gmul(static_cast<uint8_t>(i), 9);
            mul11[i] = gmul(static_cast<uint8_t>(i), 11);
            mul13[i] = gmul(static_cast<uint8_t>(i), 13);
            mul14[i] = gmul(static_cast<uint8_t>(i), 14);
        }
    }
};

const Tables& tables() {
    static const Tables t;
    return t;
}

}  // namespace

Aes128::Aes128(const uint8_t key[16]) {
    const Tables& t = tables();
    std::memcpy(round_keys_, key, 16);
    uint8_t rcon = 1;
    for (int i = 4; i < 44; ++i) {
        uint8_t temp[4];
        std::memcpy(temp, round_keys_ + (i - 1) * 4, 4);
        if (i % 4 == 0) {  // RotWord + SubWord + Rcon
            const uint8_t first = temp[0];
            temp[0] = static_cast<uint8_t>(t.sbox[temp[1]] ^ rcon);
            temp[1] = t.sbox[temp[2]];
            temp[2] = t.sbox[temp[3]];
            temp[3] = t.sbox[first];
            rcon = xtime(rcon);
        }
        for (int j = 0; j < 4; ++j)
            round_keys_[i * 4 + j] = static_cast<uint8_t>(round_keys_[(i - 4) * 4 + j] ^ temp[j]);
    }
}

void Aes128::decrypt_block(const uint8_t in[16], uint8_t out[16]) const {
    const Tables& t = tables();
    uint8_t s[16];
    for (int i = 0; i < 16; ++i) s[i] = static_cast<uint8_t>(in[i] ^ round_keys_[160 + i]);

    for (int round = 9; round >= 0; --round) {
        // InvShiftRows + InvSubBytes. State is column-major: s[row + 4 * col].
        uint8_t u[16];
        for (int c = 0; c < 4; ++c)
            for (int r = 0; r < 4; ++r) u[r + 4 * c] = t.inv_sbox[s[r + 4 * ((c - r + 4) % 4)]];

        // AddRoundKey.
        for (int i = 0; i < 16; ++i) u[i] ^= round_keys_[round * 16 + i];

        if (round == 0) {
            std::memcpy(out, u, 16);
            return;
        }

        // InvMixColumns.
        for (int c = 0; c < 4; ++c) {
            const uint8_t a0 = u[4 * c], a1 = u[4 * c + 1], a2 = u[4 * c + 2], a3 = u[4 * c + 3];
            s[4 * c + 0] = static_cast<uint8_t>(t.mul14[a0] ^ t.mul11[a1] ^ t.mul13[a2] ^ t.mul9[a3]);
            s[4 * c + 1] = static_cast<uint8_t>(t.mul9[a0] ^ t.mul14[a1] ^ t.mul11[a2] ^ t.mul13[a3]);
            s[4 * c + 2] = static_cast<uint8_t>(t.mul13[a0] ^ t.mul9[a1] ^ t.mul14[a2] ^ t.mul11[a3]);
            s[4 * c + 3] = static_cast<uint8_t>(t.mul11[a0] ^ t.mul13[a1] ^ t.mul9[a2] ^ t.mul14[a3]);
        }
    }
}

void cbc_decrypt(const Aes128& aes, uint8_t iv[16], uint8_t* data, size_t len) {
    uint8_t cipher[16], plain[16];
    for (size_t off = 0; off + 16 <= len; off += 16) {
        std::memcpy(cipher, data + off, 16);
        aes.decrypt_block(cipher, plain);
        for (int i = 0; i < 16; ++i) data[off + i] = static_cast<uint8_t>(plain[i] ^ iv[i]);
        std::memcpy(iv, cipher, 16);
    }
}

}  // namespace aes
