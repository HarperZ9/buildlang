// Open-Source Torture Case 5: zlib RFC 1950 Adler-32 Dual-Accumulator Step (Odin)
// Coupled `(s1, s2)` rolling checksum modulo largest 16-bit prime `65521`.
package oss_zlib

zlib_adler32_window :: proc(base_byte: i64, stride: i64, count: i64) -> i64 {
    s1: i64 = 1
    s2: i64 = 0
    k: i64 = 0
    for k < count {
        s1 = (s1 + base_byte + k * stride) % 65521
        s2 = (s2 + s1) % 65521
        k = k + 1
    }
    return s2 * 65536 + s1
}
