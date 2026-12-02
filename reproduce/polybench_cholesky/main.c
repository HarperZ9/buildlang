/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Standard PolyBench/C 4.2.1 Kernel: Cholesky Factorization (C99 Reference) */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

static double run_cholesky(long long n, long long reps) {
    double *a = (double *)malloc((size_t)(n * n) * sizeof(double));
    double acc = 0.0;
    for (long long r = 0; r < reps; r++) {
        for (long long i = 0; i < n; i++) {
            long long row = i * n;
            for (long long j = 0; j < n; j++) {
                a[row + j] = (i == j) ? ((double)n + 1.0)
                                      : ((double)((i * j + 1) % n) / (double)n);
            }
        }
        for (long long i = 0; i < n; i++) {
            long long row_i = i * n;
            for (long long j = 0; j < i; j++) {
                long long row_j = j * n;
                double s = a[row_i + j];
                for (long long k = 0; k < j; k++) s -= a[row_i + k] * a[row_j + k];
                a[row_i + j] = s / a[row_j + j];
            }
            double diag = a[row_i + i];
            for (long long k = 0; k < i; k++) {
                double v = a[row_i + k];
                diag -= v * v;
            }
            a[row_i + i] = sqrt(diag);
        }
        for (long long i = 0; i < n; i++) {
            long long row_i = i * n;
            for (long long j = 0; j <= i; j++) acc += a[row_i + j];
        }
    }
    free(a);
    return acc;
}

int main(void) {
    printf("polybench_cholesky %.6f\n", run_cholesky(320, 4));
    return 0;
}
