fn run_fsm(n: i64) -> i64 {
    let mut state: i64 = 0;
    let mut seq: i64 = 0;
    let mut credits: i64 = 1000;
    let mut valid_count: i64 = 0;
    let mut fault_count: i64 = 0;
    let mut hash: i64 = 2166136261;
    let mut seed: i64 = 123456789;
    let mod_mask: i64 = 2147483647;
    let mut i: i64 = 0;
    while i < n {
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let ev = (seed / 65536) & 7;
        let delta = ((seed / 256) & 31) - 10;
        let mut next_state = state;
        let mut ok = true;

        if state == 0 {
            if ev == 0 || ev == 1 { next_state = 1; } else { ok = false; }
        } else if state == 1 {
            if ev == 2 || ev == 3 { next_state = 2; }
            else if ev == 7 { next_state = 0; }
            else { ok = false; }
        } else if state == 2 {
            if ev == 4 || ev == 5 { next_state = 3; }
            else if ev == 0 { next_state = 1; }
            else { ok = false; }
        } else if state == 3 {
            if ev == 1 || ev == 2 || ev == 3 {
                let next_credits = credits + delta;
                if next_credits >= 0 && next_credits <= 10000 {
                    credits = next_credits;
                    next_state = 4;
                } else {
                    ok = false;
                }
            } else if ev == 6 {
                next_state = 5;
            } else {
                ok = false;
            }
        } else if state == 4 {
            if ev == 5 || ev == 6 { next_state = 5; }
            else if ev == 0 { next_state = 3; }
            else { ok = false; }
        } else if state == 5 {
            if ev == 7 { next_state = 6; }
            else if ev == 1 { next_state = 2; }
            else { ok = false; }
        } else if state == 6 {
            if ev == 0 { next_state = 0; }
            else { next_state = 6; }
        } else {
            next_state = 0;
        }

        if ok {
            state = next_state;
            seq += 1;
            valid_count += 1;
        } else {
            fault_count += 1;
            if state == 7 {
                state = 0;
            } else {
                state = (state + 1) & 7;
            }
        }

        let mix = (state * 131 + credits * 17 + (seq & 255)) & mod_mask;
        hash = ((hash ^ mix).wrapping_mul(16777619)) & mod_mask;
        i += 1;
    }
    println!("{} {} {} {} {}", valid_count, fault_count, state, credits, hash);
    hash
}

fn main() {
    let _ = run_fsm(4000000);
}
