# BuildLang 2.0.0 Cross-Language 15-Category Benchmark Suite (2026-12)

Reproducible, apples-to-apples cross-language benchmark suite comparing `BuildLang 2.0.0 (-O 3 --superopt --emit-cert)` against local toolchains (`C` via `gcc -O3`, `Rust` via `rustc -C opt-level=3`, `Node.js`, `Python`, and `SQLite3`) across 15 programming-domain categories (14 timed execution lanes + Lane 7 Determinism/Superopt/Footprint).

## Methodology & Scientific Rigor

- **Identical algorithm & input size:** Every language in a lane executes the exact same deterministic algorithm and workload size.
- **Pre-timing output parity gate:** Every language must produce bit-identical / 0-ULP stdout (verified by SHA-256) before timed iterations begin.
- **Interleaved timing:** `2` untimed warmup runs followed by `11` measured rounds with per-round shuffled execution order (seed `20261201`) to cancel OS/thermal drift.
- **Honest reporting:** All numbers below are live measurements on the exact hardware and compiler versions recorded in `RESULTS.json`. No optimality claims are made; lanes where `C` or `Rust` are ahead or within noise are logged explicitly as optimization targets for `buildc`.
- **Lane 3 note (SQLite3):** `BuildLang`, `Node.js`, and `Python` build the in-memory inverted index and execute WAND upper-bound pruning; `SQLite3` queries a pre-built, `ANALYZE`d, covering-indexed B-tree database (`mode=ro`) so `INSERT` and `CREATE INDEX` setup time are excluded from `SQLite3` query timings.

## Environment & Toolchains

| Component | Version / Spec |
| :--- | :--- |
| CPU | 13th Gen Intel(R) Core(TM) i7-13700KF (24 logical cores) |
| OS | Windows 11 (AMD64) |
| BuildLang | `buildc 2.0.0` (`-O 3 --superopt --emit-cert`) |
| C | `gcc (MinGW-W64 x86_64-ucrt-posix-seh, built by Brecht Sanders, r8) 13.2.0` (`-O3`) |
| Rust | `rustc 1.92.0 (ded5c06cf 2025-12-08)` (`-C opt-level=3`) |
| Node.js | `v25.2.1` |
| Python | `Python 3.12.10` |
| SQLite3 | `sqlite3 3.49.1` (via Python C extension, pre-indexed B-tree) |

## Summary: 15-Category Matrix (Measured p50 Wall Time, Speedup vs BuildLang)

Ratio is `other_p50 / buildlang_p50` (`>1.00x` means BuildLang finished faster; `<1.00x` means the reference toolchain finished faster).

| Lane | Parity | BuildLang p50 (ms) | C (gcc -O3) p50 (ms) | Rust (-O3) p50 (ms) | Node.js p50 (ms) | Python p50 (ms) | SQLite3 p50 (ms) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| Lane 1: Systems / FSM & Contract Audit | PASS (0-ULP) | **16.92** | 14.13 (0.83x) | 15.42 (0.91x) | 59.87 (3.54x) | 1454.06 (85.92x) | n/a |
| Lane 2: Numeric / 0-ULP Q16.16 Math | PASS (0-ULP) | **15.37** | 14.23 (0.93x) | 15.23 (0.99x) | 87.05 (5.66x) | 957.72 (62.31x) | n/a |
| Lane 3: Data / BuildDB / WAND Top-K Retrieval | PASS (0-ULP) | **30.95** | n/a | n/a | 89.59 (2.90x) | 558.86 (18.06x) | 477.79 (15.44x) |
| Lane 4: Cryptography / PQC ML-KEM NTT/INTT | PASS (0-ULP) | **13.56** | 11.62 (0.86x) | 12.43 (0.92x) | 88.63 (6.53x) | 942.62 (69.49x) | n/a |
| Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG | PASS (0-ULP) | **11.36** | 9.34 (0.82x) | 10.61 (0.93x) | 64.95 (5.72x) | 489.38 (43.08x) | n/a |
| Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2) | PASS (0-ULP) | **91.73** | 90.83 (0.99x) | 92.58 (1.01x) | 145.94 (1.59x) | 1495.77 (16.30x) | n/a |
| Lane 8: Lock-Free Systems / SPSC Ring-Buffer | PASS (0-ULP) | **10.34** | 10.53 (1.02x) | 9.80 (0.95x) | 60.07 (5.81x) | 1608.82 (155.63x) | n/a |
| Lane 9: Compression & Parsing / LZ4 + Checksum + Magic Sniff | PASS (0-ULP) | **11.74** | 11.12 (0.95x) | 11.20 (0.95x) | 74.21 (6.32x) | 462.30 (39.36x) | n/a |
| Lane 10: Real-Time Audio DSP / Biquad + Modal Bank | PASS (0-ULP) | **11.00** | 9.37 (0.85x) | 10.27 (0.93x) | 76.48 (6.95x) | 762.92 (69.35x) | n/a |
| Lane 11: Physics / Symplectic Verlet + RG Multigrid + FWHT | PASS (0-ULP) | **11.02** | 10.22 (0.93x) | 10.06 (0.91x) | 68.45 (6.21x) | 563.35 (51.13x) | n/a |
| Lane 12: Exact Linear Algebra / Ozaki-II RNS-CRT MatMul | PASS (0-ULP) | **23.91** | 23.27 (0.97x) | 25.69 (1.07x) | 92.35 (3.86x) | 727.91 (30.45x) | n/a |
| Lane 13: Graph / Tropical Min-Plus Shortest-Path | PASS (0-ULP) | **11.57** | 10.27 (0.89x) | 10.43 (0.90x) | 70.80 (6.12x) | 499.50 (43.17x) | n/a |
| Lane 14: Hybrid Rendering / Voxel+Polygon Ray-March + Octa-Impostor | PASS (0-ULP) | **12.43** | 9.45 (0.76x) | 12.15 (0.98x) | 78.97 (6.35x) | 1234.09 (99.31x) | n/a |
| Lane 15: Hyperdimensional ML / Bit-Packed VSA & Kanerva SDM | PASS (0-ULP) | **10.60** | 11.05 (1.04x) | 9.98 (0.94x) | 67.56 (6.38x) | 774.27 (73.06x) | n/a |

## Detailed Per-Lane Metrics (p50, p95, Throughput)

### Lane 1: Systems / FSM & Contract Audit
- **Workload:** 4,000,000 deterministic 8-state protocol FSM + contract invariant events
- **Verified Output:** `2715460 1284540 5 9998 503712205` (SHA-256: `4a35d21d6a6ecf47...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (events/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 16.92 | 18.82 | 236,357,728 | 1.00x | 65,761 |
| `c` | 14.13 | 14.64 | 283,141,741 | 0.83x | 64,404 |
| `rust` | 15.42 | 16.30 | 259,379,824 | 0.91x | 133,120 |
| `nodejs` | 59.87 | 69.66 | 66,812,764 | 3.54x | n/a |
| `python` | 1454.06 | 1523.17 | 2,750,911 | 85.92x | n/a |

### Lane 2: Numeric / 0-ULP Q16.16 Math
- **Workload:** 500,000 x 4 Q16.16 fixed-point ops (exp2, sin, atan2, rsqrt; 2,000,000 total calls)
- **Verified Output:** `1123105400 2120927044 134606517 1891851703` (SHA-256: `0db15dd8d86ca9c9...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (math-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 15.37 | 16.72 | 130,117,691 | 1.00x | 66,273 |
| `c` | 14.23 | 17.00 | 140,548,138 | 0.93x | 64,404 |
| `rust` | 15.23 | 18.79 | 131,353,400 | 0.99x | 133,632 |
| `nodejs` | 87.05 | 91.06 | 22,975,249 | 5.66x | n/a |
| `python` | 957.72 | 983.29 | 2,088,287 | 62.31x | n/a |

### Lane 3: Data / BuildDB / WAND Top-K Retrieval
- **Workload:** 400 3-term top-10 queries over 209,838 postings (128 terms, 20,000 docs)
- **Verified Output:** `209838 1754245431` (SHA-256: `88b8c79d147d058c...`, parity across all 4 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (queries/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 30.95 | 31.64 | 12,924 | 1.00x | 70,954 |
| `sqlite3` | 477.79 | 493.10 | 837 | 15.44x | n/a |
| `nodejs` | 89.59 | 94.16 | 4,465 | 2.90x | n/a |
| `python` | 558.86 | 572.77 | 716 | 18.06x | n/a |

### Lane 4: Cryptography / PQC ML-KEM NTT/INTT
- **Workload:** 2,000 ML-KEM (q=3329, n=256) forward NTT + inverse INTT roundtrips with verification
- **Verified Output:** `2000 1012819743` (SHA-256: `ac3b8cb0213a5bae...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (roundtrips/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 13.56 | 15.10 | 147,436 | 1.00x | 68,049 |
| `c` | 11.62 | 11.94 | 172,167 | 0.86x | 64,916 |
| `rust` | 12.43 | 13.62 | 160,962 | 0.92x | 134,656 |
| `nodejs` | 88.63 | 90.37 | 22,566 | 6.53x | n/a |
| `python` | 942.62 | 977.03 | 2,122 | 69.49x | n/a |

### Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG
- **Workload:** 500,000 3D Q16.16 octa-hull culling + smooth-min CSG SDF evaluations
- **Verified Output:** `440128 29310 690410035` (SHA-256: `9df7a8edac3e911e...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (samples/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 11.36 | 12.27 | 44,012,147 | 1.00x | 66,412 |
| `c` | 9.34 | 10.60 | 53,517,147 | 0.82x | 64,404 |
| `rust` | 10.61 | 16.73 | 47,109,370 | 0.93x | 134,656 |
| `nodejs` | 64.95 | 68.41 | 7,698,064 | 5.72x | n/a |
| `python` | 489.38 | 513.15 | 1,021,707 | 43.08x | n/a |

### Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)
- **Workload:** 400 recurrent steps x 256x256 2-bit packed ternary shift-add matvec (26.2M MACs)
- **Verified Output:** `412941153` (SHA-256: `f16e1b0ebda3afa3...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (ternary-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 91.73 | 94.33 | 285,762,873 | 1.00x | 66,816 |
| `c` | 90.83 | 94.44 | 288,616,799 | 0.99x | 63,920 |
| `rust` | 92.58 | 94.93 | 283,170,240 | 1.01x | 134,144 |
| `nodejs` | 145.94 | 152.13 | 179,618,596 | 1.59x | n/a |
| `python` | 1495.77 | 1529.53 | 17,525,683 | 16.30x | n/a |

### Lane 8: Lock-Free Systems / SPSC Ring-Buffer
- **Workload:** 1,000,000 bursty push/pop cycles (~4.5M ops) over 4096-slot lock-free SPSC DMA ring
- **Verified Output:** `4500000 4500000 1550193573` (SHA-256: `6b640130d1e8ad29...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (ring-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 10.34 | 20.57 | 435,299,921 | 1.00x | 65,804 |
| `c` | 10.53 | 17.01 | 427,281,446 | 1.02x | 64,404 |
| `rust` | 9.80 | 17.02 | 459,104,032 | 0.95x | 134,144 |
| `nodejs` | 60.07 | 111.55 | 74,912,602 | 5.81x | n/a |
| `python` | 1608.82 | 2635.85 | 2,797,087 | 155.63x | n/a |

### Lane 9: Compression & Parsing / LZ4 + Checksum + Magic Sniff
- **Workload:** 32 x 16,384-byte blocks (524,288 bytes) LZ4 hash-table match scan + rolling hash + magic sniff
- **Verified Output:** `394946 32 926413643` (SHA-256: `a2d373d35b7a0621...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (bytes/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 11.74 | 12.92 | 44,639,251 | 1.00x | 66,991 |
| `c` | 11.12 | 13.31 | 47,136,332 | 0.95x | 64,579 |
| `rust` | 11.20 | 12.56 | 46,805,996 | 0.95x | 134,656 |
| `nodejs` | 74.21 | 79.34 | 7,065,190 | 6.32x | n/a |
| `python` | 462.30 | 501.17 | 1,134,088 | 39.36x | n/a |

### Lane 10: Real-Time Audio DSP / Biquad + Modal Bank
- **Workload:** 48,000 samples (1s @ 48kHz) x 8-channel Q16.16 DF-II biquad + Navier-plate modal bank (384k ticks)
- **Verified Output:** `1020901857 1749768730` (SHA-256: `6d0ef74f864628fe...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (filter-ticks/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 11.00 | 12.13 | 34,905,283 | 1.00x | 66,816 |
| `c` | 9.37 | 11.65 | 40,990,606 | 0.85x | 64,404 |
| `rust` | 10.27 | 10.65 | 37,393,735 | 0.93x | 133,632 |
| `nodejs` | 76.48 | 79.26 | 5,021,203 | 6.95x | n/a |
| `python` | 762.92 | 792.87 | 503,328 | 69.35x | n/a |

### Lane 11: Physics / Symplectic Verlet + RG Multigrid + FWHT
- **Workload:** 2,000 Stormer-Verlet steps x 256 oscillators (512k particle-steps) + 64 RG Multigrid sweeps + FWHT
- **Verified Output:** `-115 30026 1959172847` (SHA-256: `16e4877ef9a4e1e1...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (particle-steps/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 11.02 | 19.17 | 46,473,210 | 1.00x | 66,816 |
| `c` | 10.22 | 14.28 | 50,114,029 | 0.93x | 64,404 |
| `rust` | 10.06 | 15.16 | 50,896,150 | 0.91x | 143,872 |
| `nodejs` | 68.45 | 77.00 | 7,479,541 | 6.21x | n/a |
| `python` | 563.35 | 574.55 | 908,857 | 51.13x | n/a |

### Lane 12: Exact Linear Algebra / Ozaki-II RNS-CRT MatMul
- **Workload:** 12 rounds x 48x48 exact 3-modulus RNS-CRT matrix multiply (1,327,104 RNS MACs + Garner CRT)
- **Verified Output:** `31667952 1197699989` (SHA-256: `cd97d467c6eade81...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (rns-macs/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 23.91 | 34.78 | 55,512,499 | 1.00x | 66,816 |
| `c` | 23.27 | 24.35 | 57,017,207 | 0.97x | 64,916 |
| `rust` | 25.69 | 38.35 | 51,660,198 | 1.07x | 134,144 |
| `nodejs` | 92.35 | 97.55 | 14,370,529 | 3.86x | n/a |
| `python` | 727.91 | 807.33 | 1,823,172 | 30.45x | n/a |

### Lane 13: Graph / Tropical Min-Plus Shortest-Path
- **Workload:** 128-node dense directed graph tropical (min, +) Floyd-Warshall closure (2,097,152 relaxations)
- **Verified Output:** `1042350 882025421` (SHA-256: `9dea37d339b2aa11...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (relaxations/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 11.57 | 15.71 | 181,260,869 | 1.00x | 65,804 |
| `c` | 10.27 | 13.39 | 204,301,217 | 0.89x | 63,892 |
| `rust` | 10.43 | 21.35 | 201,096,216 | 0.90x | 133,120 |
| `nodejs` | 70.80 | 76.82 | 29,620,122 | 6.12x | n/a |
| `python` | 499.50 | 576.17 | 4,198,545 | 43.17x | n/a |

### Lane 14: Hybrid Rendering / Voxel+Polygon Ray-March + Octa-Impostor
- **Workload:** 200,000 Q16.16 rays against SVO voxel + BVH polygon slabs + 8-strip octahedral encoding
- **Verified Output:** `0 351282970` (SHA-256: `d6fb549fe9f8554a...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (rays/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 12.43 | 13.36 | 16,093,600 | 1.00x | 66,273 |
| `c` | 9.45 | 10.42 | 21,171,414 | 0.76x | 63,380 |
| `rust` | 12.15 | 13.11 | 16,460,634 | 0.98x | 133,632 |
| `nodejs` | 78.97 | 86.07 | 2,532,755 | 6.35x | n/a |
| `python` | 1234.09 | 1334.23 | 162,063 | 99.31x | n/a |

### Lane 15: Hyperdimensional ML / Bit-Packed VSA & Kanerva SDM
- **Workload:** 256 queries x 256 hard locations x 512-bit SWAR popcount Hamming search (1,048,576 popcounts)
- **Verified Output:** `65201 14153246 945141619` (SHA-256: `e80e91eeddc48edb...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (swar-popcnts/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 10.60 | 12.48 | 98,943,733 | 1.00x | 65,792 |
| `c` | 11.05 | 12.06 | 94,925,541 | 1.04x | 65,428 |
| `rust` | 9.98 | 10.41 | 105,077,210 | 0.94x | 135,680 |
| `nodejs` | 67.56 | 70.21 | 15,521,628 | 6.38x | n/a |
| `python` | 774.27 | 815.48 | 1,354,278 | 73.06x | n/a |

## Lane 7: Determinism, Superopt & Binary Footprint

| Kernel | Superopt Rewrites | Op Cost (Before -> After) | Cost Reduction | Cert Verified | 3-Run `build-hash` | BuildLang (bytes) | Rust (bytes) | Rust / BuildLang Size |
| :--- | ---: | ---: | ---: | :--- | :--- | ---: | ---: | ---: |
| `lane1_fsm_audit` | 0 | 0 -> 0 | 0.0% | PASS | PASS (3/3) | 65,761 | 133,120 | 2.02x |
| `lane2_q16_math` | 4 | 12 -> 4 | 66.7% | PASS | PASS (3/3) | 66,273 | 133,632 | 2.02x |
| `lane3_wand_retrieval` | 8 | 16 -> 1 | 93.8% | PASS | PASS (3/3) | 70,954 | n/a | n/a |
| `lane4_pqc_ntt` | 11 | 20 -> 2 | 90.0% | PASS | PASS (3/3) | 68,049 | 134,656 | 1.98x |
| `lane5_sdf_octahull` | 2 | 6 -> 1 | 83.3% | PASS | PASS (3/3) | 66,412 | 134,656 | 2.03x |
| `lane6_ternary_matvec` | 5 | 15 -> 2 | 86.7% | PASS | PASS (3/3) | 66,816 | 134,144 | 2.01x |
| `lane8_lockfree_ring` | 0 | 0 -> 0 | 0.0% | PASS | PASS (3/3) | 65,804 | 134,144 | 2.04x |
| `lane9_lz4_xxh32_parse` | 4 | 10 -> 3 | 70.0% | PASS | PASS (3/3) | 66,991 | 134,656 | 2.01x |
| `lane10_audio_dsp_bank` | 1 | 3 -> 1 | 66.7% | PASS | PASS (3/3) | 66,816 | 133,632 | 2.00x |
| `lane11_symplectic_multigrid` | 8 | 16 -> 4 | 75.0% | PASS | PASS (3/3) | 66,816 | 143,872 | 2.15x |
| `lane12_ozaki_rns_linalg` | 0 | 0 -> 0 | 0.0% | PASS | PASS (3/3) | 66,816 | 134,144 | 2.01x |
| `lane13_tropical_graph` | 1 | 1 -> 0 | 100.0% | PASS | PASS (3/3) | 65,804 | 133,120 | 2.02x |
| `lane14_hybrid_voxel_ray` | 5 | 15 -> 5 | 66.7% | PASS | PASS (3/3) | 66,273 | 133,632 | 2.02x |
| `lane15_vsa_sdm_ml` | 0 | 0 -> 0 | 0.0% | PASS | PASS (3/3) | 65,792 | 135,680 | 2.06x |

- **Aggregate Superopt Reduction:** `49` certified e-graph rewrites, MIR op cost `114 -> 23` (`-79.8%`), `14/14` certificates independently verified by `buildc verify-cert`.
- **Aggregate Determinism:** `14/14` kernels achieved 3/3 byte-identical emitted C (`buildc build-hash --runs 3`).
- **Aggregate Binary Footprint (13 shared compiled lanes):** BuildLang mean `66,494` bytes vs Rust mean `134,853` bytes (`2.03x` smaller binaries for BuildLang vs `rustc -C opt-level=3`; C `gcc -O3` mean `64,420` bytes).

## Compiler Optimization Targets for `buildc`

- **Lane 1: Systems / FSM & Contract Audit** vs `c` (`0.83x`, 14.13 ms vs BuildLang 16.92 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 1: Systems / FSM & Contract Audit** vs `rust` (`0.91x`, 15.42 ms vs BuildLang 16.92 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 2: Numeric / 0-ULP Q16.16 Math** vs `c` (`0.93x`, 14.23 ms vs BuildLang 15.37 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 2: Numeric / 0-ULP Q16.16 Math** vs `rust` (`0.99x`, 15.23 ms vs BuildLang 15.37 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 4: Cryptography / PQC ML-KEM NTT/INTT** vs `c` (`0.86x`, 11.62 ms vs BuildLang 13.56 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 4: Cryptography / PQC ML-KEM NTT/INTT** vs `rust` (`0.92x`, 12.43 ms vs BuildLang 13.56 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG** vs `c` (`0.82x`, 9.34 ms vs BuildLang 11.36 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG** vs `rust` (`0.93x`, 10.61 ms vs BuildLang 11.36 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)** vs `c` (`0.99x`, 90.83 ms vs BuildLang 91.73 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)** vs `rust` (`1.01x`, 92.58 ms vs BuildLang 91.73 ms): Within 5% parity with native reference; candidate for further MIR loop/strength-reduction tuning.
- **Lane 8: Lock-Free Systems / SPSC Ring-Buffer** vs `c` (`1.02x`, 10.53 ms vs BuildLang 10.34 ms): Within 5% parity with native reference; candidate for further MIR loop/strength-reduction tuning.
- **Lane 8: Lock-Free Systems / SPSC Ring-Buffer** vs `rust` (`0.95x`, 9.80 ms vs BuildLang 10.34 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 9: Compression & Parsing / LZ4 + Checksum + Magic Sniff** vs `c` (`0.95x`, 11.12 ms vs BuildLang 11.74 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 9: Compression & Parsing / LZ4 + Checksum + Magic Sniff** vs `rust` (`0.95x`, 11.20 ms vs BuildLang 11.74 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 10: Real-Time Audio DSP / Biquad + Modal Bank** vs `c` (`0.85x`, 9.37 ms vs BuildLang 11.00 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 10: Real-Time Audio DSP / Biquad + Modal Bank** vs `rust` (`0.93x`, 10.27 ms vs BuildLang 11.00 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 11: Physics / Symplectic Verlet + RG Multigrid + FWHT** vs `c` (`0.93x`, 10.22 ms vs BuildLang 11.02 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 11: Physics / Symplectic Verlet + RG Multigrid + FWHT** vs `rust` (`0.91x`, 10.06 ms vs BuildLang 11.02 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 12: Exact Linear Algebra / Ozaki-II RNS-CRT MatMul** vs `c` (`0.97x`, 23.27 ms vs BuildLang 23.91 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 13: Graph / Tropical Min-Plus Shortest-Path** vs `c` (`0.89x`, 10.27 ms vs BuildLang 11.57 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 13: Graph / Tropical Min-Plus Shortest-Path** vs `rust` (`0.90x`, 10.43 ms vs BuildLang 11.57 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 14: Hybrid Rendering / Voxel+Polygon Ray-March + Octa-Impostor** vs `c` (`0.76x`, 9.45 ms vs BuildLang 12.43 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 14: Hybrid Rendering / Voxel+Polygon Ray-March + Octa-Impostor** vs `rust` (`0.98x`, 12.15 ms vs BuildLang 12.43 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 15: Hyperdimensional ML / Bit-Packed VSA & Kanerva SDM** vs `c` (`1.04x`, 11.05 ms vs BuildLang 10.60 ms): Within 5% parity with native reference; candidate for further MIR loop/strength-reduction tuning.
- **Lane 15: Hyperdimensional ML / Bit-Packed VSA & Kanerva SDM** vs `rust` (`0.94x`, 9.98 ms vs BuildLang 10.60 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.

## Reproducing

Run the pure BuildLang 15-category harness (zero Python required) or the standard industry suite under `reproduce/`:

```bash
# Pure BuildLang 15-category harness (compiles and runs all 14 executable lanes + Lane 7 cert/build-hash)
buildc benchmarks/categorical_2026_12/run_benchmarks.bld -O 2 -o benchmarks/categorical_2026_12/build/run_benchmarks
./benchmarks/categorical_2026_12/build/run_benchmarks buildc 11 linux

# Or run the standard PolyBench/C 4.2.1 + CLBG + TPC-H + Stage0->Stage1->Stage2 suite
bash reproduce/run_independent.sh
```
