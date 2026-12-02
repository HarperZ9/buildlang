def cdiv(a: int, b: int) -> int:
    return -((-a) // b) if a < 0 else a // b

def run_physics() -> None:
    n = 256
    steps = 2000
    q = [((i * 512) % 65536) - 32768 for i in range(n)]
    p = [((i * 256) % 32768) - 16384 for i in range(n)]
    u = [0] * n
    rhs = [(i & 15) * 64 for i in range(n)]
    k_q16, dt_q16, half_dt = 65536, 4096, 2048

    for _ in range(steps):
        for i in range(n):
            q0, p0 = q[i], p[i]
            p_half = p0 + cdiv(-cdiv(k_q16 * q0, 65536) * half_dt, 65536)
            q1 = q0 + cdiv(p_half * dt_q16, 65536)
            p1 = p_half + cdiv(-cdiv(k_q16 * q1, 65536) * half_dt, 65536)
            q[i] = q1
            p[i] = p1
    for _ in range(64):
        for color in range(2):
            for i in range(1 + color, n - 1, 2):
                u[i] = cdiv(u[i - 1] + u[i + 1] + rhs[i], 2)
    length = 1
    while length < n:
        step = length * 2
        for i in range(0, n, step):
            for j in range(length):
                a, b = q[i + j], q[i + j + length]
                q[i + j] = cdiv(a + b, 2)
                q[i + j + length] = cdiv(a - b, 2)
        length = step
    mod_mask = 2147483647
    h = 2166136261
    for i in range(n):
        mix = (q[i] + p[i] + u[i]) & 65535
        h = ((h ^ mix) * 16777619) & mod_mask
    print(f"{q[0]} {u[128]} {h}")

run_physics()
