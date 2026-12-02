def crt3_signed(r0: int, r1: int, r2: int) -> int:
    x0 = r0
    x1 = ((r1 - x0) * 43) % 257
    t2 = ((r2 - x0) * 22) % 263
    x2 = ((t2 - x1) * 44) % 263
    u = x0 + 251 * (x1 + 257 * x2)
    return u - 16965341 if u >= 8482670 else u

def run_ozaki() -> None:
    n = 48
    rounds = 12
    a = [((i * 37 + 13) % 101) - 50 for i in range(n * n)]
    b = [((i * 53 + 7) % 101) - 50 for i in range(n * n)]
    mod_mask = 2147483647
    h = 2166136261
    trace = 0
    for r in range(rounds):
        rb = r & 3
        for row in range(n):
            row_off = row * n
            for col in range(n):
                s0 = s1 = s2 = 0
                for k in range(n):
                    av = a[row_off + k] + rb
                    bv = b[k * n + col]
                    s0 = (s0 + (av % 251) * (bv % 251)) % 251
                    s1 = (s1 + (av % 257) * (bv % 257)) % 257
                    s2 = (s2 + (av % 263) * (bv % 263)) % 263
                val = crt3_signed(s0, s1, s2)
                if row == col:
                    trace += val
                h = ((h ^ (val & 65535)) * 16777619) & mod_mask
    print(f"{trace} {h}")

run_ozaki()
