/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Standard PolyBench/C 4.2.1 Kernel: GEMM (C99 Reference) */
#include <stdio.h>
#include <stdlib.h>

static double run_gemm(long long ni, long long nj, long long nk, long long reps) {
    const double alpha = 1.5, beta = 1.2;
    double *a = (double *)malloc((size_t)(ni * nk) * sizeof(double));
    double *b = (double *)malloc((size_t)(nk * nj) * sizeof(double));
    double *c = (double *)malloc((size_t)(ni * nj) * sizeof(double));

    for (long long i = 0; i < ni; i++) {
        for (long long k = 0; k < nk; k++) a[i * nk + k] = (double)((i * (k + 1)) % nk) / (double)nk;
        for (long long j = 0; j < nj; j++) c[i * nj + j] = (double)((i * j) % ni) / (double)ni;
    }
    for (long long k = 0; k < nk; k++) {
        for (long long j = 0; j < nj; j++) b[k * nj + j] = (double)((k * (j + 2)) % nj) / (double)nj;
    }

    for (long long r = 0; r < reps; r++) {
        for (long long i = 0; i < ni; i++) {
            long long row_c = i * nj, row_a = i * nk;
            for (long long j = 0; j < nj; j++) c[row_c + j] *= beta;
            for (long long k = 0; k < nk; k++) {
                double aik = alpha * a[row_a + k];
                long long row_b = k * nj;
                for (long long j = 0; j < nj; j++) c[row_c + j] += aik * b[row_b + j];
            }
        }
    }

    double sum = 0.0;
    for (long long p = 0; p < ni * nj; p++) sum += c[p];
    free(a); free(b); free(c);
    return sum;
}

int main(void) {
    printf("polybench_gemm %.6f\n", run_gemm(256, 256, 256, 4));
    return 0;
}
