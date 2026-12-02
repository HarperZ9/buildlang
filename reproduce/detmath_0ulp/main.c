/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Independent Reproduction Benchmark 6: 0-ULP DETMATH + Q16.16 (C99 Reference) */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const double DPI = 3.141592653589793;
static const double PIO2_HI = 1.57079632673412561417;
static const double PIO2_LO = 6.07710050650619224932e-11;
static const double INV_PIO2 = 6.36619772367581382433e-1;
static const double LN2_HI = 6.93147180369123816490e-1;
static const double LN2_LO = 1.90821492927058770002e-10;
static const double INV_LN2 = 1.44269504088896338700;

static const double S1 = -1.66666666666666324348e-1;
static const double S2 = 8.33333333332248946124e-3;
static const double S3 = -1.98412698298579493134e-4;
static const double S4 = 2.75573137070700676789e-6;
static const double S5 = -2.50507602534068634195e-8;
static const double S6 = 1.58969099521155010221e-10;
static const double C1 = 4.16666666666666019037e-2;
static const double C2 = -1.38888888888741095749e-3;
static const double C3 = 2.48015872894767294178e-5;
static const double C4 = -2.75573143513906633035e-7;
static const double C5 = 2.08757232129817482790e-9;
static const double C6 = -1.13596475577881948265e-11;

static uint64_t f64_bits(double v) { uint64_t b = 0; memcpy(&b, &v, 8); return b; }
static double bits_f64(uint64_t b) { double v = 0.0; memcpy(&v, &b, 8); return v; }

static double ksin(double r) {
    double z = r * r;
    return r + r * z * (S1 + z * (S2 + z * (S3 + z * (S4 + z * (S5 + z * S6)))));
}
static double kcos(double r) {
    double z = r * r;
    return 1.0 - 0.5 * z + z * z * (C1 + z * (C2 + z * (C3 + z * (C4 + z * (C5 + z * C6)))));
}
static double quadrant(double x) {
    double k = floor(x * INV_PIO2 + 0.5);
    return fmod(fmod(k, 4.0) + 4.0, 4.0);
}
static double reduced(double x) {
    double k = floor(x * INV_PIO2 + 0.5);
    return (x - k * PIO2_HI) - k * PIO2_LO;
}
static double dsin(double x) {
    double r = reduced(x), q = quadrant(x);
    if (q == 0.0) return ksin(r);
    if (q == 1.0) return kcos(r);
    if (q == 2.0) return -ksin(r);
    return -kcos(r);
}
static double dcos(double x) {
    double r = reduced(x), q = quadrant(x);
    if (q == 0.0) return kcos(r);
    if (q == 1.0) return -ksin(r);
    if (q == 2.0) return -kcos(r);
    return ksin(r);
}
static double katan(double t) {
    double z = t * t, p = -1.0 / 31.0;
    for (int64_t n = 14; n >= 0; n--) {
        double s = (n % 2 == 1) ? -1.0 : 1.0;
        p = s / (double)(2 * n + 1) + z * p;
    }
    return t * p;
}
static double datan(double x0) {
    if (x0 < 0.0) return -datan(-x0);
    double x = x0, base = 0.0, sign = 1.0;
    if (x > 1.0) { x = 1.0 / x; base = DPI / 2.0; sign = -1.0; }
    double s3 = sqrt(3.0);
    double r = (x > 2.0 - s3) ? (DPI / 6.0 + katan((x * s3 - 1.0) / (x + s3))) : katan(x);
    return base + sign * r;
}
static double datan2(double y, double x) {
    double a = datan(fabs(y / x));
    if (x > 0.0) return (y < 0.0) ? -a : a;
    return (y < 0.0) ? -(DPI - a) : (DPI - a);
}
static double dexp(double x) {
    double kf = floor(x * INV_LN2 + 0.5);
    double r = (x - kf * LN2_HI) - kf * LN2_LO;
    double c = 1.0;
    for (int64_t i = 1; i <= 13; i++) c /= (double)i;
    double p = c;
    for (int64_t n = 12; n >= 0; n--) {
        double cn = 1.0;
        for (int64_t j = 1; j <= n; j++) cn /= (double)j;
        p = cn + r * p;
    }
    int64_t k = (int64_t)kf;
    return p * bits_f64((uint64_t)(k + 1023) << 52);
}

static int64_t exp2_q16(int64_t x) {
    int64_t k = x / 65536LL, f = x - k * 65536LL;
    int64_t t3 = 3638LL + (630LL * f) / 65536LL;
    int64_t t2 = 15743LL + (t3 * f) / 65536LL;
    int64_t t1 = 45426LL + (t2 * f) / 65536LL;
    int64_t res = 65536LL + (t1 * f) / 65536LL;
    return res << k;
}
static int64_t sin_q16(int64_t angle) {
    int64_t a = angle % 411775LL;
    if (a < 0) a += 411775LL;
    int neg = 0;
    if (a >= 205887LL) { a -= 205887LL; neg = 1; }
    if (a > 102944LL) a = 205887LL - a;
    int64_t a2 = (a * a) / 65536LL, a3 = (a2 * a) / 65536LL, a5 = (a3 * a2) / 65536LL;
    int64_t val = a - a3 / 6LL + a5 / 120LL;
    return neg ? -val : val;
}
static int64_t atan_unit_q16(int64_t r) {
    int64_t r2 = (r * r) / 65536LL, r4 = (r2 * r2) / 65536LL, r6 = (r4 * r2) / 65536LL;
    int64_t poly = 65527LL - (21646LL * r2) / 65536LL + (11806LL * r4) / 65536LL - (5579LL * r6) / 65536LL;
    return (r * poly) / 65536LL;
}
static int64_t atan2_q16(int64_t y, int64_t x) {
    if (x == 0 && y == 0) return 0;
    int64_t ax = x < 0 ? -x : x, ay = y < 0 ? -y : y;
    int64_t base = (ax >= ay) ? atan_unit_q16((ay * 65536LL) / ax)
                              : (102944LL - atan_unit_q16((ax * 65536LL) / ay));
    int64_t ang = x < 0 ? (205887LL - base) : base;
    return y < 0 ? -ang : ang;
}
static int64_t rsqrt_q16(int64_t x) {
    int64_t target = x * 65536LL, g = 65536LL;
    if (x > 262144LL) g = 131072LL;
    else if (x < 16384LL) g = 32768LL;
    for (int k = 0; k < 6; k++) g = (g + target / g) / 2LL;
    return (g <= 0) ? 65536LL : (4294967296LL / g);
}

int main(int argc, char **argv) {
    int64_t n = (argc > 1) ? atoll(argv[1]) : 2000000LL;
    printf("dsin(0.5) %016llx\n", (unsigned long long)f64_bits(dsin(0.5)));
    printf("dsin(-2.75) %016llx\n", (unsigned long long)f64_bits(dsin(-2.75)));
    printf("dcos(1.25) %016llx\n", (unsigned long long)f64_bits(dcos(1.25)));
    printf("dcos(10) %016llx\n", (unsigned long long)f64_bits(dcos(10.0)));
    printf("datan2(1,3) %016llx\n", (unsigned long long)f64_bits(datan2(1.0, 3.0)));
    printf("datan2(-2,-0.5) %016llx\n", (unsigned long long)f64_bits(datan2(-2.0, -0.5)));
    printf("dasin(0.3) %016llx\n", (unsigned long long)f64_bits(datan2(0.3, sqrt((1.0 - 0.3) * (1.0 + 0.3)))));
    printf("dacos(-0.7) %016llx\n", (unsigned long long)f64_bits(datan2(sqrt((1.0 + 0.7) * (1.0 - 0.7)), -0.7)));
    printf("dexp(-0.0333) %016llx\n", (unsigned long long)f64_bits(dexp(-0.0333)));
    printf("dexp(4.2) %016llx\n", (unsigned long long)f64_bits(dexp(4.2)));
    printf("dhypot(1.5,2.25) %016llx\n", (unsigned long long)f64_bits(sqrt(1.5 * 1.5 + 2.25 * 2.25)));
    printf("dsin(1000) %016llx\n", (unsigned long long)f64_bits(dsin(1000.0)));

    int64_t seed = 987654321LL, mod_mask = 2147483647LL;
    int64_t acc_exp = 0, acc_sin = 0, acc_at2 = 0, acc_rsq = 0;
    for (int64_t i = 0; i < n; i++) {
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
    printf("q16 %lld %lld %lld %lld\n",
           (long long)acc_exp, (long long)acc_sin,
           (long long)acc_at2, (long long)acc_rsq);
    return 0;
}
