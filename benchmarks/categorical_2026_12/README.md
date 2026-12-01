# BuildLang 2.0.0 Cross-Language Categorical Benchmark Suite (2026-12)

Reproducible, apples-to-apples cross-language benchmark suite comparing `BuildLang 2.0.0 (-O 3 --superopt --emit-cert)` against local toolchains (`C` via `gcc -O3`, `Rust` via `rustc -C opt-level=3`, `Node.js`, `Python`, and `SQLite3`) across 7 core functional lanes.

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

## Summary: Lanes 1-6 (Measured p50 Wall Time, Speedup vs BuildLang)

Ratio is `other_p50 / buildlang_p50` (`>1.00x` means BuildLang finished faster; `<1.00x` means the reference toolchain finished faster).

| Lane | Parity | BuildLang p50 (ms) | C (gcc -O3) p50 (ms) | Rust (-O3) p50 (ms) | Node.js p50 (ms) | Python p50 (ms) | SQLite3 p50 (ms) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| Lane 1: Systems / FSM & Contract Audit | PASS (0-ULP) | **16.58** | 13.80 (0.83x) | 15.22 (0.92x) | 57.98 (3.50x) | 1443.24 (87.06x) | n/a |
| Lane 2: Numeric / 0-ULP Q16.16 Math | PASS (0-ULP) | **16.80** | 14.23 (0.85x) | 14.51 (0.86x) | 86.49 (5.15x) | 957.27 (56.99x) | n/a |
| Lane 3: Data / BuildDB / WAND Top-K Retrieval | PASS (0-ULP) | **33.40** | n/a | n/a | 88.82 (2.66x) | 545.86 (16.34x) | 465.07 (13.92x) |
| Lane 4: Cryptography / PQC ML-KEM NTT/INTT | PASS (0-ULP) | **16.12** | 11.56 (0.72x) | 12.93 (0.80x) | 85.95 (5.33x) | 920.69 (57.12x) | n/a |
| Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG | PASS (0-ULP) | **11.08** | 8.60 (0.78x) | 10.15 (0.92x) | 60.85 (5.49x) | 469.32 (42.37x) | n/a |
| Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2) | PASS (0-ULP) | **114.04** | 91.19 (0.80x) | 92.36 (0.81x) | 143.19 (1.26x) | 1483.22 (13.01x) | n/a |

## Detailed Per-Lane Metrics (p50, p95, Throughput)

### Lane 1: Systems / FSM & Contract Audit
- **Workload:** 4,000,000 deterministic 8-state protocol FSM + contract invariant events
- **Verified Output:** `2715460 1284540 5 9998 503712205` (SHA-256: `4a35d21d6a6ecf47...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (events/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 16.58 | 17.29 | 241,301,095 | 1.00x | 65,761 |
| `c` | 13.80 | 14.37 | 289,846,672 | 0.83x | 64,404 |
| `rust` | 15.22 | 15.56 | 262,843,176 | 0.92x | 133,120 |
| `nodejs` | 57.98 | 60.82 | 68,994,066 | 3.50x | n/a |
| `python` | 1443.24 | 1463.37 | 2,771,544 | 87.06x | n/a |

### Lane 2: Numeric / 0-ULP Q16.16 Math
- **Workload:** 500,000 x 4 Q16.16 fixed-point ops (exp2, sin, atan2, rsqrt; 2,000,000 total calls)
- **Verified Output:** `1123105400 2120927044 134606517 1891851703` (SHA-256: `0db15dd8d86ca9c9...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (math-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 16.80 | 17.12 | 119,063,210 | 1.00x | 66,414 |
| `c` | 14.23 | 14.71 | 140,582,716 | 0.85x | 64,404 |
| `rust` | 14.51 | 14.81 | 137,856,877 | 0.86x | 133,632 |
| `nodejs` | 86.49 | 89.87 | 23,124,462 | 5.15x | n/a |
| `python` | 957.27 | 970.38 | 2,089,265 | 56.99x | n/a |

### Lane 3: Data / BuildDB / WAND Top-K Retrieval
- **Workload:** 400 3-term top-10 queries over 209,838 postings (128 terms, 20,000 docs)
- **Verified Output:** `209838 1754245431` (SHA-256: `88b8c79d147d058c...`, parity across all 4 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (queries/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 33.40 | 34.66 | 11,976 | 1.00x | 69,666 |
| `sqlite3` | 465.07 | 470.80 | 860 | 13.92x | n/a |
| `nodejs` | 88.82 | 92.77 | 4,503 | 2.66x | n/a |
| `python` | 545.86 | 557.95 | 733 | 16.34x | n/a |

### Lane 4: Cryptography / PQC ML-KEM NTT/INTT
- **Workload:** 2,000 ML-KEM (q=3329, n=256) forward NTT + inverse INTT roundtrips with verification
- **Verified Output:** `2000 1012819743` (SHA-256: `ac3b8cb0213a5bae...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (roundtrips/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 16.12 | 16.64 | 124,075 | 1.00x | 68,119 |
| `c` | 11.56 | 12.37 | 172,942 | 0.72x | 64,916 |
| `rust` | 12.93 | 14.21 | 154,642 | 0.80x | 134,656 |
| `nodejs` | 85.95 | 88.64 | 23,269 | 5.33x | n/a |
| `python` | 920.69 | 933.62 | 2,172 | 57.12x | n/a |

### Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG
- **Workload:** 500,000 3D Q16.16 octa-hull culling + smooth-min CSG SDF evaluations
- **Verified Output:** `440128 29310 690410035` (SHA-256: `9df7a8edac3e911e...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (samples/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 11.08 | 11.93 | 45,138,168 | 1.00x | 66,412 |
| `c` | 8.60 | 9.36 | 58,146,296 | 0.78x | 64,404 |
| `rust` | 10.15 | 11.04 | 49,242,163 | 0.92x | 134,656 |
| `nodejs` | 60.85 | 66.01 | 8,216,306 | 5.49x | n/a |
| `python` | 469.32 | 479.15 | 1,065,364 | 42.37x | n/a |

### Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)
- **Workload:** 400 recurrent steps x 256x256 2-bit packed ternary shift-add matvec (26.2M MACs)
- **Verified Output:** `412941153` (SHA-256: `f16e1b0ebda3afa3...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (ternary-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 114.04 | 115.75 | 229,870,221 | 1.00x | 66,958 |
| `c` | 91.19 | 92.03 | 287,460,345 | 0.80x | 63,920 |
| `rust` | 92.36 | 93.08 | 283,841,405 | 0.81x | 134,144 |
| `nodejs` | 143.19 | 145.34 | 183,076,283 | 1.26x | n/a |
| `python` | 1483.22 | 1495.74 | 17,674,001 | 13.01x | n/a |

## Lane 7: Determinism, Superopt & Binary Footprint

| Kernel | Superopt Rewrites | Op Cost (Before -> After) | Cost Reduction | Cert Verified | 3-Run `build-hash` | BuildLang (bytes) | Rust (bytes) | Rust / BuildLang Size |
| :--- | ---: | ---: | ---: | :--- | :--- | ---: | ---: | ---: |
| `lane1_fsm_audit` | 0 | 0 -> 0 | 0.0% | PASS | PASS (3/3) | 65,761 | 133,120 | 2.02x |
| `lane2_q16_math` | 4 | 12 -> 4 | 66.7% | PASS | PASS (3/3) | 66,414 | 133,632 | 2.01x |
| `lane3_wand_retrieval` | 8 | 16 -> 1 | 93.8% | PASS | PASS (3/3) | 69,666 | n/a | n/a |
| `lane4_pqc_ntt` | 11 | 20 -> 2 | 90.0% | PASS | PASS (3/3) | 68,119 | 134,656 | 1.98x |
| `lane5_sdf_octahull` | 2 | 6 -> 1 | 83.3% | PASS | PASS (3/3) | 66,412 | 134,656 | 2.03x |
| `lane6_ternary_matvec` | 5 | 15 -> 2 | 86.7% | PASS | PASS (3/3) | 66,958 | 134,144 | 2.00x |

- **Aggregate Superopt Reduction:** `30` certified e-graph rewrites, MIR op cost `69 -> 10` (`-85.5%`), `6/6` certificates independently verified by `buildc verify-cert`.
- **Aggregate Determinism:** `6/6` kernels achieved 3/3 byte-identical emitted C (`buildc build-hash --runs 3`).
- **Aggregate Binary Footprint (5 shared compiled lanes):** BuildLang mean `66,733` bytes vs Rust mean `134,042` bytes (`2.01x` smaller binaries for BuildLang vs `rustc -C opt-level=3`; C `gcc -O3` mean `64,410` bytes).

## Compiler Optimization Targets for `buildc`

- **Lane 1: Systems / FSM & Contract Audit** vs `c` (`0.83x`, 13.80 ms vs BuildLang 16.58 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 1: Systems / FSM & Contract Audit** vs `rust` (`0.92x`, 15.22 ms vs BuildLang 16.58 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 2: Numeric / 0-ULP Q16.16 Math** vs `c` (`0.85x`, 14.23 ms vs BuildLang 16.80 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 2: Numeric / 0-ULP Q16.16 Math** vs `rust` (`0.86x`, 14.51 ms vs BuildLang 16.80 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 4: Cryptography / PQC ML-KEM NTT/INTT** vs `c` (`0.72x`, 11.56 ms vs BuildLang 16.12 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 4: Cryptography / PQC ML-KEM NTT/INTT** vs `rust` (`0.80x`, 12.93 ms vs BuildLang 16.12 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG** vs `c` (`0.78x`, 8.60 ms vs BuildLang 11.08 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG** vs `rust` (`0.92x`, 10.15 ms vs BuildLang 11.08 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)** vs `c` (`0.80x`, 91.19 ms vs BuildLang 114.04 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)** vs `rust` (`0.81x`, 92.36 ms vs BuildLang 114.04 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.

## Reproducing

```bash
cd benchmarks/categorical_2026_12
python run_benchmarks.py --warmup 2 --runs 11
```
