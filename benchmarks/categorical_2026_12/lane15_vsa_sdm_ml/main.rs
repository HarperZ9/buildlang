#[inline(always)]
fn popcnt31(x_in: i64) -> i64 {
    let mut x = x_in & 2147483647;
    x = x - ((x >> 1) & 1431655765);
    x = (x & 858993459) + ((x >> 2) & 858993459);
    x = (x + (x >> 4)) & 252645135;
    x = x + (x >> 8);
    x = x + (x >> 16);
    x & 63
}

fn main() {
    let (n_q, n_rows, words) = (256usize, 256usize, 16usize);
    let (radius, mod_mask) = (248i64, 2147483647i64);
    let mut addrs = vec![0i64; n_rows * words];
    let mut queries = vec![0i64; n_q * words];
    let mut seed: i64 = 31415926;
    for v in &mut addrs {
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        *v = seed;
    }
    for v in &mut queries {
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        *v = seed;
    }
    let mut total_active: i64 = 0;
    let mut total_dist: i64 = 0;
    let mut hash: i64 = 2166136261;
    for q in 0..n_q {
        let q_off = q * words;
        for r in 0..n_rows {
            let r_off = r * words;
            let mut d: i64 = 0;
            for w in 0..words {
                d += popcnt31(queries[q_off + w] ^ addrs[r_off + w]);
            }
            total_dist += d;
            if d <= radius {
                total_active += 1;
                hash = ((hash ^ d).wrapping_mul(16777619)) & mod_mask;
            }
        }
    }
    println!("{} {} {}", total_active, total_dist, hash);
}
