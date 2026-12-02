fn main() {
    let n: usize = 128;
    let inf: i64 = 1_000_000_000;
    let mut dist = vec![0i64; n * n];
    let mut seed: i64 = 777777;
    let mod_mask: i64 = 2147483647;
    for i in 0..n {
        for j in 0..n {
            if i != j {
                seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
                dist[i * n + j] = if (seed & 3) == 0 { inf } else { ((seed / 65536) & 1023) + 1 };
            }
        }
    }
    for k in 0..n {
        let k_off = k * n;
        for i in 0..n {
            let i_off = i * n;
            let dik = dist[i_off + k];
            for j in 0..n {
                let cand = dik + dist[k_off + j];
                if cand < dist[i_off + j] {
                    dist[i_off + j] = cand;
                }
            }
        }
    }
    let mut total: i64 = 0;
    let mut hash: i64 = 2166136261;
    for &d in &dist {
        total += d;
        hash = ((hash ^ (d & 65535)).wrapping_mul(16777619)) & mod_mask;
    }
    println!("{} {}", total, hash);
}
