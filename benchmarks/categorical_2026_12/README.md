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
| Lane 1: Systems / FSM & Contract Audit | PASS (0-ULP) | **16.76** | 14.14 (0.84x) | 15.50 (0.93x) | 60.80 (3.63x) | 1468.84 (87.64x) | n/a |
| Lane 2: Numeric / 0-ULP Q16.16 Math | PASS (0-ULP) | **15.46** | 14.56 (0.94x) | 14.57 (0.94x) | 87.21 (5.64x) | 950.90 (61.52x) | n/a |
| Lane 3: Data / BuildDB / WAND Top-K Retrieval | PASS (0-ULP) | **30.84** | n/a | n/a | 90.43 (2.93x) | 552.60 (17.92x) | 483.50 (15.68x) |
| Lane 4: Cryptography / PQC ML-KEM NTT/INTT | PASS (0-ULP) | **12.23** | 11.03 (0.90x) | 12.07 (0.99x) | 85.95 (7.03x) | 924.61 (75.60x) | n/a |
| Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG | PASS (0-ULP) | **10.83** | 8.82 (0.81x) | 10.25 (0.95x) | 60.83 (5.62x) | 475.53 (43.92x) | n/a |
| Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2) | PASS (0-ULP) | **89.66** | 91.09 (1.02x) | 91.94 (1.02x) | 142.54 (1.59x) | 1488.71 (16.60x) | n/a |

## Detailed Per-Lane Metrics (p50, p95, Throughput)

### Lane 1: Systems / FSM & Contract Audit
- **Workload:** 4,000,000 deterministic 8-state protocol FSM + contract invariant events
- **Verified Output:** `2715460 1284540 5 9998 503712205` (SHA-256: `4a35d21d6a6ecf47...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (events/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 16.76 | 17.92 | 238,670,604 | 1.00x | 64,828 |
| `c` | 14.14 | 14.85 | 282,903,436 | 0.84x | 64,404 |
| `rust` | 15.50 | 17.20 | 258,127,800 | 0.93x | 133,120 |
| `nodejs` | 60.80 | 65.60 | 65,794,668 | 3.63x | n/a |
| `python` | 1468.84 | 1484.51 | 2,723,235 | 87.64x | n/a |

### Lane 2: Numeric / 0-ULP Q16.16 Math
- **Workload:** 500,000 x 4 Q16.16 fixed-point ops (exp2, sin, atan2, rsqrt; 2,000,000 total calls)
- **Verified Output:** `1123105400 2120927044 134606517 1891851703` (SHA-256: `0db15dd8d86ca9c9...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (math-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 15.46 | 16.19 | 129,399,586 | 1.00x | 66,068 |
| `c` | 14.56 | 15.22 | 137,313,597 | 0.94x | 64,404 |
| `rust` | 14.57 | 15.07 | 137,285,320 | 0.94x | 133,632 |
| `nodejs` | 87.21 | 89.15 | 22,933,597 | 5.64x | n/a |
| `python` | 950.90 | 978.77 | 2,103,276 | 61.52x | n/a |

### Lane 3: Data / BuildDB / WAND Top-K Retrieval
- **Workload:** 400 3-term top-10 queries over 209,838 postings (128 terms, 20,000 docs)
- **Verified Output:** `209838 1754245431` (SHA-256: `88b8c79d147d058c...`, parity across all 4 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (queries/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 30.84 | 34.65 | 12,970 | 1.00x | 70,413 |
| `sqlite3` | 483.50 | 497.00 | 827 | 15.68x | n/a |
| `nodejs` | 90.43 | 96.26 | 4,423 | 2.93x | n/a |
| `python` | 552.60 | 559.96 | 724 | 17.92x | n/a |

### Lane 4: Cryptography / PQC ML-KEM NTT/INTT
- **Workload:** 2,000 ML-KEM (q=3329, n=256) forward NTT + inverse INTT roundtrips with verification
- **Verified Output:** `2000 1012819743` (SHA-256: `ac3b8cb0213a5bae...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (roundtrips/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 12.23 | 12.54 | 163,527 | 1.00x | 67,277 |
| `c` | 11.03 | 11.82 | 181,398 | 0.90x | 64,916 |
| `rust` | 12.07 | 12.67 | 165,634 | 0.99x | 134,656 |
| `nodejs` | 85.95 | 87.89 | 23,269 | 7.03x | n/a |
| `python` | 924.61 | 941.94 | 2,163 | 75.60x | n/a |

### Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG
- **Workload:** 500,000 3D Q16.16 octa-hull culling + smooth-min CSG SDF evaluations
- **Verified Output:** `440128 29310 690410035` (SHA-256: `9df7a8edac3e911e...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (samples/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 10.83 | 11.08 | 46,184,683 | 1.00x | 65,852 |
| `c` | 8.82 | 9.61 | 56,677,133 | 0.81x | 64,404 |
| `rust` | 10.25 | 10.72 | 48,789,056 | 0.95x | 134,656 |
| `nodejs` | 60.83 | 63.34 | 8,219,696 | 5.62x | n/a |
| `python` | 475.53 | 487.89 | 1,051,459 | 43.92x | n/a |

### Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)
- **Workload:** 400 recurrent steps x 256x256 2-bit packed ternary shift-add matvec (26.2M MACs)
- **Verified Output:** `412941153` (SHA-256: `f16e1b0ebda3afa3...`, parity across all 5 toolchains)

| Toolchain | p50 (ms) | p95 (ms) | Throughput (ternary-ops/s) | Ratio vs BuildLang | Binary (bytes) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `buildlang` | 89.66 | 92.21 | 292,371,402 | 1.00x | 66,244 |
| `c` | 91.09 | 92.94 | 287,778,124 | 1.02x | 63,920 |
| `rust` | 91.94 | 94.56 | 285,114,538 | 1.02x | 134,144 |
| `nodejs` | 142.54 | 147.41 | 183,905,724 | 1.59x | n/a |
| `python` | 1488.71 | 1517.76 | 17,608,766 | 16.60x | n/a |

## Lane 7: Determinism, Superopt & Binary Footprint

| Kernel | Superopt Rewrites | Op Cost (Before -> After) | Cost Reduction | Cert Verified | 3-Run `build-hash` | BuildLang (bytes) | Rust (bytes) | Rust / BuildLang Size |
| :--- | ---: | ---: | ---: | :--- | :--- | ---: | ---: | ---: |
| `lane1_fsm_audit` | 0 | 0 -> 0 | 0.0% | PASS | PASS (3/3) | 64,828 | 133,120 | 2.05x |
| `lane2_q16_math` | 4 | 12 -> 4 | 66.7% | PASS | PASS (3/3) | 66,068 | 133,632 | 2.02x |
| `lane3_wand_retrieval` | 8 | 16 -> 1 | 93.8% | PASS | PASS (3/3) | 70,413 | n/a | n/a |
| `lane4_pqc_ntt` | 11 | 20 -> 2 | 90.0% | PASS | PASS (3/3) | 67,277 | 134,656 | 2.00x |
| `lane5_sdf_octahull` | 2 | 6 -> 1 | 83.3% | PASS | PASS (3/3) | 65,852 | 134,656 | 2.04x |
| `lane6_ternary_matvec` | 5 | 15 -> 2 | 86.7% | PASS | PASS (3/3) | 66,244 | 134,144 | 2.02x |

- **Aggregate Superopt Reduction:** `30` certified e-graph rewrites, MIR op cost `69 -> 10` (`-85.5%`), `6/6` certificates independently verified by `buildc verify-cert`.
- **Aggregate Determinism:** `6/6` kernels achieved 3/3 byte-identical emitted C (`buildc build-hash --runs 3`).
- **Aggregate Binary Footprint (5 shared compiled lanes):** BuildLang mean `66,054` bytes vs Rust mean `134,042` bytes (`2.03x` smaller binaries for BuildLang vs `rustc -C opt-level=3`; C `gcc -O3` mean `64,410` bytes).

## Compiler Optimization Targets for `buildc`

- **Lane 1: Systems / FSM & Contract Audit** vs `c` (`0.84x`, 14.14 ms vs BuildLang 16.76 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 1: Systems / FSM & Contract Audit** vs `rust` (`0.93x`, 15.50 ms vs BuildLang 16.76 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 2: Numeric / 0-ULP Q16.16 Math** vs `c` (`0.94x`, 14.56 ms vs BuildLang 15.46 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 2: Numeric / 0-ULP Q16.16 Math** vs `rust` (`0.94x`, 14.57 ms vs BuildLang 15.46 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 4: Cryptography / PQC ML-KEM NTT/INTT** vs `c` (`0.90x`, 11.03 ms vs BuildLang 12.23 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 4: Cryptography / PQC ML-KEM NTT/INTT** vs `rust` (`0.99x`, 12.07 ms vs BuildLang 12.23 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG** vs `c` (`0.81x`, 8.82 ms vs BuildLang 10.83 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG** vs `rust` (`0.95x`, 10.25 ms vs BuildLang 10.83 ms): Native reference ahead of BuildLang; inspect emitted C loop structure, Vec bounds/aliasing, and integer division/modulo lowering in buildc.
- **Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)** vs `c` (`1.02x`, 91.09 ms vs BuildLang 89.66 ms): Within 5% parity with native reference; candidate for further MIR loop/strength-reduction tuning.
- **Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)** vs `rust` (`1.02x`, 91.94 ms vs BuildLang 89.66 ms): Within 5% parity with native reference; candidate for further MIR loop/strength-reduction tuning.

## Reproducing

```bash
cd benchmarks/categorical_2026_12
python run_benchmarks.py --warmup 2 --runs 11
```
