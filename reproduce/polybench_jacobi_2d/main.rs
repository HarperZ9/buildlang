// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Standard PolyBench/C 4.2.1 Kernel: Jacobi-2D (Rust Reference)

fn run_jacobi_2d(n: usize, tsteps: usize) -> f64 {
    let mut a = vec![0.0_f64; n * n];
    let mut b = vec![0.0_f64; n * n];
    for i in 0..n {
        for j in 0..n {
            a[i * n + j] = (i * (j + 2) + 2) as f64 / (n as f64);
            b[i * n + j] = (i * (j + 3) + 3) as f64 / (n as f64);
        }
    }
    for _ in 0..tsteps {
        for i in 1..(n - 1) {
            let r = i * n;
            for j in 1..(n - 1) {
                b[r + j] = 0.2 * (a[r + j] + a[r + j - 1] + a[r + j + 1] + a[r + n + j] + a[r - n + j]);
            }
        }
        for i in 1..(n - 1) {
            let r = i * n;
            for j in 1..(n - 1) {
                a[r + j] = 0.2 * (b[r + j] + b[r + j - 1] + b[r + j + 1] + b[r + n + j] + b[r - n + j]);
            }
        }
    }
    let mut sum = 0.0_f64;
    for &v in &a { sum += v; }
    sum
}

fn main() {
    println!("polybench_jacobi_2d {:.6}", run_jacobi_2d(256, 200));
}
