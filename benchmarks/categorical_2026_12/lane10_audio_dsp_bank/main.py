def cdiv(a: int, b: int) -> int:
    return -((-a) // b) if a < 0 else a // b

def clamp_q16(x: int) -> int:
    if x > 131072:
        return 131072
    if x < -131072:
        return -131072
    return x

def run_dsp(samples: int) -> None:
    z1 = [0] * 8
    z2 = [0] * 8
    m1 = [0] * 8
    m2 = [0] * 8
    b0, b1, b2, a1, a2 = 16384, 32768, 16384, -45875, 19660
    mod_mask = 2147483647
    seed = 424242
    energy = 0
    h = 2166136261

    for _ in range(samples):
        seed = (seed * 1103515245 + 12345) & mod_mask
        x_in = ((seed >> 16) & 32767) - 16384
        mix = 0
        for c in range(8):
            y = cdiv(b0 * x_in, 65536) + z1[c]
            nz1 = cdiv(b1 * x_in, 65536) - cdiv(a1 * y, 65536) + z2[c]
            nz2 = cdiv(b2 * x_in, 65536) - cdiv(a2 * y, 65536)
            z1[c] = clamp_q16(nz1)
            z2[c] = clamp_q16(nz2)
            yc = clamp_q16(y)

            c1 = 110000 - c * 4096
            c2 = 62000
            my = clamp_q16(cdiv(c1 * m1[c], 65536) - cdiv(c2 * m2[c], 65536) + cdiv(yc, 4))
            m2[c] = m1[c]
            m1[c] = my
            mix += my
        energy = (energy + (mix if mix >= 0 else -mix)) & mod_mask
        h = ((h ^ (mix & 65535)) * 16777619) & mod_mask
    print(f"{energy} {h}")

run_dsp(48000)
