// Open-Source Torture Case 2: ChaCha20 / TweetNaCl Quarter-Round ARX Core (C99)
// Must preserve exact deterministic integer mixing with zero secret-dependent
// branch conditions or variable-time hardware divisions (`ct=true` in `buildc prove`).
#include <stdint.h>

int64_t chacha_arx_mix(int64_t state_a, int64_t state_b, int64_t rounds) {
    int64_t a = state_a;
    int64_t b = state_b;
    int64_t r = 0;
    while (r < rounds) {
        a = a + b;
        b = b + a * 3;
        r = r + 1;
    }
    return a + b;
}
