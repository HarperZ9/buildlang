def run_tropical() -> None:
    n = 128
    inf = 1000000000
    dist = [0] * (n * n)
    seed = 777777
    mod_mask = 2147483647
    for i in range(n):
        for j in range(n):
            if i != j:
                seed = (seed * 1103515245 + 12345) & mod_mask
                dist[i * n + j] = inf if (seed & 3) == 0 else (((seed >> 16) & 1023) + 1)
    for k in range(n):
        k_off = k * n
        for i in range(n):
            i_off = i * n
            dik = dist[i_off + k]
            for j in range(n):
                cand = dik + dist[k_off + j]
                if cand < dist[i_off + j]:
                    dist[i_off + j] = cand
    total = 0
    h = 2166136261
    for d in dist:
        total += d
        h = ((h ^ (d & 65535)) * 16777619) & mod_mask
    print(f"{total} {h}")

run_tropical()
