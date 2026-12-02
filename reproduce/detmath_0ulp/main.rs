// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Independent Reproduction Benchmark 6: 0-ULP DETMATH + Q16.16 (Rust Reference)

const DPI: f64 = 3.141592653589793;
const PIO2_HI: f64 = 1.57079632673412561417;
const PIO2_LO: f64 = 6.07710050650619224932e-11;
const INV_PIO2: f64 = 6.36619772367581382433e-1;
const LN2_HI: f64 = 6.93147180369123816490e-1;
const LN2_LO: f64 = 1.90821492927058770002e-10;
const INV_LN2: f64 = 1.44269504088896338700;

const S1: f64 = -1.66666666666666324348e-1;
const S2: f64 = 8.33333333332248946124e-3;
const S3: f64 = -1.98412698298579493134e-4;
const S4: f64 = 2.75573137070700676789e-6;
const S5: f64 = -2.50507602534068634195e-8;
const S6: f64 = 1.58969099521155010221e-10;
const C1: f64 = 4.16666666666666019037e-2;
const C2: f64 = -1.38888888888741095749e-3;
const C3: f64 = 2.48015872894767294178e-5;
const C4: f64 = -2.75573143513906633035e-7;
const C5: f64 = 2.08757232129817482790e-9;
const C6: f64 = -1.13596475577881948265e-11;

fn ksin(r: f64) -> f64 {
    let z = r * r;
    r + r * z * (S1 + z * (S2 + z * (S3 + z * (S4 + z * (S5 + z * S6)))))
}
fn kcos(r: f64) -> f64 {
    let z = r * r;
    1.0 - 0.5 * z + z * z * (C1 + z * (C2 + z * (C3 + z * (C4 + z * (C5 + z * C6)))))
}
fn quadrant(x: f64) -> f64 {
    let k = (x * INV_PIO2 + 0.5).floor();
    ((k % 4.0) + 4.0) % 4.0
}
fn reduced(x: f64) -> f64 {
    let k = (x * INV_PIO2 + 0.5).floor();
    (x - k * PIO2_HI) - k * PIO2_LO
}
fn dsin(x: f64) -> f64 {
    let r = reduced(x);
    let q = quadrant(x);
    if q == 0.0 { ksin(r) }
    else if q == 1.0 { kcos(r) }
    else if q == 2.0 { -ksin(r) }
    else { -kcos(r) }
}
fn dcos(x: f64) -> f64 {
    let r = reduced(x);
    let q = quadrant(x);
    if q == 0.0 { kcos(r) }
    else if q == 1.0 { -ksin(r) }
    else if q == 2.0 { -kcos(r) }
    else { ksin(r) }
}
fn katan(t: f64) -> f64 {
    let z = t * t;
    let mut p = -1.0 / 31.0;
    let mut n: i64 = 14;
    while n >= 0 {
        let s = if n % 2 == 1 { -1.0 } else { 1.0 };
        p = s / ((2 * n + 1) as f64) + z * p;
        n -= 1;
    }
    t * p
}
fn datan(x0: f64) -> f64 {
    if x0 < 0.0 { return -datan(-x0); }
    let mut x = x0;
    let mut base = 0.0;
    let mut sign = 1.0;
    if x > 1.0 { x = 1.0 / x; base = DPI / 2.0; sign = -1.0; }
    let s3 = 3.0_f64.sqrt();
    let r = if x > 2.0 - s3 { DPI / 6.0 + katan((x * s3 - 1.0) / (x + s3)) } else { katan(x) };
    base + sign * r
}
fn datan2(y: f64, x: f64) -> f64 {
    let a = datan((y / x).abs());
    if x > 0.0 { if y < 0.0 { -a } else { a } }
    else { if y < 0.0 { -(DPI - a) } else { DPI - a } }
}
fn dexp(x: f64) -> f64 {
    let kf = (x * INV_LN2 + 0.5).floor();
    let r = (x - kf * LN2_HI) - kf * LN2_LO;
    let mut c = 1.0;
    for i in 1..=13 { c /= i as f64; }
    let mut p = c;
    let mut n: i64 = 12;
    while n >= 0 {
        let mut cn = 1.0;
        for j in 1..=n { cn /= j as f64; }
        p = cn + r * p;
        n -= 1;
    }
    let k = kf as i64;
    p * f64::from_bits(((k + 1023) as u64) << 52)
}

fn exp2_q16(x: i64) -> i64 {
    let k = x / 65536;
    let f = x - k * 65536;
    let t3 = 3638 + (630 * f) / 65536;
    let t2 = 15743 + (t3 * f) / 65536;
    let t1 = 45426 + (t2 * f) / 65536;
    let res = 65536 + (t1 * f) / 65536;
    res << k
}
fn sin_q16(angle: i64) -> i64 {
    let mut a = angle % 411775;
    if a < 0 { a += 411775; }
    let mut neg = false;
    if a >= 205887 { a -= 205887; neg = true; }
    if a > 102944 { a = 205887 - a; }
    let a2 = (a * a) / 65536;
    let a3 = (a2 * a) / 65536;
    let a5 = (a3 * a2) / 65536;
    let val = a - a3 / 6 + a5 / 120;
    if neg { -val } else { val }
}
fn atan_unit_q16(r: i64) -> i64 {
    let r2 = (r * r) / 65536;
    let r4 = (r2 * r2) / 65536;
    let r6 = (r4 * r2) / 65536;
    let poly = 65527 - (21646 * r2) / 65536 + (11806 * r4) / 65536 - (5579 * r6) / 65536;
    (r * poly) / 65536
}
fn atan2_q16(y: i64, x: i64) -> i64 {
    if x == 0 && y == 0 { return 0; }
    let ax = if x < 0 { -x } else { x };
    let ay = if y < 0 { -y } else { y };
    let base = if ax >= ay { atan_unit_q16((ay * 65536) / ax) }
               else { 102944 - atan_unit_q16((ax * 65536) / ay) };
    let ang = if x < 0 { 205887 - base } else { base };
    if y < 0 { -ang } else { ang }
}
fn rsqrt_q16(x: i64) -> i64 {
    let target = x * 65536;
    let mut g: i64 = 65536;
    if x > 262144 { g = 131072; }
    else if x < 16384 { g = 32768; }
    for _ in 0..6 { g = (g + target / g) / 2; }
    if g <= 0 { 65536 } else { 4294967296 / g }
}

fn main() {
    let n: i64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(2000000);
    println!("dsin(0.5) {:016x}", dsin(0.5).to_bits());
    println!("dsin(-2.75) {:016x}", dsin(-2.75).to_bits());
    println!("dcos(1.25) {:016x}", dcos(1.25).to_bits());
    println!("dcos(10) {:016x}", dcos(10.0).to_bits());
    println!("datan2(1,3) {:016x}", datan2(1.0, 3.0).to_bits());
    println!("datan2(-2,-0.5) {:016x}", datan2(-2.0, -0.5).to_bits());
    println!("dasin(0.3) {:016x}", datan2(0.3, ((1.0_f64 - 0.3) * (1.0_f64 + 0.3)).sqrt()).to_bits());
    println!("dacos(-0.7) {:016x}", datan2(((1.0_f64 + 0.7) * (1.0_f64 - 0.7)).sqrt(), -0.7).to_bits());
    println!("dexp(-0.0333) {:016x}", dexp(-0.0333).to_bits());
    println!("dexp(4.2) {:016x}", dexp(4.2).to_bits());
    println!("dhypot(1.5,2.25) {:016x}", (1.5_f64 * 1.5 + 2.25 * 2.25).sqrt().to_bits());
    println!("dsin(1000) {:016x}", dsin(1000.0).to_bits());

    let mut seed: i64 = 987654321;
    let mod_mask: i64 = 2147483647;
    let mut acc_exp: i64 = 0;
    let mut acc_sin: i64 = 0;
    let mut acc_at2: i64 = 0;
    let mut acc_rsq: i64 = 0;
    for _ in 0..n {
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let x_exp = seed & 262143;
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let x_ang = seed % 411775;
        let ax = ((seed / 256) & 65535) - 32768;
        let ay = ((seed / 65536) & 65535) - 32768;
        let x_rsq = (seed & 524287) + 4096;
        acc_exp = (acc_exp + exp2_q16(x_exp)) & mod_mask;
        acc_sin = (acc_sin + sin_q16(x_ang)) & mod_mask;
        acc_at2 = (acc_at2 + atan2_q16(ay, ax)) & mod_mask;
        acc_rsq = (acc_rsq + rsqrt_q16(x_rsq)) & mod_mask;
    }
    println!("q16 {} {} {} {}", acc_exp, acc_sin, acc_at2, acc_rsq);
}
