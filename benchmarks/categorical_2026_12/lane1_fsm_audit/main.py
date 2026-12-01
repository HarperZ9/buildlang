def run_fsm(n: int) -> int:
    state = 0
    seq = 0
    credits = 1000
    valid_count = 0
    fault_count = 0
    h = 2166136261
    seed = 123456789
    mod_mask = 2147483647
    for _ in range(n):
        seed = (seed * 1103515245 + 12345) & mod_mask
        ev = (seed >> 16) & 7
        delta = ((seed >> 8) & 31) - 10
        next_state = state
        ok = True

        if state == 0:
            if ev == 0 or ev == 1:
                next_state = 1
            else:
                ok = False
        elif state == 1:
            if ev == 2 or ev == 3:
                next_state = 2
            elif ev == 7:
                next_state = 0
            else:
                ok = False
        elif state == 2:
            if ev == 4 or ev == 5:
                next_state = 3
            elif ev == 0:
                next_state = 1
            else:
                ok = False
        elif state == 3:
            if ev == 1 or ev == 2 or ev == 3:
                next_credits = credits + delta
                if 0 <= next_credits <= 10000:
                    credits = next_credits
                    next_state = 4
                else:
                    ok = False
            elif ev == 6:
                next_state = 5
            else:
                ok = False
        elif state == 4:
            if ev == 5 or ev == 6:
                next_state = 5
            elif ev == 0:
                next_state = 3
            else:
                ok = False
        elif state == 5:
            if ev == 7:
                next_state = 6
            elif ev == 1:
                next_state = 2
            else:
                ok = False
        elif state == 6:
            if ev == 0:
                next_state = 0
            else:
                next_state = 6
        else:
            next_state = 0

        if ok:
            state = next_state
            seq += 1
            valid_count += 1
        else:
            fault_count += 1
            if state == 7:
                state = 0
            else:
                state = (state + 1) & 7

        mix = (state * 131 + credits * 17 + (seq & 255)) & mod_mask
        h = ((h ^ mix) * 16777619) & mod_mask
    print(f"{valid_count} {fault_count} {state} {credits} {h}")
    return h


if __name__ == "__main__":
    run_fsm(4000000)
