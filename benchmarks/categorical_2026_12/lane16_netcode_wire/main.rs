fn main() {
    let ticks: i64 = 64;
    let pkts_per_tick: i64 = 8192;
    let entities: usize = 4096;
    let mod_mask: i64 = 2147483647;
    let win_mask: i64 = (1i64 << 62) - 1;

    let mut prev_state = vec![0i64; entities];
    let mut curr_state = vec![0i64; entities];
    let mut recv_state = vec![0i64; entities];
    let mut delta_stream = vec![0i64; entities * 2 + 16];

    let mut highest_seq: i64 = 0;
    let mut replay_window: i64 = 0;
    let mut srtt_q16: i64 = 16 * 65536;
    let mut rttvar_q16: i64 = 4 * 65536;
    let mut min_rtt_q16: i64 = 999999 * 65536;

    let mut accepted_pkts: i64 = 0;
    let mut rejected_replays: i64 = 0;
    let mut total_wire_bytes: i64 = 0;
    let mut total_delta_words: i64 = 0;
    let mut state_witness: i64 = 1469598103;
    let mut seed: i64 = 13374242;

    for t in 0..ticks {
        let base_seq = t * pkts_per_tick;
        for p in 0..pkts_per_tick {
            seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
            let mut seq = base_seq + p + 1;
            if (p & 31) == 15 && seq > 12 {
                seq -= 12;
            } else if (p & 63) == 31 && p + 2 < pkts_per_tick {
                seq += 1;
            }

            let mut accept = false;
            if seq > highest_seq {
                let shift = seq - highest_seq;
                if shift >= 62 {
                    replay_window = 1;
                } else {
                    replay_window = ((replay_window << shift) | 1) & win_mask;
                }
                highest_seq = seq;
                accept = true;
            } else {
                let diff = highest_seq - seq;
                if diff < 62 {
                    let bit = 1i64 << diff;
                    if (replay_window & bit) == 0 {
                        replay_window |= bit;
                        accept = true;
                    }
                }
            }

            if !accept {
                rejected_replays += 1;
                continue;
            }
            accepted_pkts += 1;

            let raw_delta = (seed & 65535) - 32768;
            let zz = if raw_delta >= 0 { raw_delta * 2 } else { (-raw_delta) * 2 - 1 };
            let seq_vlen = if seq < 64 { 1 } else if seq < 16384 { 2 } else if seq < 1073741824 { 4 } else { 8 };
            let pay_vlen = if zz < 64 { 1 } else if zz < 16384 { 2 } else { 4 };
            let tag = (((2166136261i64 ^ seq).wrapping_mul(16777619)) ^ zz) & mod_mask;
            total_wire_bytes += 2 + seq_vlen + pay_vlen + 4 + (tag & 1);

            if (accepted_pkts & 63) == 0 {
                let sample_q16 = (10 + (seed & 15)) * 65536;
                if sample_q16 < min_rtt_q16 {
                    min_rtt_q16 = sample_q16;
                }
                let err = sample_q16 - srtt_q16;
                let abs_err = if err < 0 { -err } else { err };
                srtt_q16 += err / 8;
                rttvar_q16 += (abs_err - rttvar_q16) / 4;
            }
        }

        for e in 0..entities {
            if (((e as i64) + t) & 7) == 0 {
                seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
                curr_state[e] = (prev_state[e] + (seed & 1023) + 1) & mod_mask;
            } else {
                curr_state[e] = prev_state[e];
            }
        }

        let mut dlen = 0usize;
        let mut zrun = 0i64;
        for e in 0..entities {
            let xdiff = curr_state[e] ^ prev_state[e];
            if xdiff == 0 {
                zrun += 1;
            } else {
                if zrun > 0 {
                    delta_stream[dlen] = -zrun;
                    dlen += 1;
                    zrun = 0;
                }
                delta_stream[dlen] = xdiff;
                dlen += 1;
            }
        }
        if zrun > 0 {
            delta_stream[dlen] = -zrun;
            dlen += 1;
        }
        total_delta_words += dlen as i64;

        let mut cursor = 0usize;
        for &tok in &delta_stream[..dlen] {
            if tok < 0 {
                cursor += (-tok) as usize;
            } else {
                recv_state[cursor] ^= tok;
                cursor += 1;
            }
        }

        for e in 0..entities {
            assert_eq!(recv_state[e], curr_state[e]);
            prev_state[e] = curr_state[e];
            state_witness = ((state_witness ^ curr_state[e]).wrapping_mul(16777619)) & mod_mask;
        }
    }

    let cwnd_kb = ((min_rtt_q16 + rttvar_q16) * 125) / 65536;
    println!("{accepted_pkts} {rejected_replays} {total_wire_bytes} {total_delta_words} {cwnd_kb} {state_witness}");
}
