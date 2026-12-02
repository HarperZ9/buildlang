// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Standard CLBG Benchmark: Mandelbrot (Rust Reference)

fn main() {
    let n: i64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(2048);
    let nf = n as f64;
    let mut hash: i64 = 0;
    let mut set_bits: i64 = 0;
    for y in 0..n {
        let ci = 2.0 * (y as f64) / nf - 1.0;
        let mut byte_acc: i64 = 0;
        let mut bit_num: i64 = 0;
        for x in 0..n {
            let cr = 2.0 * (x as f64) / nf - 1.5;
            let (mut zr, mut zi, mut tr, mut ti) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
            let mut iter = 0;
            while iter < 50 && (tr + ti) <= 4.0 {
                zi = 2.0 * zr * zi + ci;
                zr = tr - ti + cr;
                tr = zr * zr;
                ti = zi * zi;
                iter += 1;
            }
            byte_acc <<= 1;
            if (tr + ti) <= 4.0 {
                byte_acc |= 1;
                set_bits += 1;
            }
            bit_num += 1;
            if bit_num == 8 {
                hash = (hash * 131 + byte_acc + 1) % 2147483647;
                byte_acc = 0;
                bit_num = 0;
            }
        }
        if bit_num > 0 {
            byte_acc <<= 8 - bit_num;
            hash = (hash * 131 + byte_acc + 1) % 2147483647;
        }
    }
    println!("mandelbrot({}) bits={} hash={}", n, set_bits, hash);
}
