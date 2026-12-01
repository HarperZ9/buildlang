fn main() {
    let rows: usize = 256;
    let cols_packed: usize = 64;
    let mod_mask: i64 = 2147483647;

    let mut weights = vec![0i64; rows * cols_packed];
    let mut seed: i64 = 777888999;
    for b in 0..(rows * cols_packed) {
        let mut packed: i64 = 0;
        for k in 0..4 {
            seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
            let code = (seed / 256) % 3;
            packed |= code << (k * 2);
        }
        weights[b] = packed;
    }

    let mut x = [0i64; 256];
    let mut state = [0i64; 256];
    for i in 0..rows {
        x[i] = (((i as i64) * 37 + 13) & 511) - 256;
    }

    for step in 0..400i64 {
        for r in 0..rows {
            let row_off = r * cols_packed;
            let mut acc: i64 = 0;
            for cb in 0..cols_packed {
                let p = weights[row_off + cb];
                let c0 = cb * 4;

                let w0 = p & 3;
                if w0 == 1 { acc += x[c0]; }
                else if w0 == 2 { acc -= x[c0]; }

                let w1 = (p >> 2) & 3;
                if w1 == 1 { acc += x[c0 + 1]; }
                else if w1 == 2 { acc -= x[c0 + 1]; }

                let w2 = (p >> 4) & 3;
                if w2 == 1 { acc += x[c0 + 2]; }
                else if w2 == 2 { acc -= x[c0 + 2]; }

                let w3 = (p >> 6) & 3;
                if w3 == 1 { acc += x[c0 + 3]; }
                else if w3 == 2 { acc -= x[c0 + 3]; }
            }
            let s_prev = state[r];
            state[r] = s_prev - (s_prev >> 3) + (acc >> 4);
        }
        for r in 0..rows {
            x[r] = ((state[r] ^ (step * 17 + r as i64)) & 511) - 256;
        }
    }

    let mut checksum: i64 = 0;
    for i in 0..rows {
        let v = if state[i] < 0 { -state[i] } else { state[i] };
        checksum = (checksum.wrapping_mul(31) + v) & mod_mask;
    }
    println!("{}", checksum);
}
