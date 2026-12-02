// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Independent Reproduction Benchmark 4: Costas Array Enumeration (Rust Reference)

fn search_costas(
    col: usize,
    n: usize,
    stride: usize,
    perm: &mut [i64],
    used_row: &mut [i64],
    diff_used: &mut [i64],
    stats: &mut [i64; 2],
) {
    if col == n {
        stats[0] += 1;
        let mut h: i64 = 0;
        for k in 0..n {
            h = (h * 31 + perm[k] + 1) % 2147483647;
        }
        stats[1] = (stats[1] + h) % 2147483647;
        return;
    }
    for r in 0..n {
        if used_row[r] == 0 {
            let mut ok = true;
            let mut marked = 0usize;
            for prev in 0..col {
                let idx = (col - prev) * stride + ((r as i64 - perm[prev] + n as i64) as usize);
                if diff_used[idx] != 0 {
                    ok = false;
                    break;
                }
                diff_used[idx] = 1;
                marked += 1;
            }
            if ok {
                used_row[r] = 1;
                perm[col] = r as i64;
                search_costas(col + 1, n, stride, perm, used_row, diff_used, stats);
                used_row[r] = 0;
            }
            for u in 0..marked {
                let idx = (col - u) * stride + ((r as i64 - perm[u] + n as i64) as usize);
                diff_used[idx] = 0;
            }
        }
    }
}

fn main() {
    let n: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(11);
    let stride = 2 * n;
    let mut perm = vec![0i64; n];
    let mut used_row = vec![0i64; n];
    let mut diff_used = vec![0i64; n * stride];
    let mut stats = [0i64; 2];
    search_costas(0, n, stride, &mut perm, &mut used_row, &mut diff_used, &mut stats);
    println!("costas({}) = {} checksum={}", n, stats[0], stats[1]);
}
