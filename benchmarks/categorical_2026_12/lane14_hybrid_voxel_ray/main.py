def cdiv(a: int, b: int) -> int:
    return -((-a) // b) if a < 0 else a // b

def ray_aabb(ox, oy, oz, idx, idy, idz, bx0, by0, bz0, bx1, by1, bz1):
    tx1, tx2 = cdiv((bx0 - ox) * idx, 65536), cdiv((bx1 - ox) * idx, 65536)
    ty1, ty2 = cdiv((by0 - oy) * idy, 65536), cdiv((by1 - oy) * idy, 65536)
    tz1, tz2 = cdiv((bz0 - oz) * idz, 65536), cdiv((bz1 - oz) * idz, 65536)
    t_enter = max(min(tx1, tx2), min(ty1, ty2), min(tz1, tz2))
    t_exit = min(max(tx1, tx2), max(ty1, ty2), max(tz1, tz2))
    if t_exit >= max(t_enter, 0):
        return 0 if t_enter < 0 else t_enter
    return -1

def octa_8strip(nx, ny, nz):
    l1 = abs(nx) + abs(ny) + abs(nz)
    if l1 == 0:
        return 0
    ox, oy = cdiv(nx * 65536, l1), cdiv(ny * 65536, l1)
    if nz < 0:
        sx = 65536 - abs(oy) if ox >= 0 else -(65536 - abs(oy))
        sy = 65536 - abs(ox) if oy >= 0 else -(65536 - abs(ox))
        ox, oy = sx, sy
    u = cdiv((ox + 65536) * 8, 131073)
    v = cdiv((oy + 65536) * 8, 131073)
    u = 0 if u < 0 else (7 if u > 7 else u)
    v = 0 if v < 0 else (7 if v > 7 else v)
    return v * 8 + u

def run_hybrid(rays: int) -> None:
    seed = 24681357
    mod_mask = 2147483647
    hits = 0
    h = 2166136261
    for _ in range(rays):
        seed = (seed * 1103515245 + 12345) & mod_mask
        ox = ((seed >> 16) & 65535) - 32768
        seed = (seed * 1103515245 + 12345) & mod_mask
        oy = ((seed >> 16) & 65535) - 32768
        oz = -131072
        idx = (cdiv(ox, 8) + 4096) | 1
        idy = (cdiv(oy, 8) + 4096) | 1
        idz = 65536
        t_vox = ray_aabb(ox, oy, oz, idx, idy, idz, -32768, -32768, 0, 32768, 32768, 65536)
        t_poly = ray_aabb(ox, oy, oz, idx, idy, idz, -16384, -16384, 16384, 49152, 49152, 81920)
        best = t_poly if t_vox < 0 else (t_vox if t_poly < 0 else min(t_vox, t_poly))
        oct_i = octa_8strip(ox, oy, oz)
        if best >= 0:
            hits += 1
            h = ((h ^ ((best + oct_i) & 65535)) * 16777619) & mod_mask
        else:
            h = ((h ^ oct_i) * 16777619) & mod_mask
    print(f"{hits} {h}")

run_hybrid(200000)
