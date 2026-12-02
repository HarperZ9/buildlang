/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Independent Reproduction Benchmark 5: WAND Top-K Retrieval (C99 Reference) */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t lower_bound(const int64_t *docs, int64_t lo, int64_t hi, int64_t target) {
    while (lo < hi) {
        int64_t mid = lo + (hi - lo) / 2;
        if (docs[mid] < target) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

int main(void) {
    const int64_t num_terms = 128;
    const int64_t num_docs = 20000;
    const int64_t mod_mask = 2147483647LL;
    int64_t term_start[128], term_end[128], term_max[128];
    int64_t cap = 262144, len = 0;
    int64_t *post_doc = (int64_t *)malloc((size_t)cap * sizeof(int64_t));
    int64_t *post_w = (int64_t *)malloc((size_t)cap * sizeof(int64_t));

    int64_t seed = 314159265LL;
    for (int64_t t = 0; t < num_terms; t++) {
        term_start[t] = len;
        int64_t base_step = 4 + (t % 32) * 2;
        int64_t doc = t % 7;
        int64_t max_w = 0;
        while (doc < num_docs) {
            seed = (seed * 1103515245LL + 12345LL) & mod_mask;
            int64_t w = 1 + ((seed / 256) % 64);
            if (len == cap) {
                cap *= 2;
                post_doc = (int64_t *)realloc(post_doc, (size_t)cap * sizeof(int64_t));
                post_w = (int64_t *)realloc(post_w, (size_t)cap * sizeof(int64_t));
            }
            post_doc[len] = doc;
            post_w[len] = w;
            len++;
            if (w > max_w) max_w = w;
            seed = (seed * 1103515245LL + 12345LL) & mod_mask;
            doc += 1 + (seed % base_step);
        }
        term_end[t] = len;
        term_max[t] = max_w;
    }

    int64_t top_doc[10], top_sc[10];
    int64_t q_seed = 271828182LL;
    int64_t checksum = 0;
    for (int64_t q = 0; q < 400; q++) {
        q_seed = (q_seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t t0 = (q_seed / 256) % num_terms;
        q_seed = (q_seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t t1 = (q_seed / 256) % num_terms;
        if (t1 == t0) t1 = (t1 + 1) % num_terms;
        q_seed = (q_seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t t2 = (q_seed / 256) % num_terms;
        while (t2 == t0 || t2 == t1) t2 = (t2 + 1) % num_terms;

        int64_t p0 = term_start[t0], e0 = term_end[t0], m0 = term_max[t0];
        int64_t p1 = term_start[t1], e1 = term_end[t1], m1 = term_max[t1];
        int64_t p2 = term_start[t2], e2 = term_end[t2], m2 = term_max[t2];
        for (int j = 0; j < 10; j++) { top_doc[j] = 999999; top_sc[j] = 0; }
        int64_t threshold = 0, inf = 999999;

        for (;;) {
            int64_t d0 = p0 < e0 ? post_doc[p0] : inf;
            int64_t d1 = p1 < e1 ? post_doc[p1] : inf;
            int64_t d2 = p2 < e2 ? post_doc[p2] : inf;
            if (d0 == inf && d1 == inf && d2 == inf) break;
            int64_t sd0 = d0, sm0 = d0 < inf ? m0 : 0;
            int64_t sd1 = d1, sm1 = d1 < inf ? m1 : 0;
            int64_t sd2 = d2, sm2 = d2 < inf ? m2 : 0;
            if (sd0 > sd1) { int64_t td = sd0; sd0 = sd1; sd1 = td; int64_t tm = sm0; sm0 = sm1; sm1 = tm; }
            if (sd1 > sd2) { int64_t td = sd1; sd1 = sd2; sd2 = td; int64_t tm = sm1; sm1 = sm2; sm2 = tm; }
            if (sd0 > sd1) { int64_t td = sd0; sd0 = sd1; sd1 = td; int64_t tm = sm0; sm0 = sm1; sm1 = tm; }

            int64_t pivot = inf;
            if (sd0 < inf && sm0 >= threshold) pivot = sd0;
            else if (sd1 < inf && (sm0 + sm1) >= threshold) pivot = sd1;
            else if (sd2 < inf && (sm0 + sm1 + sm2) >= threshold) pivot = sd2;
            if (pivot == inf) break;

            if (sd0 == pivot) {
                int64_t score = 0;
                if (p0 < e0 && post_doc[p0] == pivot) { score += post_w[p0]; p0++; }
                if (p1 < e1 && post_doc[p1] == pivot) { score += post_w[p1]; p1++; }
                if (p2 < e2 && post_doc[p2] == pivot) { score += post_w[p2]; p2++; }
                if (score > top_sc[9] || (score == top_sc[9] && pivot < top_doc[9])) {
                    int pos = 9;
                    while (pos > 0 && (score > top_sc[pos - 1] || (score == top_sc[pos - 1] && pivot < top_doc[pos - 1]))) {
                        top_sc[pos] = top_sc[pos - 1];
                        top_doc[pos] = top_doc[pos - 1];
                        pos--;
                    }
                    top_sc[pos] = score;
                    top_doc[pos] = pivot;
                    threshold = top_sc[9];
                }
            } else {
                if (p0 < e0 && post_doc[p0] < pivot) p0 = lower_bound(post_doc, p0, e0, pivot);
                if (p1 < e1 && post_doc[p1] < pivot) p1 = lower_bound(post_doc, p1, e1, pivot);
                if (p2 < e2 && post_doc[p2] < pivot) p2 = lower_bound(post_doc, p2, e2, pivot);
            }
        }
        for (int r = 0; r < 10; r++) {
            if (top_sc[r] > 0) {
                checksum = (checksum * 31 + top_doc[r] * 131 + top_sc[r]) & mod_mask;
            }
        }
    }
    printf("%lld %lld\n", (long long)len, (long long)checksum);
    free(post_doc); free(post_w);
    return 0;
}
