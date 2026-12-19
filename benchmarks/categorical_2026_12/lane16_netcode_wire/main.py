def run():
    ticks = 64
    pkts_per_tick = 8192
    entities = 4096
    mod_mask = 2147483647

    prev_state = [0] * entities
    curr_state = [0] * entities
    recv_state = [0] * entities
    delta_stream = [0] * (entities * 2 + 16)

    highest_seq = 0
    replay_window = 0
    window_mask = (1 << 62) - 1
    srtt_q16 = 16 * 65536
    rttvar_q16 = 4 * 65536
    min_rtt_q16 = 999999 * 65536

    accepted_pkts = 0
    rejected_replays = 0
    total_wire_bytes = 0
    total_delta_words = 0
    state_witness = 1469598103
    seed = 13374242

    def c_div(a, b):
        return -((-a) // b) if a < 0 else (a // b)

    for t in range(ticks):
        base_seq = t * pkts_per_tick
        for p in range(pkts_per_tick):
            seed = (seed * 1103515245 + 12345) & mod_mask
            seq = base_seq + p + 1
            if (p & 31) == 15 and seq > 12:
                seq = seq - 12
            elif (p & 63) == 31 and p + 2 < pkts_per_tick:
                seq = seq + 1

            accept = False
            if seq > highest_seq:
                shift = seq - highest_seq
                if shift >= 62:
                    replay_window = 1
                else:
                    replay_window = ((replay_window << shift) | 1) & window_mask
                highest_seq = seq
                accept = True
            else:
                diff = highest_seq - seq
                if diff < 62:
                    bit = 1 << diff
                    if (replay_window & bit) == 0:
                        replay_window = replay_window | bit
                        accept = True

            if not accept:
                rejected_replays += 1
                continue
            accepted_pkts += 1

            raw_delta = (seed & 65535) - 32768
            zz = (raw_delta * 2) if raw_delta >= 0 else ((-raw_delta) * 2 - 1)
            seq_vlen = 1 if seq < 64 else (2 if seq < 16384 else (4 if seq < 1073741824 else 8))
            pay_vlen = 1 if zz < 64 else (2 if zz < 16384 else 4)
            tag = (((2166136261 ^ seq) * 16777619) ^ zz) & mod_mask
            total_wire_bytes += 2 + seq_vlen + pay_vlen + 4 + (tag & 1)

            if (accepted_pkts & 63) == 0:
                sample_q16 = (10 + (seed & 15)) * 65536
                if sample_q16 < min_rtt_q16:
                    min_rtt_q16 = sample_q16
                err = sample_q16 - srtt_q16
                abs_err = -err if err < 0 else err
                srtt_q16 = srtt_q16 + c_div(err, 8)
                rttvar_q16 = rttvar_q16 + c_div(abs_err - rttvar_q16, 4)

        for e in range(entities):
            if ((e + t) & 7) == 0:
                seed = (seed * 1103515245 + 12345) & mod_mask
                curr_state[e] = (prev_state[e] + (seed & 1023) + 1) & mod_mask
            else:
                curr_state[e] = prev_state[e]

        dlen = 0
        zrun = 0
        for e in range(entities):
            xdiff = curr_state[e] ^ prev_state[e]
            if xdiff == 0:
                zrun += 1
            else:
                if zrun > 0:
                    delta_stream[dlen] = -zrun
                    dlen += 1
                    zrun = 0
                delta_stream[dlen] = xdiff
                dlen += 1
        if zrun > 0:
            delta_stream[dlen] = -zrun
            dlen += 1
        total_delta_words += dlen

        cursor = 0
        for di in range(dlen):
            tok = delta_stream[di]
            if tok < 0:
                cursor += -tok
            else:
                recv_state[cursor] ^= tok
                cursor += 1

        for e in range(entities):
            assert recv_state[e] == curr_state[e]
            prev_state[e] = curr_state[e]
            state_witness = ((state_witness ^ curr_state[e]) * 16777619) & mod_mask

    cwnd_kb = ((min_rtt_q16 + rttvar_q16) * 125) // 65536
    print(f"{accepted_pkts} {rejected_replays} {total_wire_bytes} {total_delta_words} {cwnd_kb} {state_witness}")


if __name__ == "__main__":
    run()
