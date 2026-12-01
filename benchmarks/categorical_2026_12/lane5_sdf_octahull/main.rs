#[inline]
fn iabs(x: i64) -> i64 { if x < 0 { -x } else { x } }
#[inline]
fn imax(a: i64, b: i64) -> i64 { if a > b { a } else { b } }
#[inline]
fn imin(a: i64, b: i64) -> i64 { if a < b { a } else { b } }

fn isqrt_i64(n: i64) -> i64 {
    if n <= 0 { return 0; }
    let mut g: i64 = 65536;
    if n > 4294967296 { g = 131072; }
    else if n < 1048576 { g = 1024; }
    for _ in 0..8 {
        g = (g + n / g) / 2;
    }
    g
}

fn vec3_len_q16(x: i64, y: i64, z: i64) -> i64 {
    let sx = x / 256;
    let sy = y / 256;
    let sz = z / 256;
    let sq = sx * sx + sy * sy + sz * sz;
    isqrt_i64(sq * 65536)
}

fn sdf_csg_q16(x: i64, y: i64, z: i64) -> i64 {
    let d_sphere = vec3_len_q16(x, y, z) - 81920;
    let qx = iabs(x) - 58982;
    let qy = iabs(y) - 58982;
    let qz = iabs(z) - 58982;
    let ox = imax(qx, 0);
    let oy = imax(qy, 0);
    let oz = imax(qz, 0);
    let out_d = vec3_len_q16(ox, oy, oz);
    let in_d = imin(imax(qx, imax(qy, qz)), 0);
    let d_box = out_d + in_d;

    let k: i64 = 16384;
    let diff = iabs(d_sphere - d_box);
    let h = imax(k - diff, 0);
    let smin = imin(d_sphere, d_box) - (h * h) / (4 * k);

    let d_cyl = vec3_len_q16(x, 0, z) - 29491;
    imax(smin, -d_cyl)
}

fn main() {
    let mut seed: i64 = 555123456;
    let mod_mask: i64 = 2147483647;
    let hull_limit: i64 = 147456;
    let slab_limit: i64 = 114688;
    let mut culled: i64 = 0;
    let mut hits: i64 = 0;
    let mut checksum: i64 = 0;

    for _ in 0..500000 {
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let x = ((seed / 256) % 327680) - 163840;
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let y = ((seed / 256) % 327680) - 163840;
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let z = ((seed / 256) % 327680) - 163840;

        let ax = iabs(x);
        let ay = iabs(y);
        let az = iabs(z);
        if (ax + ay + az) > hull_limit || ax > slab_limit || ay > slab_limit || az > slab_limit {
            culled += 1;
        } else {
            let d = sdf_csg_q16(x, y, z);
            if d <= 0 { hits += 1; }
            checksum = (checksum + iabs(d)) & mod_mask;
        }
    }
    println!("{} {} {}", culled, hits, checksum);
}
