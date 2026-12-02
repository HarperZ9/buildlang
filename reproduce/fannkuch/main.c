/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Independent Reproduction Benchmark 3: Fannkuch-Redux (C99 Reference) */
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv) {
    long long n = (argc > 1) ? atoll(argv[1]) : 10LL;
    long long perm[16], perm1[16], count[16];
    long long max_flips = 0, checksum = 0, r = n;
    int odd = 0;
    for (long long i = 0; i < n; i++) { perm[i] = 0; perm1[i] = i; count[i] = 0; }
    for (;;) {
        while (r != 1) {
            count[r - 1] = r;
            r = r - 1;
        }
        for (long long i = 0; i < n; i++) perm[i] = perm1[i];
        long long flips = 0;
        long long k = perm[0];
        while (k != 0) {
            long long lo = 0, hi = k;
            while (lo < hi) {
                long long t = perm[lo];
                perm[lo] = perm[hi];
                perm[hi] = t;
                lo++;
                hi--;
            }
            flips++;
            k = perm[0];
        }
        if (flips > max_flips) max_flips = flips;
        checksum += odd ? -flips : flips;
        odd = !odd;
        for (;;) {
            if (r == n) {
                printf("%lld\nPfannkuchen(%lld) = %lld\n", checksum, n, max_flips);
                return 0;
            }
            long long p0 = perm1[0];
            for (long long j = 0; j < r; j++) perm1[j] = perm1[j + 1];
            perm1[r] = p0;
            count[r]--;
            if (count[r] > 0) break;
            r++;
        }
    }
}
