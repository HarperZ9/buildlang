// Open-Source Torture Case 1: LZ4 Overlapping RLE Match & XXH64 Avalanche Step (C99)
// Normally breaks naive C->Rust/WASM transpilers when `offset < match_len` creates
// overlapping sliding-window self-copy semantics rather than disjoint `memcpy`.
#include <stdint.h>

int64_t lz4_rle_xxh_digest(int64_t seed_byte, int64_t offset, int64_t match_len) {
    int64_t acc = seed_byte * 131 + offset;
    int64_t idx = 0;
    while (idx < match_len) {
        acc = acc * 33 + seed_byte + idx;
        idx = idx + 1;
    }
    return acc;
}
