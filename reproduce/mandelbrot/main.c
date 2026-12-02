/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Standard CLBG Benchmark: Mandelbrot (C99 Reference) */
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv) {
    long long n = (argc > 1) ? atoll(argv[1]) : 2048LL;
    double nf = (double)n;
    long long hash = 0, set_bits = 0;
    for (long long y = 0; y < n; y++) {
        double ci = 2.0 * (double)y / nf - 1.0;
        long long byte_acc = 0, bit_num = 0;
        for (long long x = 0; x < n; x++) {
            double cr = 2.0 * (double)x / nf - 1.5;
            double zr = 0.0, zi = 0.0, tr = 0.0, ti = 0.0;
            for (int iter = 0; iter < 50 && (tr + ti) <= 4.0; iter++) {
                zi = 2.0 * zr * zi + ci;
                zr = tr - ti + cr;
                tr = zr * zr;
                ti = zi * zi;
            }
            byte_acc <<= 1;
            if ((tr + ti) <= 4.0) {
                byte_acc |= 1;
                set_bits++;
            }
            bit_num++;
            if (bit_num == 8) {
                hash = (hash * 131 + byte_acc + 1) % 2147483647LL;
                byte_acc = 0;
                bit_num = 0;
            }
        }
        if (bit_num > 0) {
            byte_acc <<= (8 - bit_num);
            hash = (hash * 131 + byte_acc + 1) % 2147483647LL;
        }
    }
    printf("mandelbrot(%lld) bits=%lld hash=%lld\n", n, set_bits, hash);
    return 0;
}
