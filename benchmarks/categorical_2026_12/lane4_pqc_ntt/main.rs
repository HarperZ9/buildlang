fn bit_reverse_permute(a: &mut [i64; 256]) {
    let mut j: usize = 0;
    for i in 1..256 {
        let mut bit: usize = 128;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            a.swap(i, j);
        }
    }
}

fn ntt_256(a: &mut [i64; 256], roots: &[i64; 256]) {
    let q: i64 = 3329;
    bit_reverse_permute(a);
    let mut len: usize = 2;
    while len <= 256 {
        let half = len >> 1;
        let step = 256 / len;
        let mut start = 0;
        while start < 256 {
            for k in 0..half {
                let u = a[start + k];
                let w = roots[k * step];
                let v = (a[start + k + half] * w) % q;
                let mut t0 = u + v;
                if t0 >= q { t0 -= q; }
                let mut t1 = u - v;
                if t1 < 0 { t1 += q; }
                a[start + k] = t0;
                a[start + k + half] = t1;
            }
            start += len;
        }
        len <<= 1;
    }
}

fn intt_256(a: &mut [i64; 256], inv_roots: &[i64; 256]) {
    let q: i64 = 3329;
    let n_inv: i64 = 3316;
    bit_reverse_permute(a);
    let mut len: usize = 2;
    while len <= 256 {
        let half = len >> 1;
        let step = 256 / len;
        let mut start = 0;
        while start < 256 {
            for k in 0..half {
                let u = a[start + k];
                let w = inv_roots[k * step];
                let v = (a[start + k + half] * w) % q;
                let mut t0 = u + v;
                if t0 >= q { t0 -= q; }
                let mut t1 = u - v;
                if t1 < 0 { t1 += q; }
                a[start + k] = t0;
                a[start + k + half] = t1;
            }
            start += len;
        }
        len <<= 1;
    }
    for i in 0..256 {
        a[i] = (a[i] * n_inv) % q;
    }
}

fn main() {
    let q: i64 = 3329;
    let omega: i64 = 17;
    let omega_inv: i64 = 1175;
    let mod_mask: i64 = 2147483647;

    let mut roots = [0i64; 256];
    let mut inv_roots = [0i64; 256];
    let mut pw: i64 = 1;
    let mut piw: i64 = 1;
    for i in 0..256 {
        roots[i] = pw;
        inv_roots[i] = piw;
        pw = (pw * omega) % q;
        piw = (piw * omega_inv) % q;
    }

    let mut orig = [0i64; 256];
    let mut poly = [0i64; 256];
    let mut seed: i64 = 135792468;
    let mut verified: i64 = 0;
    let mut checksum: i64 = 0;
    for _ in 0..2000 {
        for i in 0..256 {
            seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
            let c = (seed / 256) % q;
            orig[i] = c;
            poly[i] = c;
        }
        ntt_256(&mut poly, &roots);
        checksum = (checksum.wrapping_mul(31) + poly[0] + poly[127] * 7 + poly[255] * 13) & mod_mask;
        intt_256(&mut poly, &inv_roots);

        let mut ok = true;
        for i in 0..256 {
            if poly[i] != orig[i] { ok = false; }
        }
        if ok { verified += 1; }
    }
    println!("{} {}", verified, checksum);
}
