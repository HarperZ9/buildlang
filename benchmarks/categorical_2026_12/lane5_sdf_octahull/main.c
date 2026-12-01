#include <stdio.h>
#include <stdint.h>

static inline int64_t iabs64(int64_t x) { return x < 0 ? -x : x; }
static inline int64_t imax64(int64_t a, int64_t b) { return a > b ? a : b; }
static inline int64_t imin64(int64_t a, int64_t b) { return a < b ? a : b; }

static int64_t isqrt_i64(int64_t n) {
    if (n <= 0) return 0;
    int64_t g = 65536LL;
    if (n > 4294967296LL) g = 131072LL;
    else if (n < 1048576LL) g = 1024LL;
    for (int k = 0; k < 8; k++) {
        g = (g + n / g) / 2LL;
    }
    return g;
}

static int64_t vec3_len_q16(int64_t x, int64_t y, int64_t z) {
    int64_t sx = x / 256LL;
    int64_t sy = y / 256LL;
    int64_t sz = z / 256LL;
    int64_t sq = sx * sx + sy * sy + sz * sz;
    return isqrt_i64(sq * 65536LL);
}

static int64_t sdf_csg_q16(int64_t x, int64_t y, int64_t z) {
    int64_t d_sphere = vec3_len_q16(x, y, z) - 81920LL;
    int64_t qx = iabs64(x) - 58982LL;
    int64_t qy = iabs64(y) - 58982LL;
    int64_t qz = iabs64(z) - 58982LL;
    int64_t ox = imax64(qx, 0);
    int64_t oy = imax64(qy, 0);
    int64_t oz = imax64(qz, 0);
    int64_t out_d = vec3_len_q16(ox, oy, oz);
    int64_t in_d = imin64(imax64(qx, imax64(qy, qz)), 0);
    int64_t d_box = out_d + in_d;

    int64_t k = 16384LL;
    int64_t diff = iabs64(d_sphere - d_box);
    int64_t h = imax64(k - diff, 0);
    int64_t smin = imin64(d_sphere, d_box) - (h * h) / (4LL * k);

    int64_t d_cyl = vec3_len_q16(x, 0, z) - 29491LL;
    return imax64(smin, -d_cyl);
}

int main(void) {
    int64_t seed = 555123456LL;
    const int64_t mod_mask = 2147483647LL;
    const int64_t hull_limit = 147456LL;
    const int64_t slab_limit = 114688LL;
    int64_t culled = 0, hits = 0, checksum = 0;

    for (int64_t i = 0; i < 500000LL; i++) {
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t x = ((seed / 256LL) % 327680LL) - 163840LL;
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t y = ((seed / 256LL) % 327680LL) - 163840LL;
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t z = ((seed / 256LL) % 327680LL) - 163840LL;

        int64_t ax = iabs64(x), ay = iabs64(y), az = iabs64(z);
        if ((ax + ay + az) > hull_limit || ax > slab_limit || ay > slab_limit || az > slab_limit) {
            culled++;
        } else {
            int64_t d = sdf_csg_q16(x, y, z);
            if (d <= 0) hits++;
            checksum = (checksum + iabs64(d)) & mod_mask;
        }
    }
    printf("%lld %lld %lld\n", (long long)culled, (long long)hits, (long long)checksum);
    return 0;
}
