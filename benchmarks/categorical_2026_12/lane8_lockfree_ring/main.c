#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

int main(void) {
    const int64_t n = 1000000;
    const int64_t cap = 4096;
    const int64_t mask = 4095;
    int64_t *ring = (int64_t *)calloc((size_t)cap, sizeof(int64_t));
    int64_t head = 0, tail = 0;
    int64_t seed = 987654321;
    const int64_t mod_mask = 2147483647;
    int64_t pushed = 0, popped = 0;
    int64_t hash = 2166136261LL;

    for (int64_t i = 0; i < n; i++) {
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t burst = (seed & 7) + 1;
        for (int64_t b = 0; b < burst; b++) {
            int64_t next_head = (head + 1) & mask;
            if (next_head != tail) {
                int64_t payload = (seed + b * 131 + i) & mod_mask;
                ring[head] = payload;
                head = next_head;
                pushed++;
            }
        }
        int64_t drain = ((seed / 16) & 7) + 1;
        for (int64_t b = 0; b < drain; b++) {
            if (head != tail) {
                int64_t v = ring[tail];
                tail = (tail + 1) & mask;
                popped++;
                hash = ((hash ^ (v & 65535)) * 16777619LL) & mod_mask;
            }
        }
    }
    while (head != tail) {
        int64_t v = ring[tail];
        tail = (tail + 1) & mask;
        popped++;
        hash = ((hash ^ (v & 65535)) * 16777619LL) & mod_mask;
    }
    printf("%lld %lld %lld\n", (long long)pushed, (long long)popped, (long long)hash);
    free(ring);
    return 0;
}
