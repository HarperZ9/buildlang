#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static inline int64_t popcnt31(int64_t x_in) {
    int64_t x = x_in & 2147483647LL;
    x = x - ((x >> 1) & 1431655765LL);
    x = (x & 858993459LL) + ((x >> 2) & 858993459LL);
    x = (x + (x >> 4)) & 252645135LL;
    x = x + (x >> 8);
    x = x + (x >> 16);
    return x & 63;
}

int main(void) {
    const int n_q = 256, n_rows = 256, words = 16;
    const int64_t radius = 248, mod_mask = 2147483647;
    int64_t *addrs = (int64_t *)malloc((size_t)(n_rows * words) * sizeof(int64_t));
    int64_t *queries = (int64_t *)malloc((size_t)(n_q * words) * sizeof(int64_t));
    int64_t seed = 31415926;
    for (int i = 0; i < n_rows * words; i++) {
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        addrs[i] = seed;
    }
    for (int i = 0; i < n_q * words; i++) {
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        queries[i] = seed;
    }
    int64_t total_active = 0, total_dist = 0, hash = 2166136261LL;
    for (int q = 0; q < n_q; q++) {
        int q_off = q * words;
        for (int r = 0; r < n_rows; r++) {
            int r_off = r * words;
            int64_t d = 0;
            for (int w = 0; w < words; w++) {
                d += popcnt31(queries[q_off + w] ^ addrs[r_off + w]);
            }
            total_dist += d;
            if (d <= radius) {
                total_active++;
                hash = ((hash ^ d) * 16777619LL) & mod_mask;
            }
        }
    }
    printf("%lld %lld %lld\n", (long long)total_active, (long long)total_dist, (long long)hash);
    free(addrs);
    free(queries);
    return 0;
}
