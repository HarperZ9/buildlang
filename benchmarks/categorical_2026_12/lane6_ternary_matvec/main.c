#include <stdio.h>
#include <stdint.h>

int main(void) {
    const int64_t rows = 256;
    const int64_t cols_packed = 64;
    const int64_t mod_mask = 2147483647LL;

    static int64_t weights[256 * 64];
    int64_t seed = 777888999LL;
    for (int64_t b = 0; b < rows * cols_packed; b++) {
        int64_t packed = 0;
        for (int64_t k = 0; k < 4; k++) {
            seed = (seed * 1103515245LL + 12345LL) & mod_mask;
            int64_t code = (seed / 256LL) % 3LL;
            packed |= (code << (k * 2));
        }
        weights[b] = packed;
    }

    int64_t x[256];
    int64_t state[256];
    for (int64_t i = 0; i < rows; i++) {
        x[i] = ((i * 37LL + 13LL) & 511LL) - 256LL;
        state[i] = 0;
    }

    for (int64_t step = 0; step < 400; step++) {
        for (int64_t r = 0; r < rows; r++) {
            int64_t row_off = r * cols_packed;
            int64_t acc = 0;
            for (int64_t cb = 0; cb < cols_packed; cb++) {
                int64_t p = weights[row_off + cb];
                int64_t c0 = cb * 4;

                int64_t w0 = p & 3;
                if (w0 == 1) acc += x[c0];
                else if (w0 == 2) acc -= x[c0];

                int64_t w1 = (p >> 2) & 3;
                if (w1 == 1) acc += x[c0 + 1];
                else if (w1 == 2) acc -= x[c0 + 1];

                int64_t w2 = (p >> 4) & 3;
                if (w2 == 1) acc += x[c0 + 2];
                else if (w2 == 2) acc -= x[c0 + 2];

                int64_t w3 = (p >> 6) & 3;
                if (w3 == 1) acc += x[c0 + 3];
                else if (w3 == 2) acc -= x[c0 + 3];
            }
            int64_t s_prev = state[r];
            state[r] = s_prev - (s_prev >> 3) + (acc >> 4);
        }
        for (int64_t r = 0; r < rows; r++) {
            x[r] = ((state[r] ^ (step * 17LL + r)) & 511LL) - 256LL;
        }
    }

    int64_t checksum = 0;
    for (int64_t i = 0; i < rows; i++) {
        int64_t v = state[i] < 0 ? -state[i] : state[i];
        checksum = (checksum * 31LL + v) & mod_mask;
    }
    printf("%lld\n", (long long)checksum);
    return 0;
}
