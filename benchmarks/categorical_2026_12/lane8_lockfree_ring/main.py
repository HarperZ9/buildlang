def run_ring(n: int) -> None:
    cap = 4096
    mask = 4095
    ring = [0] * cap
    head = 0
    tail = 0
    seed = 987654321
    mod_mask = 2147483647
    pushed = 0
    popped = 0
    h = 2166136261

    for i in range(n):
        seed = (seed * 1103515245 + 12345) & mod_mask
        burst = (seed & 7) + 1
        for b in range(burst):
            next_head = (head + 1) & mask
            if next_head != tail:
                ring[head] = (seed + b * 131 + i) & mod_mask
                head = next_head
                pushed += 1
        drain = ((seed >> 4) & 7) + 1
        for _ in range(drain):
            if head != tail:
                v = ring[tail]
                tail = (tail + 1) & mask
                popped += 1
                h = ((h ^ (v & 65535)) * 16777619) & mod_mask
    while head != tail:
        v = ring[tail]
        tail = (tail + 1) & mask
        popped += 1
        h = ((h ^ (v & 65535)) * 16777619) & mod_mask
    print(f"{pushed} {popped} {h}")

run_ring(1000000)
