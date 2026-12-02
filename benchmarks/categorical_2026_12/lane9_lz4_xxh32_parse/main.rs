fn main() {
    let rounds: i64 = 32;
    let blen: usize = 16384;
    let mut buf = vec![0i64; blen];
    let mut ht = vec![-1i64; 4096];
    let mod_mask: i64 = 2147483647;
    let mut total_matched: i64 = 0;
    let mut total_hash: i64 = 2166136261;
    let mut magic_hits: i64 = 0;

    for r in 0..rounds {
        let mut seed: i64 = 13579 + r * 97;
        for i in 0..blen {
            if (i & 63) < 48 {
                buf[i] = (((i as i64) & 15) + r) & 255;
            } else {
                seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
                buf[i] = (seed / 65536) & 255;
            }
        }
        if (r & 1) == 0 { buf[0] = 123; buf[1] = 34; }
        else { buf[0] = 77; buf[1] = 90; }
        if (buf[0] == 77 && buf[1] == 90) || buf[0] == 123 { magic_hits += 1; }

        ht.fill(-1);
        let mut pos: usize = 0;
        while pos + 4 <= blen {
            let seq = buf[pos] + buf[pos + 1] * 256 + buf[pos + 2] * 65536 + (buf[pos + 3] & 127) * 16777216;
            let h = ((((seq.wrapping_mul(22468225)) & mod_mask) / 524288) & 4095) as usize;
            let prev = ht[h];
            ht[h] = pos as i64;
            if prev >= 0 && ((pos as i64) - prev) < 65535 {
                let p = prev as usize;
                if buf[p] == buf[pos] && buf[p + 1] == buf[pos + 1]
                    && buf[p + 2] == buf[pos + 2] && buf[p + 3] == buf[pos + 3] {
                    let mut mlen: usize = 4;
                    while pos + mlen < blen && buf[p + mlen] == buf[pos + mlen] && mlen < 64 {
                        mlen += 1;
                    }
                    total_matched += mlen as i64;
                    pos += mlen;
                    continue;
                }
            }
            pos += 1;
        }
        let mut hsum: i64 = 2166136261;
        for i in 0..blen {
            hsum = ((hsum ^ buf[i]).wrapping_mul(16777619)) & mod_mask;
        }
        total_hash = ((total_hash ^ hsum).wrapping_mul(16777619)) & mod_mask;
    }
    println!("{} {} {}", total_matched, magic_hits, total_hash);
}
