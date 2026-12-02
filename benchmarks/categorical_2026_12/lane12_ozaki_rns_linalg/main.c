#include <stdint.h>
#include <stdio.h>

static inline int64_t mod_pos(int64_t x, int64_t m) {
    int64_t r = x % m;
    return r < 0 ? r + m : r;
}

static inline int64_t crt3_signed(int64_t r0, int64_t r1, int64_t r2) {
    int64_t x0 = r0;
    int64_t x1 = mod_pos((r1 - x0) * 43, 257);
    int64_t t2 = mod_pos((r2 - x0) * 22, 263);
    int64_t x2 = mod_pos((t2 - x1) * 44, 263);
    int64_t u = x0 + 251 * (x1 + 257 * x2);
    return u >= 8482670 ? u - 16965341 : u;
}

int main(void) {
    const int n = 48, rounds = 12;
    int64_t a[48 * 48], b[48 * 48];
    for (int i = 0; i < n * n; i++) {
        a[i] = ((i * 37 + 13) % 101) - 50;
        b[i] = ((i * 53 + 7) % 101) - 50;
    }
    const int64_t mod_mask = 2147483647;
    int64_t hash = 2166136261LL, trace = 0;
    for (int r = 0; r < rounds; r++) {
        for (int row = 0; row < n; row++) {
            for (int col = 0; col < n; col++) {
                int64_t s0 = 0, s1 = 0, s2 = 0;
                for (int k = 0; k < n; k++) {
                    int64_t av = a[row * n + k] + (r & 3);
                    int64_t bv = b[k * n + col];
                    s0 = (s0 + mod_pos(av, 251) * mod_pos(bv, 251)) % 251;
                    s1 = (s1 + mod_pos(av, 257) * mod_pos(bv, 257)) % 257;
                    s2 = (s2 + mod_pos(av, 263) * mod_pos(bv, 263)) % 263;
                }
                int64_t val = crt3_signed(s0, s1, s2);
                if (row == col) trace += val;
                hash = ((hash ^ (val & 65535)) * 16777619LL) & mod_mask;
            }
        }
    }
    printf("%lld %lld\n", (long long)trace, (long long)hash);
    return 0;
}
