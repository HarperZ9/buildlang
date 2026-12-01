#include <stdio.h>
#include <stdint.h>

static int64_t exp2_q16(int64_t x) {
    int64_t k = x / 65536LL;
    int64_t f = x - k * 65536LL;
    int64_t t4 = 630LL;
    int64_t t3 = 3638LL + (t4 * f) / 65536LL;
    int64_t t2 = 15743LL + (t3 * f) / 65536LL;
    int64_t t1 = 45426LL + (t2 * f) / 65536LL;
    int64_t res = 65536LL + (t1 * f) / 65536LL;
    return res << k;
}

static int64_t sin_q16(int64_t angle) {
    int64_t a = angle % 411775LL;
    if (a < 0) a += 411775LL;
    int neg = 0;
    if (a >= 205887LL) {
        a -= 205887LL;
        neg = 1;
    }
    if (a > 102944LL) {
        a = 205887LL - a;
    }
    int64_t a2 = (a * a) / 65536LL;
    int64_t a3 = (a2 * a) / 65536LL;
    int64_t a5 = (a3 * a2) / 65536LL;
    int64_t val = a - a3 / 6LL + a5 / 120LL;
    return neg ? -val : val;
}

static int64_t atan_unit_q16(int64_t r) {
    int64_t r2 = (r * r) / 65536LL;
    int64_t r4 = (r2 * r2) / 65536LL;
    int64_t r6 = (r4 * r2) / 65536LL;
    int64_t poly = 65527LL - (21646LL * r2) / 65536LL + (11806LL * r4) / 65536LL - (5579LL * r6) / 65536LL;
    return (r * poly) / 65536LL;
}

static int64_t atan2_q16(int64_t y, int64_t x) {
    if (x == 0 && y == 0) return 0;
    int64_t ax = x < 0 ? -x : x;
    int64_t ay = y < 0 ? -y : y;
    int64_t base;
    if (ax >= ay) {
        int64_t r = (ay * 65536LL) / ax;
        base = atan_unit_q16(r);
    } else {
        int64_t r = (ax * 65536LL) / ay;
        base = 102944LL - atan_unit_q16(r);
    }
    int64_t ang = x < 0 ? (205887LL - base) : base;
    return y < 0 ? -ang : ang;
}

static int64_t rsqrt_q16(int64_t x) {
    int64_t target = x * 65536LL;
    int64_t g = 65536LL;
    if (x > 262144LL) g = 131072LL;
    else if (x < 16384LL) g = 32768LL;
    for (int k = 0; k < 6; k++) {
        g = (g + target / g) / 2LL;
    }
    if (g <= 0) return 65536LL;
    return 4294967296LL / g;
}

int main(void) {
    int64_t seed = 987654321LL;
    const int64_t mod_mask = 2147483647LL;
    int64_t acc_exp = 0, acc_sin = 0, acc_at2 = 0, acc_rsq = 0;
    for (int64_t i = 0; i < 500000LL; i++) {
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t x_exp = seed & 262143LL;
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t x_ang = seed % 411775LL;
        int64_t ax = ((seed / 256LL) & 65535LL) - 32768LL;
        int64_t ay = ((seed / 65536LL) & 65535LL) - 32768LL;
        int64_t x_rsq = (seed & 524287LL) + 4096LL;

        acc_exp = (acc_exp + exp2_q16(x_exp)) & mod_mask;
        acc_sin = (acc_sin + sin_q16(x_ang)) & mod_mask;
        acc_at2 = (acc_at2 + atan2_q16(ay, ax)) & mod_mask;
        acc_rsq = (acc_rsq + rsqrt_q16(x_rsq)) & mod_mask;
    }
    printf("%lld %lld %lld %lld\n",
           (long long)acc_exp, (long long)acc_sin,
           (long long)acc_at2, (long long)acc_rsq);
    return 0;
}
