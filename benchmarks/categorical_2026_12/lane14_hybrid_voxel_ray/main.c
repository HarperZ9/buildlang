#include <stdint.h>
#include <stdio.h>

static inline int64_t r_abs(int64_t x) { return x < 0 ? -x : x; }
static inline int64_t r_min(int64_t a, int64_t b) { return a < b ? a : b; }
static inline int64_t r_max(int64_t a, int64_t b) { return a > b ? a : b; }

static inline int64_t ray_aabb(
    int64_t ox, int64_t oy, int64_t oz,
    int64_t idx, int64_t idy, int64_t idz,
    int64_t bx0, int64_t by0, int64_t bz0,
    int64_t bx1, int64_t by1, int64_t bz1
) {
    int64_t tx1 = ((bx0 - ox) * idx) / 65536, tx2 = ((bx1 - ox) * idx) / 65536;
    int64_t ty1 = ((by0 - oy) * idy) / 65536, ty2 = ((by1 - oy) * idy) / 65536;
    int64_t tz1 = ((bz0 - oz) * idz) / 65536, tz2 = ((bz1 - oz) * idz) / 65536;
    int64_t t_enter = r_max(r_min(tx1, tx2), r_max(r_min(ty1, ty2), r_min(tz1, tz2)));
    int64_t t_exit = r_min(r_max(tx1, tx2), r_min(r_max(ty1, ty2), r_max(tz1, tz2)));
    if (t_exit >= r_max(t_enter, 0)) return t_enter < 0 ? 0 : t_enter;
    return -1;
}

static inline int64_t octa_8strip(int64_t nx, int64_t ny, int64_t nz) {
    int64_t l1 = r_abs(nx) + r_abs(ny) + r_abs(nz);
    if (l1 == 0) return 0;
    int64_t ox = (nx * 65536) / l1, oy = (ny * 65536) / l1;
    if (nz < 0) {
        int64_t sx = ox >= 0 ? 65536 - r_abs(oy) : -(65536 - r_abs(oy));
        int64_t sy = oy >= 0 ? 65536 - r_abs(ox) : -(65536 - r_abs(ox));
        ox = sx; oy = sy;
    }
    int64_t u = ((ox + 65536) * 8) / 131073;
    int64_t v = ((oy + 65536) * 8) / 131073;
    if (u < 0) u = 0; else if (u > 7) u = 7;
    if (v < 0) v = 0; else if (v > 7) v = 7;
    return v * 8 + u;
}

int main(void) {
    const int64_t rays = 200000;
    int64_t seed = 24681357, hits = 0, hash = 2166136261LL;
    const int64_t mod_mask = 2147483647;
    for (int64_t i = 0; i < rays; i++) {
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t ox = ((seed / 65536) & 65535) - 32768;
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t oy = ((seed / 65536) & 65535) - 32768;
        int64_t oz = -131072;
        int64_t idx = ((ox / 8) + 4096) | 1;
        int64_t idy = ((oy / 8) + 4096) | 1;
        int64_t idz = 65536;
        int64_t t_vox = ray_aabb(ox, oy, oz, idx, idy, idz, -32768, -32768, 0, 32768, 32768, 65536);
        int64_t t_poly = ray_aabb(ox, oy, oz, idx, idy, idz, -16384, -16384, 16384, 49152, 49152, 81920);
        int64_t best = (t_vox < 0) ? t_poly : ((t_poly < 0) ? t_vox : r_min(t_vox, t_poly));
        int64_t oct = octa_8strip(ox, oy, oz);
        if (best >= 0) {
            hits++;
            hash = ((hash ^ ((best + oct) & 65535)) * 16777619LL) & mod_mask;
        } else {
            hash = ((hash ^ oct) * 16777619LL) & mod_mask;
        }
    }
    printf("%lld %lld\n", (long long)hits, (long long)hash);
    return 0;
}
