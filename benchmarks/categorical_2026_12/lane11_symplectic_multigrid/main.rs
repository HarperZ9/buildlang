#[inline(always)]
fn q16_mul(a: i64, b: i64) -> i64 { (a * b) / 65536 }

fn main() {
    let n: usize = 256;
    let steps: usize = 2000;
    let mut q = [0i64; 256];
    let mut p = [0i64; 256];
    let mut u = [0i64; 256];
    let mut rhs = [0i64; 256];
    for i in 0..n {
        q[i] = (((i as i64) * 512) % 65536) - 32768;
        p[i] = (((i as i64) * 256) % 32768) - 16384;
        rhs[i] = ((i as i64) & 15) * 64;
    }
    let (k_q16, dt_q16, half_dt) = (65536i64, 4096i64, 2048i64);
    for _ in 0..steps {
        for i in 0..n {
            let (q0, p0) = (q[i], p[i]);
            let p_half = p0 + q16_mul(-q16_mul(k_q16, q0), half_dt);
            let q1 = q0 + q16_mul(p_half, dt_q16);
            let p1 = p_half + q16_mul(-q16_mul(k_q16, q1), half_dt);
            q[i] = q1;
            p[i] = p1;
        }
    }
    for _ in 0..64 {
        for color in 0..2 {
            let mut i = 1 + color;
            while i < n - 1 {
                u[i] = (u[i - 1] + u[i + 1] + rhs[i]) / 2;
                i += 2;
            }
        }
    }
    let mut len = 1;
    while len < n {
        let step = len * 2;
        let mut i = 0;
        while i < n {
            for j in 0..len {
                let (a, b) = (q[i + j], q[i + j + len]);
                q[i + j] = (a + b) / 2;
                q[i + j + len] = (a - b) / 2;
            }
            i += step;
        }
        len = step;
    }
    let mod_mask: i64 = 2147483647;
    let mut hash: i64 = 2166136261;
    for i in 0..n {
        let mix = (q[i] + p[i] + u[i]) & 65535;
        hash = ((hash ^ mix).wrapping_mul(16777619)) & mod_mask;
    }
    println!("{} {} {}", q[0], u[128], hash);
}
