fn exp2_q16(x: i64) -> i64 {
    let k = x / 65536;
    let f = x - k * 65536;
    let t4 = 630;
    let t3 = 3638 + (t4 * f) / 65536;
    let t2 = 15743 + (t3 * f) / 65536;
    let t1 = 45426 + (t2 * f) / 65536;
    let res = 65536 + (t1 * f) / 65536;
    res << k
}

fn sin_q16(angle: i64) -> i64 {
    let mut a = angle % 411775;
    if a < 0 { a += 411775; }
    let mut neg = false;
    if a >= 205887 {
        a -= 205887;
        neg = true;
    }
    if a > 102944 {
        a = 205887 - a;
    }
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
    let base = if ax >= ay {
        let r = (ay * 65536) / ax;
        atan_unit_q16(r)
    } else {
        let r = (ax * 65536) / ay;
        102944 - atan_unit_q16(r)
    };
    let ang = if x < 0 { 205887 - base } else { base };
    if y < 0 { -ang } else { ang }
}

fn rsqrt_q16(x: i64) -> i64 {
    let target = x * 65536;
    let mut g: i64 = 65536;
    if x > 262144 { g = 131072; }
    else if x < 16384 { g = 32768; }
    let mut k = 0;
    while k < 6 {
        g = (g + target / g) / 2;
        k += 1;
    }
    if g <= 0 { return 65536; }
    4294967296 / g
}

fn main() {
    let mut seed: i64 = 987654321;
    let mod_mask: i64 = 2147483647;
    let mut acc_exp: i64 = 0;
    let mut acc_sin: i64 = 0;
    let mut acc_at2: i64 = 0;
    let mut acc_rsq: i64 = 0;
    let mut i: i64 = 0;
    while i < 500000 {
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
        i += 1;
    }
    println!("{} {} {} {}", acc_exp, acc_sin, acc_at2, acc_rsq);
}
