#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

int main(void) {
    const int64_t rounds = 32;
    const int64_t blen = 16384;
    int64_t *buf = (int64_t *)malloc((size_t)blen * sizeof(int64_t));
    int64_t *ht = (int64_t *)malloc(4096 * sizeof(int64_t));
    const int64_t mod_mask = 2147483647;
    int64_t total_matched = 0;
    int64_t total_hash = 2166136261LL;
    int64_t magic_hits = 0;

    for (int64_t r = 0; r < rounds; r++) {
        int64_t seed = 13579 + r * 97;
        for (int64_t i = 0; i < blen; i++) {
            if ((i & 63) < 48) {
                buf[i] = ((i & 15) + r) & 255;
            } else {
                seed = (seed * 1103515245LL + 12345LL) & mod_mask;
                buf[i] = (seed / 65536) & 255;
            }
        }
        if ((r & 1) == 0) { buf[0] = 123; buf[1] = 34; }
        else { buf[0] = 77; buf[1] = 90; }
        if ((buf[0] == 77 && buf[1] == 90) || buf[0] == 123) magic_hits++;

        for (int64_t i = 0; i < 4096; i++) ht[i] = -1;
        int64_t pos = 0;
        while (pos + 4 <= blen) {
            int64_t seq = buf[pos] + buf[pos + 1] * 256 + buf[pos + 2] * 65536 + (buf[pos + 3] & 127) * 16777216;
            int64_t h = (((seq * 22468225LL) & mod_mask) / 524288) & 4095;
            int64_t prev = ht[h];
            ht[h] = pos;
            if (prev >= 0 && (pos - prev) < 65535 &&
                buf[prev] == buf[pos] && buf[prev + 1] == buf[pos + 1] &&
                buf[prev + 2] == buf[pos + 2] && buf[prev + 3] == buf[pos + 3]) {
                int64_t mlen = 4;
                while (pos + mlen < blen && buf[prev + mlen] == buf[pos + mlen] && mlen < 64) {
                    mlen++;
                }
                total_matched += mlen;
                pos += mlen;
            } else {
                pos++;
            }
        }
        int64_t hsum = 2166136261LL;
        for (int64_t i = 0; i < blen; i++) {
            hsum = ((hsum ^ buf[i]) * 16777619LL) & mod_mask;
        }
        total_hash = ((total_hash ^ hsum) * 16777619LL) & mod_mask;
    }
    printf("%lld %lld %lld\n", (long long)total_matched, (long long)magic_hits, (long long)total_hash);
    free(buf);
    free(ht);
    return 0;
}
