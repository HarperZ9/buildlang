/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Independent Reproduction Benchmark 4: Costas Array Enumeration (C99 Reference) */
#include <stdio.h>
#include <stdlib.h>

static void search_costas(
    long long col,
    long long n,
    long long stride,
    long long *perm,
    long long *used_row,
    long long *diff_used,
    long long *stats
) {
    if (col == n) {
        stats[0] += 1;
        long long h = 0;
        for (long long k = 0; k < n; k++) {
            h = (h * 31 + perm[k] + 1) % 2147483647LL;
        }
        stats[1] = (stats[1] + h) % 2147483647LL;
        return;
    }
    for (long long r = 0; r < n; r++) {
        if (used_row[r] == 0) {
            int ok = 1;
            long long marked = 0;
            for (long long prev = 0; prev < col; prev++) {
                long long idx = (col - prev) * stride + (r - perm[prev] + n);
                if (diff_used[idx] != 0) {
                    ok = 0;
                    break;
                }
                diff_used[idx] = 1;
                marked++;
            }
            if (ok) {
                used_row[r] = 1;
                perm[col] = r;
                search_costas(col + 1, n, stride, perm, used_row, diff_used, stats);
                used_row[r] = 0;
            }
            for (long long u = 0; u < marked; u++) {
                long long idx = (col - u) * stride + (r - perm[u] + n);
                diff_used[idx] = 0;
            }
        }
    }
}

int main(int argc, char **argv) {
    long long n = (argc > 1) ? atoll(argv[1]) : 11LL;
    long long stride = 2 * n;
    long long *perm = (long long *)calloc((size_t)n, sizeof(long long));
    long long *used_row = (long long *)calloc((size_t)n, sizeof(long long));
    long long *diff_used = (long long *)calloc((size_t)(n * stride), sizeof(long long));
    long long stats[2] = {0, 0};
    search_costas(0, n, stride, perm, used_row, diff_used, stats);
    printf("costas(%lld) = %lld checksum=%lld\n", n, stats[0], stats[1]);
    free(perm); free(used_row); free(diff_used);
    return 0;
}
