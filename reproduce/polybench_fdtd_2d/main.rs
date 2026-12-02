// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Standard PolyBench/C 4.2.1 Kernel: FDTD-2D (Rust Reference)

fn run_fdtd_2d(nx: usize, ny: usize, tmax: usize) -> f64 {
    let mut ex = vec![0.0_f64; nx * ny];
    let mut ey = vec![0.0_f64; nx * ny];
    let mut hz = vec![0.0_f64; nx * ny];
    let mut fict = vec![0.0_f64; tmax];

    for t in 0..tmax { fict[t] = t as f64; }
    for i in 0..nx {
        for j in 0..ny {
            ex[i * ny + j] = (i * (j + 1)) as f64 / (nx as f64);
            ey[i * ny + j] = (i * (j + 2)) as f64 / (ny as f64);
            hz[i * ny + j] = (i * (j + 3)) as f64 / (nx as f64);
        }
    }

    for t in 0..tmax {
        for j in 0..ny { ey[j] = fict[t]; }
        for i in 1..nx {
            let r = i * ny;
            for j in 0..ny { ey[r + j] -= 0.5 * (hz[r + j] - hz[r - ny + j]); }
        }
        for i in 0..nx {
            let r = i * ny;
            for j in 1..ny { ex[r + j] -= 0.5 * (hz[r + j] - hz[r + j - 1]); }
        }
        for i in 0..(nx - 1) {
            let r = i * ny;
            for j in 0..(ny - 1) {
                hz[r + j] -= 0.7 * (ex[r + j + 1] - ex[r + j] + ey[r + ny + j] - ey[r + j]);
            }
        }
    }

    let mut sum = 0.0_f64;
    for &v in &hz { sum += v; }
    sum
}

fn main() {
    println!("polybench_fdtd_2d {:.6}", run_fdtd_2d(200, 240, 150));
}
