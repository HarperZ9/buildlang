def exp2_q16(x: int) -> int:
    k = x >> 16
    f = x - (k << 16)
    t4 = 630
    t3 = 3638 + ((t4 * f) >> 16)
    t2 = 15743 + ((t3 * f) >> 16)
    t1 = 45426 + ((t2 * f) >> 16)
    res = 65536 + ((t1 * f) >> 16)
    return res << k


def sin_q16(angle: int) -> int:
    a = angle % 411775
    neg = False
    if a >= 205887:
        a -= 205887
        neg = True
    if a > 102944:
        a = 205887 - a
    a2 = (a * a) >> 16
    a3 = (a2 * a) >> 16
    a5 = (a3 * a2) >> 16
    val = a - a3 // 6 + a5 // 120
    return -val if neg else val


def atan_unit_q16(r: int) -> int:
    r2 = (r * r) >> 16
    r4 = (r2 * r2) >> 16
    r6 = (r4 * r2) >> 16
    poly = 65527 - ((21646 * r2) >> 16) + ((11806 * r4) >> 16) - ((5579 * r6) >> 16)
    return (r * poly) >> 16


def atan2_q16(y: int, x: int) -> int:
    if x == 0 and y == 0:
        return 0
    ax = -x if x < 0 else x
    ay = -y if y < 0 else y
    if ax >= ay:
        r = (ay << 16) // ax
        base = atan_unit_q16(r)
    else:
        r = (ax << 16) // ay
        base = 102944 - atan_unit_q16(r)
    ang = (205887 - base) if x < 0 else base
    return -ang if y < 0 else ang


def rsqrt_q16(x: int) -> int:
    target = x << 16
    if x > 262144:
        g = 131072
    elif x < 16384:
        g = 32768
    else:
        g = 65536
    for _ in range(6):
        g = (g + target // g) >> 1
    if g <= 0:
        return 65536
    return 4294967296 // g


def main() -> None:
    seed = 987654321
    mod_mask = 2147483647
    acc_exp = 0
    acc_sin = 0
    acc_at2 = 0
    acc_rsq = 0
    for _ in range(500000):
        seed = (seed * 1103515245 + 12345) & mod_mask
        x_exp = seed & 262143
        seed = (seed * 1103515245 + 12345) & mod_mask
        x_ang = seed % 411775
        ax = ((seed >> 8) & 65535) - 32768
        ay = ((seed >> 16) & 65535) - 32768
        x_rsq = (seed & 524287) + 4096

        acc_exp = (acc_exp + exp2_q16(x_exp)) & mod_mask
        acc_sin = (acc_sin + sin_q16(x_ang)) & mod_mask
        acc_at2 = (acc_at2 + atan2_q16(ay, ax)) & mod_mask
        acc_rsq = (acc_rsq + rsqrt_q16(x_rsq)) & mod_mask
    print(f"{acc_exp} {acc_sin} {acc_at2} {acc_rsq}")


if __name__ == "__main__":
    main()
