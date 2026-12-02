#[inline(always)]
fn mod_pos(x: i64, m: i64) -> i64 { let r = x % m; if r < 0 { r + m } else { r } }

#[inline(always)]
fn crt3_signed(r0: i64, r1: i64, r2: i64) -> i64 {
    let x0 = r0;
    let x1 = mod_pos((r1 - x0) * 43, 257);
    let t2 = mod_pos((r2 - x0) * 22, 263);
    let x2 = mod_pos((t2 - x1) * 44, 263);
    let u = x0 + 251 * (x1 + 257 * x2);
    if u >= 8482670 { u - 16965341 } else { u }
}

fn main() {
    let n: usize = 48;
    let rounds: i64 = 12;
    let mut a = vec![0i64; n * n];
    let mut b = vec![0i64; n * n];
    for i in 0..(n * n) {
        a[i] = (((i as i64) * 37 + 13) % 101) - 50;
        b[i] = (((i as i64) * 53 + 7) % 101) - 50;
    }
    let mod_mask: i64 = 2147483647;
    let mut hash: i64 = 2166136261;
    let mut trace: i64 = 0;
    for r in 0..rounds {
        for row in 0..n {
            for col in 0..n {
                let (mut s0, mut s1, mut s2) = (0i64, 0i64, 0i64);
                for k in 0..n {
                    let av = a[row * n + k] + (r & 3);
                    let bv = b[k * n + col];
                    s0 = (s0 + mod_pos(av, 251) * mod_pos(bv, 251)) % 251;
                    s1 = (s1 + mod_pos(av, 257) * mod_pos(bv, 257)) % 257;
                    s2 = (s2 + mod_pos(av, 263) * mod_pos(bv, 263)) % 263;
                }
                let val = crt3_signed(s0, s1, s2);
                if row == col { trace += val; }
                hash = ((hash ^ (val & 65535)).wrapping_mul(16777619)) & mod_mask;
            }
        }
    }
    println!("{} {}", trace, hash);
}
