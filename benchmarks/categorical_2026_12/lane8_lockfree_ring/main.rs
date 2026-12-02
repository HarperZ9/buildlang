fn main() {
    let n: i64 = 1_000_000;
    let cap: usize = 4096;
    let mask: usize = 4095;
    let mut ring = vec![0i64; cap];
    let mut head: usize = 0;
    let mut tail: usize = 0;
    let mut seed: i64 = 987654321;
    let mod_mask: i64 = 2147483647;
    let mut pushed: i64 = 0;
    let mut popped: i64 = 0;
    let mut hash: i64 = 2166136261;

    for i in 0..n {
        seed = (seed.wrapping_mul(1103515245).wrapping_add(12345)) & mod_mask;
        let burst = (seed & 7) + 1;
        for b in 0..burst {
            let next_head = (head + 1) & mask;
            if next_head != tail {
                let payload = (seed + b * 131 + i) & mod_mask;
                ring[head] = payload;
                head = next_head;
                pushed += 1;
            }
        }
        let drain = ((seed / 16) & 7) + 1;
        for _ in 0..drain {
            if head != tail {
                let v = ring[tail];
                tail = (tail + 1) & mask;
                popped += 1;
                hash = ((hash ^ (v & 65535)).wrapping_mul(16777619)) & mod_mask;
            }
        }
    }
    while head != tail {
        let v = ring[tail];
        tail = (tail + 1) & mask;
        popped += 1;
        hash = ((hash ^ (v & 65535)).wrapping_mul(16777619)) & mod_mask;
    }
    println!("{} {} {}", pushed, popped, hash);
}
