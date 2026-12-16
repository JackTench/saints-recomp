// inflate.hpp - a small zlib/deflate decoder (RFC 1950, RFC 1951), standard
// library only, after zlib's puff.
//
// Saints Row's packages store each file as a zlib stream that is flushed but
// never finished: the data ends with an empty stored block, not a final one,
// and junk follows. So decoding stops once the expected size is reached, at
// a block boundary, instead of at the stream's end.
#pragma once

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace inflate {

// Inflates the zlib stream in `in[0, in_size)` into `out` until it holds
// exactly `size` bytes. Returns false, with `error` set, if the stream is
// malformed, runs out first, or holds more than `size` bytes in its blocks.
bool zlib(const uint8_t* in, size_t in_size, size_t size, std::vector<uint8_t>& out, std::string& error);

}  // namespace inflate
