/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Standard PolyBench/C 4.2.1 Kernel: FDTD-2D (C99 Reference) */
#include <stdio.h>
#include <stdlib.h>

static double run_fdtd_2d(long long nx, long long ny, long long tmax) {
    double *ex = (double *)malloc((size_t)(nx * ny) * sizeof(double));
    double *ey = (double *)malloc((size_t)(nx * ny) * sizeof(double));
    double *hz = (double *)malloc((size_t)(nx * ny) * sizeof(double));
    double *fict = (double *)malloc((size_t)tmax * sizeof(double));

    for (long long t = 0; t < tmax; t++) fict[t] = (double)t;
    for (long long i = 0; i < nx; i++) {
        for (long long j = 0; j < ny; j++) {
            ex[i * ny + j] = (double)(i * (j + 1)) / (double)nx;
            ey[i * ny + j] = (double)(i * (j + 2)) / (double)ny;
            hz[i * ny + j] = (double)(i * (j + 3)) / (double)nx;
        }
    }

    for (long long t = 0; t < tmax; t++) {
        for (long long j = 0; j < ny; j++) ey[j] = fict[t];
        for (long long i = 1; i < nx; i++) {
            long long r = i * ny;
            for (long long j = 0; j < ny; j++) ey[r + j] -= 0.5 * (hz[r + j] - hz[r - ny + j]);
        }
        for (long long i = 0; i < nx; i++) {
            long long r = i * ny;
            for (long long j = 1; j < ny; j++) ex[r + j] -= 0.5 * (hz[r + j] - hz[r + j - 1]);
        }
        for (long long i = 0; i < nx - 1; i++) {
            long long r = i * ny;
            for (long long j = 0; j < ny - 1; j++) {
                hz[r + j] -= 0.7 * (ex[r + j + 1] - ex[r + j] + ey[r + ny + j] - ey[r + j]);
            }
        }
    }

    double sum = 0.0;
    for (long long p = 0; p < nx * ny; p++) sum += hz[p];
    free(ex); free(ey); free(hz); free(fict);
    return sum;
}

int main(void) {
    printf("polybench_fdtd_2d %.6f\n", run_fdtd_2d(200, 240, 150));
    return 0;
}
