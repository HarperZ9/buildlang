#[inline(always)]
fn ray_aabb(
    ox: i64, oy: i64, oz: i64, idx: i64, idy: i64, idz: i64,
    bx0: i64, by0: i64, bz0: i64, bx1: i64, by1: i64, bz1: i64
) -> i64 {
    let (tx1, tx2) = (((bx0 - ox) * idx) / 65536, ((bx1 - ox) * idx) / 65536);
    let (ty1, ty2) = (((by0 - oy) * idy) / 65536, ((by1 - oy) * idy) / 65536);
    let (tz1, tz2) = (((bz0 - oz) * idz) / 65536, ((bz1 - oz) * idz) / 65536);
    let t_enter = tx1.min(tx2).max(ty1.min(ty2).max(tz1.min(tz2)));
    let t_exit = tx1.max(tx2).min(ty1.max(ty2).min(tz1.max(tz2)));
    if t_exit >= t_enter.max(0) { t_enter.max(0) } else { -1 }
}

#[inline(always)]
fn octa_8strip(nx: i64, ny: i64, nz: i64) -> i64 {
    let l1 = nx.abs() + ny.abs() + nz.abs();
    if l1 == 0 { return 0; }
    let mut ox = (nx * 65536) / l1;
    let mut oy = (ny * 65536) / l1;
    if nz < 0 {
        let sx = if ox >= 0 { 65536 - oy.abs() } else { -(65536 - oy.abs()) };
        let sy = if oy >= 0 { 65536 - ox.abs() } else { -(65536 - ox.abs()) };
        ox = sx; oy = sy;
    }
    let u = (((ox + 65536) * 8) / 131073).clamp(0, 7);
    let v = (((oy + 65536) * 8) / 131073).clamp(0, 7);
    v * 8 + u
}

fn main() {
    let rays: i64 = 200000;
    let mut seed: i64 = 24681357;
    let mod_mask: i64 = 2147483647;
    let mut hits: i64 = 0;
    let mut hash: i64 = 2166136261;
    for _ in 0..rays {
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let ox = ((seed / 65536) & 65535) - 32768;
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let oy = ((seed / 65536) & 65535) - 32768;
        let oz: i64 = -131072;
        let idx = ((ox / 8) + 4096) | 1;
        let idy = ((oy / 8) + 4096) | 1;
        let idz: i64 = 65536;
        let t_vox = ray_aabb(ox, oy, oz, idx, idy, idz, -32768, -32768, 0, 32768, 32768, 65536);
        let t_poly = ray_aabb(ox, oy, oz, idx, idy, idz, -16384, -16384, 16384, 49152, 49152, 81920);
        let best = if t_vox < 0 { t_poly } else if t_poly < 0 { t_vox } else { t_vox.min(t_poly) };
        let oct = octa_8strip(ox, oy, oz);
        if best >= 0 {
            hits += 1;
            hash = ((hash ^ ((best + oct) & 65535)).wrapping_mul(16777619)) & mod_mask;
        } else {
            hash = ((hash ^ oct).wrapping_mul(16777619)) & mod_mask;
        }
    }
    println!("{} {}", hits, hash);
}
