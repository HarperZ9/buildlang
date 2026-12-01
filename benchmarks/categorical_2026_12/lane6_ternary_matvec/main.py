def main() -> None:
    rows = 256
    cols_packed = 64
    mod_mask = 2147483647

    weights = [0] * (rows * cols_packed)
    seed = 777888999
    for b in range(rows * cols_packed):
        packed = 0
        for k in range(4):
            seed = (seed * 1103515245 + 12345) & mod_mask
            code = (seed >> 8) % 3
            packed |= code << (k * 2)
        weights[b] = packed

    x = [((i * 37 + 13) & 511) - 256 for i in range(rows)]
    state = [0] * rows

    for step in range(400):
        for r in range(rows):
            row_off = r * cols_packed
            acc = 0
            for cb in range(cols_packed):
                p = weights[row_off + cb]
                c0 = cb << 2

                w0 = p & 3
                if w0 == 1:
                    acc += x[c0]
                elif w0 == 2:
                    acc -= x[c0]

                w1 = (p >> 2) & 3
                if w1 == 1:
                    acc += x[c0 + 1]
                elif w1 == 2:
                    acc -= x[c0 + 1]

                w2 = (p >> 4) & 3
                if w2 == 1:
                    acc += x[c0 + 2]
                elif w2 == 2:
                    acc -= x[c0 + 2]

                w3 = (p >> 6) & 3
                if w3 == 1:
                    acc += x[c0 + 3]
                elif w3 == 2:
                    acc -= x[c0 + 3]

            s_prev = state[r]
            state[r] = s_prev - (s_prev >> 3) + (acc >> 4)

        base = step * 17
        for r in range(rows):
            x[r] = ((state[r] ^ (base + r)) & 511) - 256

    checksum = 0
    for i in range(rows):
        v = -state[i] if state[i] < 0 else state[i]
        checksum = (checksum * 31 + v) & mod_mask
    print(checksum)


if __name__ == "__main__":
    main()
