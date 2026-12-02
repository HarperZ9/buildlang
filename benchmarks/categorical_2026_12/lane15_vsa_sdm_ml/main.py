def popcnt31(x_in: int) -> int:
    x = x_in & 2147483647
    x = x - ((x >> 1) & 1431655765)
    x = (x & 858993459) + ((x >> 2) & 858993459)
    x = (x + (x >> 4)) & 252645135
    x = x + (x >> 8)
    x = x + (x >> 16)
    return x & 63

def run_vsa_sdm() -> None:
    n_q, n_rows, words, radius = 256, 256, 16, 248
    mod_mask = 2147483647
    seed = 31415926
    addrs = [0] * (n_rows * words)
    for i in range(n_rows * words):
        seed = (seed * 1103515245 + 12345) & mod_mask
        addrs[i] = seed
    queries = [0] * (n_q * words)
    for i in range(n_q * words):
        seed = (seed * 1103515245 + 12345) & mod_mask
        queries[i] = seed

    total_active = 0
    total_dist = 0
    h = 2166136261
    for q in range(n_q):
        q_off = q * words
        for r in range(n_rows):
            r_off = r * words
            d = 0
            for w in range(words):
                d += popcnt31(queries[q_off + w] ^ addrs[r_off + w])
            total_dist += d
            if d <= radius:
                total_active += 1
                h = ((h ^ d) * 16777619) & mod_mask
    print(f"{total_active} {total_dist} {h}")

run_vsa_sdm()
