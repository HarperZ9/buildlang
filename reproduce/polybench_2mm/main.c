/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Standard PolyBench/C 4.2.1 Kernel: 2MM (C99 Reference) */
#include <stdio.h>
#include <stdlib.h>

static double run_2mm(long long ni, long long nj, long long nk, long long nl, long long reps) {
    const double alpha = 1.5, beta = 1.2;
    double *tmp = (double *)calloc((size_t)(ni * nj), sizeof(double));
    double *a = (double *)malloc((size_t)(ni * nk) * sizeof(double));
    double *b = (double *)malloc((size_t)(nk * nj) * sizeof(double));
    double *c = (double *)malloc((size_t)(nj * nl) * sizeof(double));
    double *d = (double *)malloc((size_t)(ni * nl) * sizeof(double));

    for (long long i = 0; i < ni; i++) {
        for (long long k = 0; k < nk; k++) a[i * nk + k] = (double)((i * k + 1) % ni) / (double)ni;
        for (long long l = 0; l < nl; l++) d[i * nl + l] = (double)((i * (l + 2)) % nk) / (double)nk;
    }
    for (long long k = 0; k < nk; k++)
        for (long long j = 0; j < nj; j++) b[k * nj + j] = (double)((k * (j + 1)) % nj) / (double)nj;
    for (long long j = 0; j < nj; j++)
        for (long long l = 0; l < nl; l++) c[j * nl + l] = (double)(((j * (l + 3)) + 1) % nl) / (double)nl;

    for (long long r = 0; r < reps; r++) {
        for (long long i = 0; i < ni; i++) {
            long long row_t = i * nj, row_a = i * nk;
            for (long long j = 0; j < nj; j++) tmp[row_t + j] = 0.0;
            for (long long k = 0; k < nk; k++) {
                double aik = alpha * a[row_a + k];
                long long row_b = k * nj;
                for (long long j = 0; j < nj; j++) tmp[row_t + j] += aik * b[row_b + j];
            }
        }
        for (long long i = 0; i < ni; i++) {
            long long row_d = i * nl, row_t = i * nj;
            for (long long l = 0; l < nl; l++) d[row_d + l] *= beta;
            for (long long j = 0; j < nj; j++) {
                double tij = tmp[row_t + j];
                long long row_c = j * nl;
                for (long long l = 0; l < nl; l++) d[row_d + l] += tij * c[row_c + l];
            }
        }
    }

    double sum = 0.0;
    for (long long p = 0; p < ni * nl; p++) sum += d[p];
    free(tmp); free(a); free(b); free(c); free(d);
    return sum;
}

int main(void) {
    printf("polybench_2mm %.6f\n", run_2mm(180, 190, 210, 220, 3));
    return 0;
}
