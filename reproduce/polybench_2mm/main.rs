// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Standard PolyBench/C 4.2.1 Kernel: 2MM (Rust Reference)

fn run_2mm(ni: usize, nj: usize, nk: usize, nl: usize, reps: usize) -> f64 {
    let alpha = 1.5_f64;
    let beta = 1.2_f64;
    let mut tmp = vec![0.0_f64; ni * nj];
    let mut a = vec![0.0_f64; ni * nk];
    let mut b = vec![0.0_f64; nk * nj];
    let mut c = vec![0.0_f64; nj * nl];
    let mut d = vec![0.0_f64; ni * nl];

    for i in 0..ni {
        for k in 0..nk { a[i * nk + k] = ((i * k + 1) % ni) as f64 / (ni as f64); }
        for l in 0..nl { d[i * nl + l] = ((i * (l + 2)) % nk) as f64 / (nk as f64); }
    }
    for k in 0..nk {
        for j in 0..nj { b[k * nj + j] = ((k * (j + 1)) % nj) as f64 / (nj as f64); }
    }
    for j in 0..nj {
        for l in 0..nl { c[j * nl + l] = (((j * (l + 3)) + 1) % nl) as f64 / (nl as f64); }
    }

    for _ in 0..reps {
        for i in 0..ni {
            let row_t = i * nj;
            let row_a = i * nk;
            for j in 0..nj { tmp[row_t + j] = 0.0; }
            for k in 0..nk {
                let aik = alpha * a[row_a + k];
                let row_b = k * nj;
                for j in 0..nj { tmp[row_t + j] += aik * b[row_b + j]; }
            }
        }
        for i in 0..ni {
            let row_d = i * nl;
            let row_t = i * nj;
            for l in 0..nl { d[row_d + l] *= beta; }
            for j in 0..nj {
                let tij = tmp[row_t + j];
                let row_c = j * nl;
                for l in 0..nl { d[row_d + l] += tij * c[row_c + l]; }
            }
        }
    }

    let mut sum = 0.0_f64;
    for &v in &d { sum += v; }
    sum
}

fn main() {
    println!("polybench_2mm {:.6}", run_2mm(180, 190, 210, 220, 3));
}
