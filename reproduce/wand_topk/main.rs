// SPDX-FileCopyrightText: 2026 Zain Dana Harper
// SPDX-License-Identifier: MIT
// Independent Reproduction Benchmark 5: WAND Top-K Retrieval (Rust Reference)

fn lower_bound(docs: &[i64], mut lo: usize, mut hi: usize, target: i64) -> usize {
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if docs[mid] < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn main() {
    let num_terms: i64 = 128;
    let num_docs: i64 = 20000;
    let mod_mask: i64 = 2147483647;
    let mut term_start = Vec::with_capacity(128);
    let mut term_end = Vec::with_capacity(128);
    let mut term_max = Vec::with_capacity(128);
    let mut post_doc: Vec<i64> = Vec::new();
    let mut post_w: Vec<i64> = Vec::new();

    let mut seed: i64 = 314159265;
    for t in 0..num_terms {
        term_start.push(post_doc.len());
        let base_step = 4 + (t % 32) * 2;
        let mut doc = t % 7;
        let mut max_w: i64 = 0;
        while doc < num_docs {
            seed = (seed * 1103515245 + 12345) & mod_mask;
            let w = 1 + ((seed / 256) % 64);
            post_doc.push(doc);
            post_w.push(w);
            if w > max_w { max_w = w; }
            seed = (seed * 1103515245 + 12345) & mod_mask;
            doc += 1 + (seed % base_step);
        }
        term_end.push(post_doc.len());
        term_max.push(max_w);
    }

    let mut top_doc = [999999i64; 10];
    let mut top_sc = [0i64; 10];
    let mut q_seed: i64 = 271828182;
    let mut checksum: i64 = 0;
    for _ in 0..400 {
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask;
        let t0 = ((q_seed / 256) % num_terms) as usize;
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask;
        let mut t1 = ((q_seed / 256) % num_terms) as usize;
        if t1 == t0 { t1 = (t1 + 1) % (num_terms as usize); }
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask;
        let mut t2 = ((q_seed / 256) % num_terms) as usize;
        while t2 == t0 || t2 == t1 { t2 = (t2 + 1) % (num_terms as usize); }

        let (mut p0, e0, m0) = (term_start[t0], term_end[t0], term_max[t0]);
        let (mut p1, e1, m1) = (term_start[t1], term_end[t1], term_max[t1]);
        let (mut p2, e2, m2) = (term_start[t2], term_end[t2], term_max[t2]);
        top_doc.fill(999999);
        top_sc.fill(0);
        let mut threshold: i64 = 0;
        let inf: i64 = 999999;

        loop {
            let d0 = if p0 < e0 { post_doc[p0] } else { inf };
            let d1 = if p1 < e1 { post_doc[p1] } else { inf };
            let d2 = if p2 < e2 { post_doc[p2] } else { inf };
            if d0 == inf && d1 == inf && d2 == inf { break; }
            let (mut sd0, mut sm0) = (d0, if d0 < inf { m0 } else { 0 });
            let (mut sd1, mut sm1) = (d1, if d1 < inf { m1 } else { 0 });
            let (mut sd2, mut sm2) = (d2, if d2 < inf { m2 } else { 0 });
            if sd0 > sd1 { std::mem::swap(&mut sd0, &mut sd1); std::mem::swap(&mut sm0, &mut sm1); }
            if sd1 > sd2 { std::mem::swap(&mut sd1, &mut sd2); std::mem::swap(&mut sm1, &mut sm2); }
            if sd0 > sd1 { std::mem::swap(&mut sd0, &mut sd1); std::mem::swap(&mut sm0, &mut sm1); }

            let pivot = if sd0 < inf && sm0 >= threshold {
                sd0
            } else if sd1 < inf && (sm0 + sm1) >= threshold {
                sd1
            } else if sd2 < inf && (sm0 + sm1 + sm2) >= threshold {
                sd2
            } else {
                inf
            };
            if pivot == inf { break; }

            if sd0 == pivot {
                let mut score: i64 = 0;
                if p0 < e0 && post_doc[p0] == pivot { score += post_w[p0]; p0 += 1; }
                if p1 < e1 && post_doc[p1] == pivot { score += post_w[p1]; p1 += 1; }
                if p2 < e2 && post_doc[p2] == pivot { score += post_w[p2]; p2 += 1; }
                if score > top_sc[9] || (score == top_sc[9] && pivot < top_doc[9]) {
                    let mut pos = 9;
                    while pos > 0 && (score > top_sc[pos - 1] || (score == top_sc[pos - 1] && pivot < top_doc[pos - 1])) {
                        top_sc[pos] = top_sc[pos - 1];
                        top_doc[pos] = top_doc[pos - 1];
                        pos -= 1;
                    }
                    top_sc[pos] = score;
                    top_doc[pos] = pivot;
                    threshold = top_sc[9];
                }
            } else {
                if p0 < e0 && post_doc[p0] < pivot { p0 = lower_bound(&post_doc, p0, e0, pivot); }
                if p1 < e1 && post_doc[p1] < pivot { p1 = lower_bound(&post_doc, p1, e1, pivot); }
                if p2 < e2 && post_doc[p2] < pivot { p2 = lower_bound(&post_doc, p2, e2, pivot); }
            }
        }
        for r in 0..10 {
            if top_sc[r] > 0 {
                checksum = (checksum * 31 + top_doc[r] * 131 + top_sc[r]) & mod_mask;
            }
        }
    }
    println!("{} {}", post_doc.len(), checksum);
}
