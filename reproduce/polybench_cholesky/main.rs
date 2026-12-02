// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Standard PolyBench/C 4.2.1 Kernel: Cholesky Factorization (Rust Reference)

fn run_cholesky(n: usize, reps: usize) -> f64 {
    let mut a = vec![0.0_f64; n * n];
    let mut acc = 0.0_f64;
    for _ in 0..reps {
        for i in 0..n {
            let row = i * n;
            for j in 0..n {
                a[row + j] = if i == j {
                    (n as f64) + 1.0
                } else {
                    ((i * j + 1) % n) as f64 / (n as f64)
                };
            }
        }
        for i in 0..n {
            let row_i = i * n;
            for j in 0..i {
                let row_j = j * n;
                let mut s = a[row_i + j];
                for k in 0..j {
                    s -= a[row_i + k] * a[row_j + k];
                }
                a[row_i + j] = s / a[row_j + j];
            }
            let mut diag = a[row_i + i];
            for k in 0..i {
                let v = a[row_i + k];
                diag -= v * v;
            }
            a[row_i + i] = diag.sqrt();
        }
        for i in 0..n {
            let row_i = i * n;
            for j in 0..=i {
                acc += a[row_i + j];
            }
        }
    }
    acc
}

fn main() {
    println!("polybench_cholesky {:.6}", run_cholesky(320, 4));
}
