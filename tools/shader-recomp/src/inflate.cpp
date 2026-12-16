// inflate.cpp - see inflate.hpp.
#include "inflate.hpp"

#include <array>

namespace inflate {
namespace {

constexpr int kMaxBits = 15;      // longest code
constexpr int kMaxLengths = 286;  // literal/length codes
constexpr int kMaxDistances = 30;
constexpr int kFixedLengths = 288;

struct Failure {
    const char* what;
};

// A canonical Huffman code: how many codes there are of each length, and the
// symbols in code order.
struct Huffman {
    std::array<uint16_t, kMaxBits + 1> count{};
    std::array<uint16_t, kFixedLengths> symbol{};
};

class Decoder {
public:
    Decoder(const uint8_t* in, size_t in_size, std::vector<uint8_t>& out) : in_(in), in_size_(in_size), out_(out) {}

    // Decodes blocks until `size` bytes are out, or the last block ends.
    void run(size_t size) {
        bool last = false;
        while (!last && out_.size() < size) {
            last = bits(1) != 0;
            switch (bits(2)) {
                case 0: stored(); break;
                case 1: fixed(); break;
                case 2: dynamic(); break;
                default: throw Failure{"invalid block type"};
            }
        }
        if (out_.size() < size) throw Failure{"the stream ends early"};
        if (out_.size() > size) throw Failure{"the stream holds more data than expected"};
    }

private:
    uint32_t bits(int need) {
        uint32_t value = bit_buffer_;
        while (bit_count_ < need) {
            if (pos_ >= in_size_) throw Failure{"the stream is cut short"};
            value |= static_cast<uint32_t>(in_[pos_++]) << bit_count_;
            bit_count_ += 8;
        }
        bit_buffer_ = value >> need;
        bit_count_ -= need;
        return value & ((1u << need) - 1);
    }

    void stored() {
        bit_buffer_ = 0;  // to the next byte
        bit_count_ = 0;
        if (pos_ + 4 > in_size_) throw Failure{"the stream is cut short"};
        const unsigned len = in_[pos_] | (in_[pos_ + 1] << 8);
        const unsigned nlen = in_[pos_ + 2] | (in_[pos_ + 3] << 8);
        pos_ += 4;
        if (len != (~nlen & 0xFFFF)) throw Failure{"a stored block's length is corrupt"};
        if (pos_ + len > in_size_) throw Failure{"the stream is cut short"};
        out_.insert(out_.end(), in_ + pos_, in_ + pos_ + len);
        pos_ += len;
    }

    int decode(const Huffman& h) {
        int code = 0, first = 0, index = 0;
        for (int len = 1; len <= kMaxBits; ++len) {
            code |= static_cast<int>(bits(1));
            const int count = h.count[len];
            if (code - count < first) return h.symbol[index + (code - first)];
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        throw Failure{"an invalid Huffman code"};
    }

    // Builds `h` from code lengths; returns how incomplete the code is (0
    // when complete), or a negative number when it is over-subscribed.
    static int construct(Huffman& h, const uint16_t* lengths, int n) {
        h.count.fill(0);
        for (int s = 0; s < n; ++s) h.count[lengths[s]]++;
        if (h.count[0] == n) return 0;
        int left = 1;
        for (int len = 1; len <= kMaxBits; ++len) {
            left <<= 1;
            left -= h.count[len];
            if (left < 0) return left;
        }
        std::array<uint16_t, kMaxBits + 1> offs{};
        for (int len = 1; len < kMaxBits; ++len) offs[len + 1] = offs[len] + h.count[len];
        for (int s = 0; s < n; ++s)
            if (lengths[s] != 0) h.symbol[offs[lengths[s]]++] = static_cast<uint16_t>(s);
        return left;
    }

    void codes(const Huffman& lengths, const Huffman& distances) {
        static constexpr uint16_t kLengthBase[29] = {3,  4,  5,  6,  7,  8,  9,  10, 11,  13,  15,  17,  19,  23, 27,
                                                     31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258};
        static constexpr uint16_t kLengthExtra[29] = {0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2,
                                                      2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0};
        static constexpr uint16_t kDistanceBase[30] = {1,    2,    3,    4,    5,    7,     9,     13,    17,  25,
                                                       33,   49,   65,   97,   129,  193,   257,   385,   513, 769,
                                                       1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577};
        static constexpr uint16_t kDistanceExtra[30] = {0, 0, 0, 0, 1, 1, 2, 2,  3,  3,  4,  4,  5,  5,  6,
                                                        6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13};
        for (;;) {
            int symbol = decode(lengths);
            if (symbol < 256) {
                out_.push_back(static_cast<uint8_t>(symbol));
                continue;
            }
            if (symbol == 256) return;
            symbol -= 257;
            if (symbol >= 29) throw Failure{"an invalid length code"};
            const size_t len = kLengthBase[symbol] + bits(kLengthExtra[symbol]);
            const int dsymbol = decode(distances);
            if (dsymbol >= kMaxDistances) throw Failure{"an invalid distance code"};
            const size_t dist = kDistanceBase[dsymbol] + bits(kDistanceExtra[dsymbol]);
            if (dist > out_.size()) throw Failure{"a distance reaches before the start"};
            // Byte by byte: a copy may overlap what it writes.
            for (size_t i = 0; i < len; ++i) out_.push_back(out_[out_.size() - dist]);
        }
    }

    void fixed() {
        static const auto tables = [] {
            std::pair<Huffman, Huffman> t;
            uint16_t lengths[kFixedLengths];
            int s = 0;
            for (; s < 144; ++s) lengths[s] = 8;
            for (; s < 256; ++s) lengths[s] = 9;
            for (; s < 280; ++s) lengths[s] = 7;
            for (; s < kFixedLengths; ++s) lengths[s] = 8;
            construct(t.first, lengths, kFixedLengths);
            for (s = 0; s < kMaxDistances; ++s) lengths[s] = 5;
            construct(t.second, lengths, kMaxDistances);
            return t;
        }();
        codes(tables.first, tables.second);
    }

    void dynamic() {
        static constexpr uint8_t kOrder[19] = {16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15};
        const int nlen = static_cast<int>(bits(5)) + 257;
        const int ndist = static_cast<int>(bits(5)) + 1;
        const int ncode = static_cast<int>(bits(4)) + 4;
        if (nlen > kMaxLengths || ndist > kMaxDistances) throw Failure{"too many codes in a dynamic block"};

        uint16_t lengths[kMaxLengths + kMaxDistances] = {};
        for (int i = 0; i < ncode; ++i) lengths[kOrder[i]] = static_cast<uint16_t>(bits(3));
        Huffman code_lengths;
        if (construct(code_lengths, lengths, 19) != 0) throw Failure{"an incomplete code-length code"};

        for (int i = 0; i < nlen + ndist;) {
            int symbol = decode(code_lengths);
            if (symbol < 16) {
                lengths[i++] = static_cast<uint16_t>(symbol);
                continue;
            }
            uint16_t len = 0;
            int repeat;
            if (symbol == 16) {
                if (i == 0) throw Failure{"a repeat with no length before it"};
                len = lengths[i - 1];
                repeat = 3 + static_cast<int>(bits(2));
            } else if (symbol == 17) {
                repeat = 3 + static_cast<int>(bits(3));
            } else {
                repeat = 11 + static_cast<int>(bits(7));
            }
            if (i + repeat > nlen + ndist) throw Failure{"code lengths run past the end"};
            while (repeat--) lengths[i++] = len;
        }
        if (lengths[256] == 0) throw Failure{"no end-of-block code"};

        Huffman lencode, distcode;
        const int left = construct(lencode, lengths, nlen);
        if (left < 0 || (left > 0 && nlen - lencode.count[0] != 1)) throw Failure{"an invalid literal/length code"};
        const int dleft = construct(distcode, lengths + nlen, ndist);
        if (dleft < 0 || (dleft > 0 && ndist - distcode.count[0] != 1)) throw Failure{"an invalid distance code"};
        codes(lencode, distcode);
    }

    const uint8_t* in_;
    size_t in_size_;
    size_t pos_ = 0;
    uint32_t bit_buffer_ = 0;
    int bit_count_ = 0;
    std::vector<uint8_t>& out_;
};

}  // namespace

bool zlib(const uint8_t* in, size_t in_size, size_t size, std::vector<uint8_t>& out, std::string& error) {
    out.clear();
    out.reserve(size);
    if (in_size < 2) {
        error = "the zlib header is missing";
        return false;
    }
    const unsigned cmf = in[0], flg = in[1];
    if ((cmf & 0x0F) != 8 || (cmf * 256 + flg) % 31 != 0) {
        error = "not a zlib stream";
        return false;
    }
    if (flg & 0x20) {
        error = "the zlib stream needs a preset dictionary";
        return false;
    }
    try {
        Decoder(in + 2, in_size - 2, out).run(size);
    } catch (const Failure& f) {
        error = std::string("corrupt zlib data: ") + f.what;
        return false;
    }
    return true;
}

}  // namespace inflate
