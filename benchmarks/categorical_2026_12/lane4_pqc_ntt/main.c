#include <stdio.h>
#include <stdint.h>

static void bit_reverse_permute(int64_t *a) {
    int64_t j = 0;
    for (int64_t i = 1; i < 256; i++) {
        int64_t bit = 128;
        while ((j & bit) != 0) {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if (i < j) {
            int64_t tmp = a[i];
            a[i] = a[j];
            a[j] = tmp;
        }
    }
}

static void ntt_256(int64_t *a, const int64_t *roots) {
    const int64_t q = 3329;
    bit_reverse_permute(a);
    for (int64_t len = 2; len <= 256; len <<= 1) {
        int64_t half = len >> 1;
        int64_t step = 256 / len;
        for (int64_t start = 0; start < 256; start += len) {
            for (int64_t k = 0; k < half; k++) {
                int64_t u = a[start + k];
                int64_t w = roots[k * step];
                int64_t v = (a[start + k + half] * w) % q;
                int64_t t0 = u + v;
                if (t0 >= q) t0 -= q;
                int64_t t1 = u - v;
                if (t1 < 0) t1 += q;
                a[start + k] = t0;
                a[start + k + half] = t1;
            }
        }
    }
}

static void intt_256(int64_t *a, const int64_t *inv_roots) {
    const int64_t q = 3329;
    const int64_t n_inv = 3316;
    bit_reverse_permute(a);
    for (int64_t len = 2; len <= 256; len <<= 1) {
        int64_t half = len >> 1;
        int64_t step = 256 / len;
        for (int64_t start = 0; start < 256; start += len) {
            for (int64_t k = 0; k < half; k++) {
                int64_t u = a[start + k];
                int64_t w = inv_roots[k * step];
                int64_t v = (a[start + k + half] * w) % q;
                int64_t t0 = u + v;
                if (t0 >= q) t0 -= q;
                int64_t t1 = u - v;
                if (t1 < 0) t1 += q;
                a[start + k] = t0;
                a[start + k + half] = t1;
            }
        }
    }
    for (int64_t i = 0; i < 256; i++) {
        a[i] = (a[i] * n_inv) % q;
    }
}

int main(void) {
    const int64_t q = 3329;
    const int64_t omega = 17;
    const int64_t omega_inv = 1175;
    const int64_t mod_mask = 2147483647LL;

    int64_t roots[256], inv_roots[256];
    int64_t pw = 1, piw = 1;
    for (int64_t i = 0; i < 256; i++) {
        roots[i] = pw;
        inv_roots[i] = piw;
        pw = (pw * omega) % q;
        piw = (piw * omega_inv) % q;
    }

    int64_t orig[256], poly[256];
    int64_t seed = 135792468LL;
    int64_t verified = 0;
    int64_t checksum = 0;
    for (int64_t iter = 0; iter < 2000; iter++) {
        for (int64_t i = 0; i < 256; i++) {
            seed = (seed * 1103515245LL + 12345LL) & mod_mask;
            int64_t c = (seed / 256LL) % q;
            orig[i] = c;
            poly[i] = c;
        }
        ntt_256(poly, roots);
        checksum = (checksum * 31LL + poly[0] + poly[127] * 7LL + poly[255] * 13LL) & mod_mask;
        intt_256(poly, inv_roots);

        int ok = 1;
        for (int64_t i = 0; i < 256; i++) {
            if (poly[i] != orig[i]) ok = 0;
        }
        if (ok) verified++;
    }
    printf("%lld %lld\n", (long long)verified, (long long)checksum);
    return 0;
}
