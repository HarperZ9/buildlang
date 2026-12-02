/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Standard PolyBench/C 4.2.1 Kernel: Jacobi-2D (C99 Reference) */
#include <stdio.h>
#include <stdlib.h>

static double run_jacobi_2d(long long n, long long tsteps) {
    double *a = (double *)malloc((size_t)(n * n) * sizeof(double));
    double *b = (double *)malloc((size_t)(n * n) * sizeof(double));
    for (long long i = 0; i < n; i++) {
        for (long long j = 0; j < n; j++) {
            a[i * n + j] = (double)(i * (j + 2) + 2) / (double)n;
            b[i * n + j] = (double)(i * (j + 3) + 3) / (double)n;
        }
    }
    for (long long t = 0; t < tsteps; t++) {
        for (long long i = 1; i < n - 1; i++) {
            long long r = i * n;
            for (long long j = 1; j < n - 1; j++) {
                b[r + j] = 0.2 * (a[r + j] + a[r + j - 1] + a[r + j + 1] + a[r + n + j] + a[r - n + j]);
            }
        }
        for (long long i = 1; i < n - 1; i++) {
            long long r = i * n;
            for (long long j = 1; j < n - 1; j++) {
                a[r + j] = 0.2 * (b[r + j] + b[r + j - 1] + b[r + j + 1] + b[r + n + j] + b[r - n + j]);
            }
        }
    }
    double sum = 0.0;
    for (long long p = 0; p < n * n; p++) sum += a[p];
    free(a); free(b);
    return sum;
}

int main(void) {
    printf("polybench_jacobi_2d %.6f\n", run_jacobi_2d(256, 200));
    return 0;
}
