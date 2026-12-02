def run_lz4(rounds: int, blen: int) -> None:
    buf = [0] * blen
    mod_mask = 2147483647
    total_matched = 0
    total_hash = 2166136261
    magic_hits = 0

    for r in range(rounds):
        seed = 13579 + r * 97
        for i in range(blen):
            if (i & 63) < 48:
                buf[i] = ((i & 15) + r) & 255
            else:
                seed = (seed * 1103515245 + 12345) & mod_mask
                buf[i] = (seed >> 16) & 255
        if (r & 1) == 0:
            buf[0] = 123
            buf[1] = 34
        else:
            buf[0] = 77
            buf[1] = 90
        if (buf[0] == 77 and buf[1] == 90) or buf[0] == 123:
            magic_hits += 1

        ht = [-1] * 4096
        pos = 0
        while pos + 4 <= blen:
            seq = buf[pos] + (buf[pos + 1] << 8) + (buf[pos + 2] << 16) + ((buf[pos + 3] & 127) << 24)
            h = (((seq * 22468225) & mod_mask) >> 19) & 4095
            prev = ht[h]
            ht[h] = pos
            if (
                prev >= 0
                and (pos - prev) < 65535
                and buf[prev] == buf[pos]
                and buf[prev + 1] == buf[pos + 1]
                and buf[prev + 2] == buf[pos + 2]
                and buf[prev + 3] == buf[pos + 3]
            ):
                mlen = 4
                while pos + mlen < blen and buf[prev + mlen] == buf[pos + mlen] and mlen < 64:
                    mlen += 1
                total_matched += mlen
                pos += mlen
            else:
                pos += 1
        hsum = 2166136261
        for i in range(blen):
            hsum = ((hsum ^ buf[i]) * 16777619) & mod_mask
        total_hash = ((total_hash ^ hsum) * 16777619) & mod_mask
    print(f"{total_matched} {magic_hits} {total_hash}")

run_lz4(32, 16384)
