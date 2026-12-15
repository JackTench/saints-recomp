// aes.hpp - AES-128 decryption (FIPS-197), the only cipher XEX2 needs.
//
// A small portable implementation written for clarity, not speed or
// side-channel resistance: it only decrypts local game files.
#pragma once

#include <cstddef>
#include <cstdint>

namespace aes {

class Aes128 {
public:
    explicit Aes128(const uint8_t key[16]);
    void decrypt_block(const uint8_t in[16], uint8_t out[16]) const;

private:
    uint8_t round_keys_[176];
};

// In-place AES-128-CBC decryption. `len` must be a multiple of 16; `iv` is
// updated so that consecutive calls continue the same CBC stream.
void cbc_decrypt(const Aes128& aes, uint8_t iv[16], uint8_t* data, size_t len);

}  // namespace aes
