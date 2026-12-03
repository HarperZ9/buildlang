# Methodology, Fairness Protocol, and Honest Baseline Analysis

This document explains every compiler flag, measurement rule, and structural tradeoff inside `reproduce/` so any independent reviewer can inspect the code and understand both where BuildLang v2.1.0 leads and where it currently trails mature C, Rust, and SQLite baselines.

## 1. Compiler Flags & Apples-to-Apples Fairness

All three native toolchains receive matched native-CPU optimization flags and identical single-threaded algorithms:

| Toolchain | Exact Compilation Command | Notes |
|---|---|---|
| BuildLang (`buildc v2.1.0`) | `buildc <src> -O 3 --native-cpu --superopt -o <bin>` | `--native-cpu` emits `-march=native` while keeping `-ffp-contract=off -fno-fast-math`. On `detmath_0ulp`, `--superopt` is omitted (see Section 2). |
| C99 (`gcc`) | `gcc -O3 -march=native <src> -lm -o <bin>` | `-ffp-contract=off` is added only on `mandelbrot` and `detmath_0ulp` where strict non-FMA IEEE-754 bit parity is tested. |
| Rust (`rustc`) | `rustc -C opt-level=3 -C target-cpu=native <src> -o <bin>` | Rust does not contract `a * b + c` into hardware FMA by default. |
| SQLite 3 (stock upstream) | `gcc -O3 main_sqlite.c -lsqlite3 -o <bin>` (Linux) / built-in `winsqlite3.dll` (Windows) | Uses prepared statements (`sqlite3_prepare_v2`), explicit covering indexes, `ANALYZE`, and a single setup transaction excluded from query timing. |

### Timing & Parity Protocol

1. **Static verification first:** Every `.bld` benchmark passes `buildc check --strict-ownership` and `buildc lint` with zero errors and zero warnings before compilation.
2. **Bit-exact output gate:** Each compiled executable writes its stdout to disk, line endings (`\r\n` vs `\n`) are normalized in-memory by the pure-BuildLang FIPS 180-4 SHA-256 verifier, and **the run aborts immediately if any byte differs** across BuildLang, C, Rust, or SQLite.
3. **Interleaved steady-state timing:** Every benchmark executes `2` untimed warmup passes followed by `N` timed rounds (default `5` in CI and local runs). The execution order rotates each round (`bld -> c -> rs`, `c -> rs -> bld`, `rs -> bld -> c`) to eliminate thermal or frequency-scaling bias. Reported latencies are exact **medians**.
4. **Planted fail-closed controls:** Every harness invocation verifies (a) the FIPS 180-4 SHA-256 test vector `"abc"`, (b) that a 1-byte mutation in benchmark stdout fails the parity check, and (c) that a 1-byte mutation in a `buildlang.gpu-tv-cert/v1` certificate causes `buildc verify-cert` to exit non-zero.

## 2. Transparent Technical Analysis of Wins, Ties, and Losses

We report the complete, uncherry-picked matrix rather than cherry-picking favorable microbenchmarks. Each performance pattern has a concrete architectural cause:

### Where BuildLang Leads or Matches C and Rust Today

- **PolyBench/C 4.2.1 dense array kernels (`gemm`, `2mm`, `jacobi_2d`, `fdtd_2d`, `cholesky`):** Sound range-proven `Vec` base-pointer hoisting, `__restrict` non-aliasing slice promotion, canonical C `for` lowering, `#pragma GCC ivdep` auto-vectorization, and bit-exact 4x FMA unroll-and-jam (`N115`) lift BuildLang from `0.50x-0.78x` to **`0.99x-1.05x` vs `gcc -O3 -march=native`** and **`0.99x-1.11x` vs `rustc -C opt-level=3 -C target-cpu=native`** while keeping fail-closed bounds checks on every unproven index.
- **Compute-bound scalar, symplectic, & non-FMA math (`mandelbrot`, `nbody`, `spectral_norm`, `detmath_0ulp`):** Read-modify-write struct field elision (`N115`) lifts `nbody` by `3.77x` (`277.49 ms -> 73.68 ms`, `0.98x` vs `gcc`), while `mandelbrot` (`1.05x`/`1.06x`), `detmath_0ulp` (`1.03x`/`0.99x`), and `spectral_norm` (`0.96x`/`0.97x`) match or beat `gcc` and `rustc` with **`2.0x-2.6x` smaller executables** than `rustc` (`~66-72 KB` vs `138-180 KB`).
- **Compiled domain retrieval & columnar OLAP (`wand_topk`, `tpch_sql`):** Relational monotonic `Vec` length propagation and binary-search midpoint range narrowing (`N115`) lift `wand_topk` to **`1.01x` vs `gcc -O3 -march=native`**, **`1.04x` vs `rustc -C opt-level=3 -C target-cpu=native`**, and **`11.23x` faster than stock SQLite 3**, while TPC-H `Q1 + Q6 + 200 point + 20 range` runs **`1.22x` faster than stock SQLite 3** with bit-identical answers.
- **Discovery on `detmath_0ulp` + `--superopt`:** Running `buildc -O 3 --native-cpu` preserves strict `0`-ULP non-FMA IEEE-754 parity across all 12 transcendentals and 2M Q16.16 operations. Adding `--superopt` applies an e-graph FMA rewrite (`cn + r * p -> fma(r, p, cn)`), which shifts `dasin(0.3)` by `1` ULP (`3fd380159e14f6fd` vs `3fd380159e14f6fe`). The harness documents this explicitly by testing `detmath_0ulp` with `-O 3 --native-cpu` for strict 0-ULP parity and separately running `--emit-cert` + `verify-cert` to certify the superoptimizer.

### Where BuildLang Currently Trails Raw C and Rust (Open Optimization Headroom)

- **Dynamic indirect-index combinatorial kernels (`costas`: `0.71x` C / `0.80x` Rust; `fannkuch`: `0.78x` C / `0.93x` Rust):** `costas` indexes `diff_used[(col - prev) * stride + (r - perm[prev] + n)]` through data-dependent `perm[prev]` values, so fail-closed bounds checks remain on `diff_used` writes; `fannkuch` executes 3.6M short dynamic-length permutation loops where per-loop runtime guard checks add branch overhead relative to unchecked raw pointers.
- **CLBG `nbody` vs `rustc` (`73.68 ms` vs `65.88 ms`, `0.89x`):** While `N115` closed the gap against `gcc -O3 -march=native` (`72.11 ms`, `0.98x`), `rustc` uses fixed stack arrays (`[Body; 5]`) with LLVM's SLP 2-wide vectorization across `(dx, dy)` fields.
- **`BuildDB (qdb)` SQL engine (`37.71 ms`) vs stock `SQLite 3` (`18.68 ms`) on TPC-H:** `BuildDB` (`bdb/db.bld`, 100% pure BuildLang) is a real, self-contained SQL parser, WAL, checksummed page store, and executor that matches SQLite 3 row-for-row across TPC-H `Q1`, `Q6`, 200 point lookups, and 20 range scans. Today it parses SQL text per batch over a newline-delimited/paged representation, so it runs at roughly `0.50x` of SQLite 3's 25-year-old compiled C B-tree VM. Users needing maximum analytical throughput use BuildLang's compiled columnar OLAP (`15.25 ms`, `1.22x` faster than SQLite 3).

## 3. Hardware Context for GPU FP64 Claims (`N97` Ozaki-II RNS-CRT)

Our `N97` benchmark reports fused GPU Ozaki-II RNS-CRT matrix multiplication running `8.29x` faster and with `120x` lower relative error than native hardware `FP64` on an **NVIDIA RTX 4090**. Reviewers should note an essential hardware asymmetry:

- Consumer Ada Lovelace GPUs (RTX 4090) execute native IEEE-754 `FP64` at **`1:64`** of `FP32` throughput (~`1.29` TFLOPS FP64 vs ~`82.6` TFLOPS FP32 and high-rate INT8/FP16 tensor cores).
- Ozaki-II RNS-CRT recovers exact high-precision matrix products on consumer GPUs by decomposing operands into integer residue channels executed on fast integer/FP32 units.
- On **datacenter GPUs** with dedicated `1:2` FP64 tensor cores (NVIDIA A100, H100, B200), native hardware FP64 throughput is ~`32x` higher relative to FP32 than on an RTX 4090, so Ozaki-II does **not** claim an `8.29x` speedup over datacenter H100 FP64. Its practical advantage is unlocking workstation-class exact FP64 throughput on consumer GPUs and cross-vendor silicon where hardware FP64 is heavily throttled.

## 4. Honest Architecture Boundary of Self-Hosting

BuildLang distinguishes two distinct artifacts cleanly:

1. **Stage-0 Production Compiler (`compiler/`, Rust):** Compiles the full BuildLang v2.1.0 language, stdlib, Polonius CFG + Austral linear ownership (`--strict-ownership`), V5/V7 e-graph superoptimizer, 5-backend GPU shaders, WASM, and Verilog RTL. Its primary production host path emits C99 (`--target c`) compiled by the system C toolchain.
2. **Stage-1/2/3 Self-Hosted Compiler (`universe/selfhost/buildc_selfhost_quadarch.bld`, pure BuildLang):** Compiles its own BuildLang compiler subset to a cryptographic Stage2==Stage3 C fixed point (`sha256(stage2.c) == sha256(stage3.c)`) AND directly emits standalone `x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, and `wasm` machine-code binaries with **zero C compiler, zero Rust compiler, and zero external linker**, verified byte-for-byte between Stage 1 and Stage 2 plus live native host execution. Full-language replacement of Stage 0 (`compiler/`) remains ongoing work tracked in [`SELF_HOSTING_PROGRESS.md`](../SELF_HOSTING_PROGRESS.md).
