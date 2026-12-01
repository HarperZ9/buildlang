def bit_reverse_permute(a: list[int]) -> None:
    j = 0
    for i in range(1, 256):
        bit = 128
        while j & bit:
            j ^= bit
            bit >>= 1
        j ^= bit
        if i < j:
            a[i], a[j] = a[j], a[i]


def ntt_256(a: list[int], roots: list[int]) -> None:
    q = 3329
    bit_reverse_permute(a)
    length = 2
    while length <= 256:
        half = length >> 1
        step = 256 // length
        for start in range(0, 256, length):
            for k in range(half):
                u = a[start + k]
                w = roots[k * step]
                v = (a[start + k + half] * w) % q
                t0 = u + v
                if t0 >= q:
                    t0 -= q
                t1 = u - v
                if t1 < 0:
                    t1 += q
                a[start + k] = t0
                a[start + k + half] = t1
        length <<= 1


def intt_256(a: list[int], inv_roots: list[int]) -> None:
    q = 3329
    n_inv = 3316
    bit_reverse_permute(a)
    length = 2
    while length <= 256:
        half = length >> 1
        step = 256 // length
        for start in range(0, 256, length):
            for k in range(half):
                u = a[start + k]
                w = inv_roots[k * step]
                v = (a[start + k + half] * w) % q
                t0 = u + v
                if t0 >= q:
                    t0 -= q
                t1 = u - v
                if t1 < 0:
                    t1 += q
                a[start + k] = t0
                a[start + k + half] = t1
        length <<= 1
    for i in range(256):
        a[i] = (a[i] * n_inv) % q


def main() -> None:
    q = 3329
    omega = 17
    omega_inv = 1175
    mod_mask = 2147483647

    roots = [0] * 256
    inv_roots = [0] * 256
    pw = 1
    piw = 1
    for i in range(256):
        roots[i] = pw
        inv_roots[i] = piw
        pw = (pw * omega) % q
        piw = (piw * omega_inv) % q

    orig = [0] * 256
    poly = [0] * 256
    seed = 135792468
    verified = 0
    checksum = 0
    for _ in range(2000):
        for i in range(256):
            seed = (seed * 1103515245 + 12345) & mod_mask
            c = (seed >> 8) % q
            orig[i] = c
            poly[i] = c
        ntt_256(poly, roots)
        checksum = (checksum * 31 + poly[0] + poly[127] * 7 + poly[255] * 13) & mod_mask
        intt_256(poly, inv_roots)

        ok = True
        for i in range(256):
            if poly[i] != orig[i]:
                ok = False
                break
        if ok:
            verified += 1
    print(f"{verified} {checksum}")


if __name__ == "__main__":
    main()
