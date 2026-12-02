// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Standard PolyBench/C 4.2.1 Kernel: GEMM (Rust Reference)

fn run_gemm(ni: usize, nj: usize, nk: usize, reps: usize) -> f64 {
    let alpha = 1.5_f64;
    let beta = 1.2_f64;
    let mut a = vec![0.0_f64; ni * nk];
    let mut b = vec![0.0_f64; nk * nj];
    let mut c = vec![0.0_f64; ni * nj];

    for i in 0..ni {
        for k in 0..nk { a[i * nk + k] = ((i * (k + 1)) % nk) as f64 / (nk as f64); }
        for j in 0..nj { c[i * nj + j] = ((i * j) % ni) as f64 / (ni as f64); }
    }
    for k in 0..nk {
        for j in 0..nj { b[k * nj + j] = ((k * (j + 2)) % nj) as f64 / (nj as f64); }
    }

    for _ in 0..reps {
        for i in 0..ni {
            let row_c = i * nj;
            let row_a = i * nk;
            for j in 0..nj { c[row_c + j] *= beta; }
            for k in 0..nk {
                let aik = alpha * a[row_a + k];
                let row_b = k * nj;
                for j in 0..nj { c[row_c + j] += aik * b[row_b + j]; }
            }
        }
    }

    let mut sum = 0.0_f64;
    for &v in &c { sum += v; }
    sum
}

fn main() {
    println!("polybench_gemm {:.6}", run_gemm(256, 256, 256, 4));
}
