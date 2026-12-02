#[inline(always)]
fn q16_trunc(a: i64, b: i64) -> i64 { (a * b) / 65536 }
#[inline(always)]
fn clamp_q16(x: i64) -> i64 { if x > 131072 { 131072 } else if x < -131072 { -131072 } else { x } }

fn main() {
    let samples: i64 = 48000;
    let mut z1 = [0i64; 8];
    let mut z2 = [0i64; 8];
    let mut m1 = [0i64; 8];
    let mut m2 = [0i64; 8];
    let (b0, b1, b2, a1, a2) = (16384i64, 32768i64, 16384i64, -45875i64, 19660i64);
    let mod_mask: i64 = 2147483647;
    let mut seed: i64 = 424242;
    let mut energy: i64 = 0;
    let mut hash: i64 = 2166136261;

    for _ in 0..samples {
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let x_in = ((seed / 65536) & 32767) - 16384;
        let mut mix: i64 = 0;
        for c in 0..8 {
            let y = q16_trunc(b0, x_in) + z1[c];
            let nz1 = q16_trunc(b1, x_in) - q16_trunc(a1, y) + z2[c];
            let nz2 = q16_trunc(b2, x_in) - q16_trunc(a2, y);
            z1[c] = clamp_q16(nz1);
            z2[c] = clamp_q16(nz2);
            let yc = clamp_q16(y);

            let c1 = 110000 - (c as i64) * 4096;
            let c2 = 62000;
            let my = clamp_q16(q16_trunc(c1, m1[c]) - q16_trunc(c2, m2[c]) + (yc / 4));
            m2[c] = m1[c];
            m1[c] = my;
            mix += my;
        }
        energy = (energy + mix.abs()) & mod_mask;
        hash = ((hash ^ (mix & 65535)).wrapping_mul(16777619)) & mod_mask;
    }
    println!("{} {}", energy, hash);
}
