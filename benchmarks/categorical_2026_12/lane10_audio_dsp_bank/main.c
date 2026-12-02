#include <stdint.h>
#include <stdio.h>

static inline int64_t q16_trunc(int64_t a, int64_t b) { return (a * b) / 65536; }
static inline int64_t clamp_q16(int64_t x) {
    return x > 131072 ? 131072 : (x < -131072 ? -131072 : x);
}

int main(void) {
    const int64_t samples = 48000;
    const int ch = 8;
    int64_t z1[8] = {0}, z2[8] = {0}, m1[8] = {0}, m2[8] = {0};
    const int64_t b0 = 16384, b1 = 32768, b2 = 16384, a1 = -45875, a2 = 19660;
    const int64_t mod_mask = 2147483647;
    int64_t seed = 424242, energy = 0, hash = 2166136261LL;

    for (int64_t n = 0; n < samples; n++) {
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t x_in = ((seed / 65536) & 32767) - 16384;
        int64_t mix = 0;
        for (int c = 0; c < ch; c++) {
            int64_t y = q16_trunc(b0, x_in) + z1[c];
            int64_t nz1 = q16_trunc(b1, x_in) - q16_trunc(a1, y) + z2[c];
            int64_t nz2 = q16_trunc(b2, x_in) - q16_trunc(a2, y);
            z1[c] = clamp_q16(nz1);
            z2[c] = clamp_q16(nz2);
            int64_t yc = clamp_q16(y);

            int64_t c1 = 110000 - (int64_t)c * 4096;
            int64_t c2 = 62000;
            int64_t my = clamp_q16(q16_trunc(c1, m1[c]) - q16_trunc(c2, m2[c]) + (yc / 4));
            m2[c] = m1[c];
            m1[c] = my;
            mix += my;
        }
        int64_t abs_m = mix < 0 ? -mix : mix;
        energy = (energy + abs_m) & mod_mask;
        hash = ((hash ^ (mix & 65535)) * 16777619LL) & mod_mask;
    }
    printf("%lld %lld\n", (long long)energy, (long long)hash);
    return 0;
}
