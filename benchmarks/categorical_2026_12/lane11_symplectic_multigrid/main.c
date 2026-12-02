#include <stdint.h>
#include <stdio.h>

static inline int64_t q16_mul(int64_t a, int64_t b) { return (a * b) / 65536; }

int main(void) {
    const int n = 256, steps = 2000;
    int64_t q[256], p[256], u[256], rhs[256];
    for (int i = 0; i < n; i++) {
        q[i] = ((i * 512) % 65536) - 32768;
        p[i] = ((i * 256) % 32768) - 16384;
        u[i] = 0;
        rhs[i] = (i & 15) * 64;
    }
    const int64_t k_q16 = 65536, dt_q16 = 4096, half_dt = 2048;
    for (int s = 0; s < steps; s++) {
        for (int i = 0; i < n; i++) {
            int64_t q0 = q[i], p0 = p[i];
            int64_t p_half = p0 + q16_mul(-q16_mul(k_q16, q0), half_dt);
            int64_t q1 = q0 + q16_mul(p_half, dt_q16);
            int64_t p1 = p_half + q16_mul(-q16_mul(k_q16, q1), half_dt);
            q[i] = q1;
            p[i] = p1;
        }
    }
    for (int s = 0; s < 64; s++) {
        for (int color = 0; color < 2; color++) {
            for (int i = 1 + color; i < n - 1; i += 2) {
                u[i] = (u[i - 1] + u[i + 1] + rhs[i]) / 2;
            }
        }
    }
    for (int len = 1; len < n; len *= 2) {
        int step = len * 2;
        for (int i = 0; i < n; i += step) {
            for (int j = 0; j < len; j++) {
                int64_t a = q[i + j], b = q[i + j + len];
                q[i + j] = (a + b) / 2;
                q[i + j + len] = (a - b) / 2;
            }
        }
    }
    const int64_t mod_mask = 2147483647;
    int64_t hash = 2166136261LL;
    for (int i = 0; i < n; i++) {
        int64_t mix = (q[i] + p[i] + u[i]) & 65535;
        hash = ((hash ^ mix) * 16777619LL) & mod_mask;
    }
    printf("%lld %lld %lld\n", (long long)q[0], (long long)u[128], (long long)hash);
    return 0;
}
