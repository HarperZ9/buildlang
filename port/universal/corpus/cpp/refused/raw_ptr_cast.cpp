#include <cstdint>
int64_t unsafe_read(int64_t* ptr) {
    int64_t addr = reinterpret_cast<int64_t>(ptr);
    return addr + *ptr;
}
