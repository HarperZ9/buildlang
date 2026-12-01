#include <stdio.h>
#include <stdint.h>

static int64_t run_fsm(int64_t n) {
    int64_t state = 0;
    int64_t seq = 0;
    int64_t credits = 1000;
    int64_t valid_count = 0;
    int64_t fault_count = 0;
    int64_t hash = 2166136261LL;
    int64_t seed = 123456789LL;
    const int64_t mod_mask = 2147483647LL;
    for (int64_t i = 0; i < n; i++) {
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t ev = (seed / 65536LL) & 7LL;
        int64_t delta = ((seed / 256LL) & 31LL) - 10LL;
        int64_t next_state = state;
        int ok = 1;

        if (state == 0) {
            if (ev == 0 || ev == 1) next_state = 1; else ok = 0;
        } else if (state == 1) {
            if (ev == 2 || ev == 3) next_state = 2;
            else if (ev == 7) next_state = 0;
            else ok = 0;
        } else if (state == 2) {
            if (ev == 4 || ev == 5) next_state = 3;
            else if (ev == 0) next_state = 1;
            else ok = 0;
        } else if (state == 3) {
            if (ev == 1 || ev == 2 || ev == 3) {
                int64_t next_credits = credits + delta;
                if (next_credits >= 0 && next_credits <= 10000) {
                    credits = next_credits;
                    next_state = 4;
                } else {
                    ok = 0;
                }
            } else if (ev == 6) {
                next_state = 5;
            } else {
                ok = 0;
            }
        } else if (state == 4) {
            if (ev == 5 || ev == 6) next_state = 5;
            else if (ev == 0) next_state = 3;
            else ok = 0;
        } else if (state == 5) {
            if (ev == 7) next_state = 6;
            else if (ev == 1) next_state = 2;
            else ok = 0;
        } else if (state == 6) {
            if (ev == 0) next_state = 0;
            else next_state = 6;
        } else {
            next_state = 0;
        }

        if (ok) {
            state = next_state;
            seq = seq + 1;
            valid_count = valid_count + 1;
        } else {
            fault_count = fault_count + 1;
            if (state == 7) {
                state = 0;
            } else {
                state = (state + 1) & 7LL;
            }
        }

        int64_t mix = (state * 131LL + credits * 17LL + (seq & 255LL)) & mod_mask;
        hash = ((hash ^ mix) * 16777619LL) & mod_mask;
    }
    printf("%lld %lld %lld %lld %lld\n",
           (long long)valid_count, (long long)fault_count,
           (long long)state, (long long)credits, (long long)hash);
    return hash;
}

int main(void) {
    (void)run_fsm(4000000LL);
    return 0;
}
