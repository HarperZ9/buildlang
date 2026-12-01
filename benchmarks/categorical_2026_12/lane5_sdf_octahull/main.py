def isqrt_i64(n: int) -> int:
    if n <= 0:
        return 0
    if n > 4294967296:
        g = 131072
    elif n < 1048576:
        g = 1024
    else:
        g = 65536
    for _ in range(8):
        g = (g + n // g) >> 1
    return g


def vec3_len_q16(x: int, y: int, z: int) -> int:
    sx = int(x / 256)
    sy = int(y / 256)
    sz = int(z / 256)
    sq = sx * sx + sy * sy + sz * sz
    return isqrt_i64(sq << 16)


def sdf_csg_q16(x: int, y: int, z: int) -> int:
    d_sphere = vec3_len_q16(x, y, z) - 81920
    qx = abs(x) - 58982
    qy = abs(y) - 58982
    qz = abs(z) - 58982
    ox = qx if qx > 0 else 0
    oy = qy if qy > 0 else 0
    oz = qz if qz > 0 else 0
    out_d = vec3_len_q16(ox, oy, oz)
    m_yz = qy if qy > qz else qz
    m_xyz = qx if qx > m_yz else m_yz
    in_d = m_xyz if m_xyz < 0 else 0
    d_box = out_d + in_d

    k = 16384
    diff = abs(d_sphere - d_box)
    h = (k - diff) if (k - diff) > 0 else 0
    base = d_sphere if d_sphere < d_box else d_box
    smin = base - (h * h) // (4 * k)

    d_cyl = vec3_len_q16(x, 0, z) - 29491
    neg_cyl = -d_cyl
    return smin if smin > neg_cyl else neg_cyl


def main() -> None:
    seed = 555123456
    mod_mask = 2147483647
    hull_limit = 147456
    slab_limit = 114688
    culled = 0
    hits = 0
    checksum = 0

    for _ in range(500000):
        seed = (seed * 1103515245 + 12345) & mod_mask
        x = ((seed >> 8) % 327680) - 163840
        seed = (seed * 1103515245 + 12345) & mod_mask
        y = ((seed >> 8) % 327680) - 163840
        seed = (seed * 1103515245 + 12345) & mod_mask
        z = ((seed >> 8) % 327680) - 163840

        ax = abs(x)
        ay = abs(y)
        az = abs(z)
        if (ax + ay + az) > hull_limit or ax > slab_limit or ay > slab_limit or az > slab_limit:
            culled += 1
        else:
            d = sdf_csg_q16(x, y, z)
            if d <= 0:
                hits += 1
            checksum = (checksum + abs(d)) & mod_mask
    print(f"{culled} {hits} {checksum}")


if __name__ == "__main__":
    main()
