#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

/* Lane 16: Deterministic Netcode Framing, 64-Slot Anti-Replay, Q16.16 BBR Pacing & XOR-RLE Delta State */
int main(void) {
    const int64_t ticks = 64;
    const int64_t pkts_per_tick = 8192;
    const int64_t entities = 4096;
    const int64_t mod_mask = 2147483647LL; /* 2^31 - 1, safe positive i64 across all 5 languages */

    int64_t *prev_state = (int64_t *)calloc((size_t)entities, sizeof(int64_t));
    int64_t *curr_state = (int64_t *)calloc((size_t)entities, sizeof(int64_t));
    int64_t *recv_state = (int64_t *)calloc((size_t)entities, sizeof(int64_t));
    int64_t *delta_stream = (int64_t *)malloc((size_t)(entities * 2 + 16) * sizeof(int64_t));

    int64_t highest_seq = 0;
    int64_t replay_window = 0; /* 62-bit positive bitmask in i64 */
    int64_t srtt_q16 = 16LL * 65536LL;
    int64_t rttvar_q16 = 4LL * 65536LL;
    int64_t min_rtt_q16 = 999999LL * 65536LL;

    int64_t accepted_pkts = 0;
    int64_t rejected_replays = 0;
    int64_t total_wire_bytes = 0;
    int64_t total_delta_words = 0;
    int64_t state_witness = 1469598103LL;
    int64_t seed = 13374242LL;

    for (int64_t t = 0; t < ticks; ++t) {
        int64_t base_seq = t * pkts_per_tick;
        for (int64_t p = 0; p < pkts_per_tick; ++p) {
            seed = (seed * 1103515245LL + 12345LL) & mod_mask;
            int64_t seq = base_seq + p + 1;
            if ((p & 31) == 15 && seq > 12) {
                seq = seq - 12;
            } else if ((p & 63) == 31 && p + 2 < pkts_per_tick) {
                seq = seq + 1;
            }

            int accept = 0;
            if (seq > highest_seq) {
                int64_t shift = seq - highest_seq;
                if (shift >= 62) {
                    replay_window = 1LL;
                } else {
                    replay_window = ((replay_window << shift) | 1LL) & ((1LL << 62) - 1LL);
                }
                highest_seq = seq;
                accept = 1;
            } else {
                int64_t diff = highest_seq - seq;
                if (diff < 62) {
                    int64_t bit = 1LL << diff;
                    if ((replay_window & bit) == 0) {
                        replay_window = replay_window | bit;
                        accept = 1;
                    }
                }
            }

            if (!accept) {
                rejected_replays += 1;
                continue;
            }
            accepted_pkts += 1;

            int64_t raw_delta = (seed & 65535LL) - 32768LL;
            int64_t zz = (raw_delta >= 0) ? (raw_delta * 2LL) : ((-raw_delta) * 2LL - 1LL);
            int64_t seq_vlen = (seq < 64) ? 1 : ((seq < 16384) ? 2 : ((seq < 1073741824LL) ? 4 : 8));
            int64_t pay_vlen = (zz < 64) ? 1 : ((zz < 16384) ? 2 : 4);
            int64_t tag = (((2166136261LL ^ seq) * 16777619LL) ^ zz) & mod_mask;
            total_wire_bytes += 2 + seq_vlen + pay_vlen + 4 + (tag & 1LL);

            if ((accepted_pkts & 63) == 0) {
                int64_t sample_q16 = (10LL + (seed & 15LL)) * 65536LL;
                if (sample_q16 < min_rtt_q16) min_rtt_q16 = sample_q16;
                int64_t err = sample_q16 - srtt_q16;
                int64_t abs_err = (err < 0) ? -err : err;
                srtt_q16 = srtt_q16 + (err / 8LL);
                rttvar_q16 = rttvar_q16 + ((abs_err - rttvar_q16) / 4LL);
            }
        }

        for (int64_t e = 0; e < entities; ++e) {
            if (((e + t) & 7) == 0) {
                seed = (seed * 1103515245LL + 12345LL) & mod_mask;
                curr_state[e] = (prev_state[e] + (seed & 1023LL) + 1LL) & mod_mask;
            } else {
                curr_state[e] = prev_state[e];
            }
        }

        int64_t dlen = 0;
        int64_t zrun = 0;
        for (int64_t e = 0; e < entities; ++e) {
            int64_t xdiff = curr_state[e] ^ prev_state[e];
            if (xdiff == 0) {
                zrun += 1;
            } else {
                if (zrun > 0) {
                    delta_stream[dlen++] = -zrun;
                    zrun = 0;
                }
                delta_stream[dlen++] = xdiff;
            }
        }
        if (zrun > 0) {
            delta_stream[dlen++] = -zrun;
        }
        total_delta_words += dlen;

        int64_t cursor = 0;
        for (int64_t di = 0; di < dlen; ++di) {
            int64_t tok = delta_stream[di];
            if (tok < 0) {
                cursor += (-tok);
            } else {
                recv_state[cursor] = recv_state[cursor] ^ tok;
                cursor += 1;
            }
        }

        for (int64_t e = 0; e < entities; ++e) {
            if (recv_state[e] != curr_state[e]) {
                printf("DESYNC\n");
                return 1;
            }
            prev_state[e] = curr_state[e];
            state_witness = ((state_witness ^ curr_state[e]) * 16777619LL) & mod_mask;
        }
    }

    int64_t cwnd_kb = ((min_rtt_q16 + rttvar_q16) * 125LL) / 65536LL;
    printf("%lld %lld %lld %lld %lld %lld\n",
           (long long)accepted_pkts,
           (long long)rejected_replays,
           (long long)total_wire_bytes,
           (long long)total_delta_words,
           (long long)cwnd_kb,
           (long long)state_witness);

    free(prev_state);
    free(curr_state);
    free(recv_state);
    free(delta_stream);
    return 0;
}
