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
| Lane 1: Systems / FSM & Contract Audit | PASS (0-ULP) | **15.96** | 13.33 (0.83x) | 15.01 (0.94x) | 57.66 (3.61x) | 1440.56 (90.26x) | n/a |
| Lane 2: Numeric / 0-ULP Q16.16 Math | PASS (0-ULP) | **14.81** | 13.81 (0.93x) | 14.27 (0.96x) | 84.92 (5.73x) | 944.45 (63.77x) | n/a |
| Lane 3: Data / BuildDB / WAND Top-K Retrieval | PASS (0-ULP) | **30.47** | n/a | n/a | 85.85 (2.82x) | 541.68 (17.78x) | 462.96 (15.19x) |
| Lane 4: Cryptography / PQC ML-KEM NTT/INTT | PASS (0-ULP) | **12.67** | 10.72 (0.85x) | 11.70 (0.92x) | 83.37 (6.58x) | 917.94 (72.44x) | n/a |
| Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG | PASS (0-ULP) | **11.57** | 9.30 (0.80x) | 10.43 (0.90x) | 60.55 (5.23x) | 501.03 (43.30x) | n/a |
| Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2) | PASS (0-ULP) | **95.00** | 93.91 (0.99x) | 94.15 (0.99x) | 147.21 (1.55x) | 1558.74 (16.41x) | n/a |

## Detailed Per-Lane Metrics (p50, p95, Throughput)

### Lane 1: Systems / FSM & Contract Audit
- **Workload:** 4,000,000 deterministic 8-state protocol FSM + contract invariant events
- **Verified Output:** `2715460 1284540 5 9998 503712205` (SHA-256: `4a35d21d6a6ecf47...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (events/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 15.96 | 16.50 | 250,635,989 | 1.00x | 65,761 |
| `c` | 13.33 | 14.34 | 300,093,029 | 0.83x | 64,404 |
| `rust` | 15.01 | 15.23 | 266,496,110 | 0.94x | 133,120 |
| `nodejs` | 57.66 | 61.38 | 69,367,370 | 3.61x | n/a |
| `python` | 1440.56 | 1477.55 | 2,776,697 | 90.26x | n/a |

### Lane 2: Numeric / 0-ULP Q16.16 Math
- **Workload:** 500,000 x 4 Q16.16 fixed-point ops (exp2, sin, atan2, rsqrt; 2,000,000 total calls)
- **Verified Output:** `1123105400 2120927044 134606517 1891851703` (SHA-256: `0db15dd8d86ca9c9...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (math-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 14.81 | 15.52 | 135,047,536 | 1.00x | 66,273 |
| `c` | 13.81 | 14.25 | 144,807,912 | 0.93x | 64,404 |
| `rust` | 14.27 | 14.69 | 140,123,730 | 0.96x | 133,632 |
| `nodejs` | 84.92 | 86.77 | 23,551,772 | 5.73x | n/a |
| `python` | 944.45 | 958.85 | 2,117,631 | 63.77x | n/a |

### Lane 3: Data / BuildDB / WAND Top-K Retrieval
- **Workload:** 400 3-term top-10 queries over 209,838 postings (128 terms, 20,000 docs)
- **Verified Output:** `209838 1754245431` (SHA-256: `88b8c79d147d058c...`, parity across all 4 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (queries/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 30.47 | 31.21 | 13,127 | 1.00x | 70,954 |
| `sqlite3` | 462.96 | 472.76 | 864 | 15.19x | n/a |
| `nodejs` | 85.85 | 88.41 | 4,660 | 2.82x | n/a |
| `python` | 541.68 | 545.49 | 738 | 17.78x | n/a |

### Lane 4: Cryptography / PQC ML-KEM NTT/INTT
- **Workload:** 2,000 ML-KEM (q=3329, n=256) forward NTT + inverse INTT roundtrips with verification
- **Verified Output:** `2000 1012819743` (SHA-256: `ac3b8cb0213a5bae...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (roundtrips/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 12.67 | 13.19 | 157,837 | 1.00x | 68,049 |
| `c` | 10.72 | 11.11 | 186,510 | 0.85x | 64,916 |
| `rust` | 11.70 | 12.83 | 170,968 | 0.92x | 134,656 |
| `nodejs` | 83.37 | 86.27 | 23,989 | 6.58x | n/a |
| `python` | 917.94 | 930.52 | 2,179 | 72.44x | n/a |

### Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG
- **Workload:** 500,000 3D Q16.16 octa-hull culling + smooth-min CSG SDF evaluations
- **Verified Output:** `440128 29310 690410035` (SHA-256: `9df7a8edac3e911e...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (samples/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 11.57 | 15.03 | 43,210,357 | 1.00x | 66,412 |
| `c` | 9.30 | 10.62 | 53,776,162 | 0.80x | 64,404 |
| `rust` | 10.43 | 11.43 | 47,923,476 | 0.90x | 134,656 |
| `nodejs` | 60.55 | 66.66 | 8,257,011 | 5.23x | n/a |
| `python` | 501.03 | 512.99 | 997,942 | 43.30x | n/a |

### Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)
- **Workload:** 400 recurrent steps x 256x256 2-bit packed ternary shift-add matvec (26.2M MACs)
- **Verified Output:** `412941153` (SHA-256: `f16e1b0ebda3afa3...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (ternary-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 95.00 | 98.75 | 275,938,148 | 1.00x | 66,816 |
| `c` | 93.91 | 97.17 | 279,138,808 | 0.99x | 63,920 |
| `rust` | 94.15 | 99.70 | 278,427,853 | 0.99x | 134,144 |
| `nodejs` | 147.21 | 152.17 | 178,071,472 | 1.55x | n/a |
| `python` | 1558.74 | 1601.85 | 16,817,650 | 16.41x | n/a |

## Lane 7: Determinism, Superopt & Binary Footprint

| Kernel | Superopt Rewrites | Op Cost (Before -> After) | Cost Reduction | Cert Verified | 3-Run `build-hash` | BuildLang (bytes) | Rust (bytes) | Rust / BuildLang Size |
| :--- | ---: | ---: | ---: | :--- | :--- | ---: | ---: | ---: |
| `lane1_fsm_audit` | 0 | 0 -> 0 | 0.0% | PASS | PASS (3/3) | 65,761 | 133,120 | 2.02x |
| `lane2_q16_math` | 4 | 12 -> 4 | 66.7% | PASS | PASS (3/3) | 66,273 | 133,632 | 2.02x |
| `lane3_wand_retrieval` | 8 | 16 -> 1 | 93.8% | PASS | PASS (3/3) | 70,954 | n/a | n/a |
| `lane4_pqc_ntt` | 11 | 20 -> 2 | 90.0% | PASS | PASS (3/3) | 68,049 | 134,656 | 1.98x |
| `lane5_sdf_octahull` | 2 | 6 -> 1 | 83.3% | PASS | PASS (3/3) | 66,412 | 134,656 | 2.03x |
| `lane6_ternary_matvec` | 5 | 15 -> 2 | 86.7% | PASS | PASS (3/3) | 66,816 | 134,144 | 2.01x |

- **Aggregate Superopt Reduction:** `30` certified e-graph rewrites, MIR op cost `69 -> 10` (`-85.5%`), `6/6` certificates independently verified by `buildc verify-cert`.
- **Aggregate Determinism:** `6/6` kernels achieved 3/3 byte-identical emitted C (`buildc build-hash --runs 3`).
- **Aggregate Binary Footprint (5 shared compiled lanes):** BuildLang mean `66,662` bytes vs Rust mean `134,042` bytes (`2.01x` smaller binaries for BuildLang vs `rustc -C opt-level=3`; C `gcc -O3` mean `64,410` bytes).

## Compiler Optimization Targets for `buildc`

- **Lane 1: Systems / FSM & Contract Audit** vs `c` (`0.83x`, 13.33 ms vs BuildLang 15.96 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 1: Systems / FSM & Contract Audit** vs `rust` (`0.94x`, 15.01 ms vs BuildLang 15.96 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 2: Numeric / 0-ULP Q16.16 Math** vs `c` (`0.93x`, 13.81 ms vs BuildLang 14.81 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 2: Numeric / 0-ULP Q16.16 Math** vs `rust` (`0.96x`, 14.27 ms vs BuildLang 14.81 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 4: Cryptography / PQC ML-KEM NTT/INTT** vs `c` (`0.85x`, 10.72 ms vs BuildLang 12.67 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 4: Cryptography / PQC ML-KEM NTT/INTT** vs `rust` (`0.92x`, 11.70 ms vs BuildLang 12.67 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG** vs `c` (`0.80x`, 9.30 ms vs BuildLang 11.57 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG** vs `rust` (`0.90x`, 10.43 ms vs BuildLang 11.57 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)** vs `c` (`0.99x`, 93.91 ms vs BuildLang 95.00 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)** vs `rust` (`0.99x`, 94.15 ms vs BuildLang 95.00 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.

## Reproducing

```bash
cd benchmarks/categorical_2026_12
python run_benchmarks.py --warmup 2 --runs 11
```
