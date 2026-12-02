#include <stdint.h>
#include <stdio.h>

int main(void) {
    const int n = 128;
    const int64_t inf = 1000000000LL;
    int64_t dist[128 * 128];
    int64_t seed = 777777;
    const int64_t mod_mask = 2147483647;
    for (int i = 0; i < n; i++) {
        for (int j = 0; j < n; j++) {
            if (i == j) dist[i * n + j] = 0;
            else {
                seed = (seed * 1103515245LL + 12345LL) & mod_mask;
                dist[i * n + j] = ((seed & 3) == 0) ? inf : (((seed / 65536) & 1023) + 1);
            }
        }
    }
    for (int k = 0; k < n; k++) {
        int k_off = k * n;
        for (int i = 0; i < n; i++) {
            int i_off = i * n;
            int64_t dik = dist[i_off + k];
            for (int j = 0; j < n; j++) {
                int64_t cand = dik + dist[k_off + j];
                if (cand < dist[i_off + j]) dist[i_off + j] = cand;
            }
        }
    }
    int64_t total = 0, hash = 2166136261LL;
    for (int i = 0; i < n * n; i++) {
        total += dist[i];
        hash = ((hash ^ (dist[i] & 65535)) * 16777619LL) & mod_mask;
    }
    printf("%lld %lld\n", (long long)total, (long long)hash);
    return 0;
}
