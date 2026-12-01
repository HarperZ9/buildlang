from bisect import bisect_left


def run_wand() -> None:
    num_terms = 128
    num_docs = 20000
    mod_mask = 2147483647

    term_start = []
    term_end = []
    term_max = []
    post_doc = []
    post_w = []

    seed = 314159265
    for t in range(num_terms):
        term_start.append(len(post_doc))
        base_step = 4 + (t % 32) * 2
        doc = t % 7
        max_w = 0
        while doc < num_docs:
            seed = (seed * 1103515245 + 12345) & mod_mask
            w = 1 + ((seed >> 8) % 64)
            post_doc.append(doc)
            post_w.append(w)
            if w > max_w:
                max_w = w
            seed = (seed * 1103515245 + 12345) & mod_mask
            step = 1 + (seed % base_step)
            doc += step
        term_end.append(len(post_doc))
        term_max.append(max_w)

    q_seed = 271828182
    checksum = 0
    inf = 999999

    for _ in range(400):
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask
        t0 = (q_seed >> 8) % num_terms
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask
        t1 = (q_seed >> 8) % num_terms
        if t1 == t0:
            t1 = (t1 + 1) % num_terms
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask
        t2 = (q_seed >> 8) % num_terms
        while t2 == t0 or t2 == t1:
            t2 = (t2 + 1) % num_terms

        p0, e0, m0 = term_start[t0], term_end[t0], term_max[t0]
        p1, e1, m1 = term_start[t1], term_end[t1], term_max[t1]
        p2, e2, m2 = term_start[t2], term_end[t2], term_max[t2]

        top_doc = [inf] * 10
        top_sc = [0] * 10
        threshold = 0

        while True:
            d0 = post_doc[p0] if p0 < e0 else inf
            d1 = post_doc[p1] if p1 < e1 else inf
            d2 = post_doc[p2] if p2 < e2 else inf
            if d0 == inf and d1 == inf and d2 == inf:
                break

            sd0, sm0 = d0, (m0 if d0 < inf else 0)
            sd1, sm1 = d1, (m1 if d1 < inf else 0)
            sd2, sm2 = d2, (m2 if d2 < inf else 0)
            if sd0 > sd1:
                sd0, sd1 = sd1, sd0
                sm0, sm1 = sm1, sm0
            if sd1 > sd2:
                sd1, sd2 = sd2, sd1
                sm1, sm2 = sm2, sm1
            if sd0 > sd1:
                sd0, sd1 = sd1, sd0
                sm0, sm1 = sm1, sm0

            pivot = inf
            if sd0 < inf and sm0 >= threshold:
                pivot = sd0
            elif sd1 < inf and sm0 + sm1 >= threshold:
                pivot = sd1
            elif sd2 < inf and sm0 + sm1 + sm2 >= threshold:
                pivot = sd2

            if pivot == inf:
                break
            if sd0 == pivot:
                score = 0
                if p0 < e0 and post_doc[p0] == pivot:
                    score += post_w[p0]
                    p0 += 1
                if p1 < e1 and post_doc[p1] == pivot:
                    score += post_w[p1]
                    p1 += 1
                if p2 < e2 and post_doc[p2] == pivot:
                    score += post_w[p2]
                    p2 += 1
                if score > top_sc[9] or (score == top_sc[9] and pivot < top_doc[9]):
                    pos = 9
                    while pos > 0 and (score > top_sc[pos - 1] or (score == top_sc[pos - 1] and pivot < top_doc[pos - 1])):
                        top_sc[pos] = top_sc[pos - 1]
                        top_doc[pos] = top_doc[pos - 1]
                        pos -= 1
                    top_sc[pos] = score
                    top_doc[pos] = pivot
                    threshold = top_sc[9]
            else:
                if p0 < e0 and post_doc[p0] < pivot:
                    p0 = bisect_left(post_doc, pivot, p0, e0)
                if p1 < e1 and post_doc[p1] < pivot:
                    p1 = bisect_left(post_doc, pivot, p1, e1)
                if p2 < e2 and post_doc[p2] < pivot:
                    p2 = bisect_left(post_doc, pivot, p2, e2)

        for r in range(10):
            if top_sc[r] > 0:
                checksum = (checksum * 31 + top_doc[r] * 131 + top_sc[r]) & mod_mask

    print(f"{len(post_doc)} {checksum}")


if __name__ == "__main__":
    run_wand()
