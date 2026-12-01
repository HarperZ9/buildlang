#include <iostream>
#include <cstdint>

struct Vec2 {
    int64_t x;
    int64_t y;
};

constexpr int64_t dot2(Vec2 a, Vec2 b) {
    return a.x * b.x + a.y * b.y;
}

int64_t weighted_sum(int64_t n) {
    const int64_t scale = 3;
    int64_t acc = 0;
    for (int64_t i = 1; i <= n; i++) {
        if (i % 2 == 0) {
            acc += i * scale;
        } else {
            acc += i;
        }
    }
    return acc;
}

int main() {
    Vec2 u = Vec2 { .x = 3, .y = 4 };
    Vec2 v = Vec2 { .x = 5, .y = 6 };
    std::cout << dot2(u, v) << "\n";
    std::cout << weighted_sum(6) << "\n";
    return 0;
}
