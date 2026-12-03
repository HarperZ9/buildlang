# Latest Verified Independent Reproduction Results (v2.3.0, 2026-12-03)

This file records the exact, uncherry-picked output produced by `reproduce/verify_independent_claims.bld` (compiled and executed natively with zero Python) on `2026-12-03`. For neutral third-party runner executions with cryptographically signed GitHub OIDC attestations (`actions/attest-build-provenance`), inspect the public GitHub Actions runs of [`.github/workflows/independent-reproduction.yml`](../.github/workflows/independent-reproduction.yml) on `ubuntu-latest` and `windows-latest`.

## Environment & Protocol (Local Reference Baseline)

- Host OS & CPU: Windows 11 x86-64, Intel Core i7-13700KF
- Toolchains: `buildc 2.2.0` (`N145` PCH + `__restrict` `bl_vchk` + `<fn>__bl_rec`), `gcc 13.2.0` (`x86_64-w64-mingw32`), `rustc` (stable x86-64), stock `SQLite 3.53.4` (`winsqlite3.dll`)
- Compile speed: Warm precompiled runtime header (`.h.gch` + `-pipe`) cuts single-file C compilation by **`2.16x-2.90x`** (`1,188.1 ms -> 549.8 ms` end-to-end; `703.6 ms -> 242.9 ms` C backend step), and bounded MIR/IPA analysis compiles the `12,390`-LOC `bdb/db.bld` engine at `-O 3 --native-cpu` in **`32.2 s`**
- Protocol: `2` untimed warmups + `5` interleaved rounds (median wall time, bit-identical stdout SHA-256 parity required)
- Native flags (apples-to-apples): `buildc -O 3 --native-cpu --superopt` vs `gcc -O3 -march=native` vs `rustc -C opt-level=3 -C target-cpu=native` (`-ffp-contract=off` on gcc for `mandelbrot` and `detmath_0ulp`; `detmath_0ulp` omits `--superopt` so DETMATH stays strictly non-FMA 0-ULP)
- Ratio convention: `other_ms / bld_ms` (`>1.00x` means BuildLang finished faster; `<1.00x` means the reference compiler finished faster)

## 1. Standard Industry & Native Benchmarks (PolyBench/C 4.2.1, CLBG, Retrieval, 0-ULP)

| Suite | Benchmark | Parity (SHA-256) | BuildLang (ms) | gcc -O3 native (ms) | vs gcc | rustc -O3 native (ms) | vs rustc | Binary Size (BLD vs Rust) |
|---|---|---|---:|---:|---:|---:|---:|---|
| PolyBench 4.2.1 | `polybench_gemm` | PASS (`a6233118e0d7d331`) | **18.53** | 19.19 | **1.04x** | 20.54 | **1.11x** | 67,052 B vs 163,328 B |
| PolyBench 4.2.1 | `polybench_2mm` | PASS (`b188d5500292d9ac`) | **17.71** | 18.50 | **1.04x** | 18.73 | **1.06x** | 70,811 B vs 180,224 B |
| PolyBench 4.2.1 | `polybench_jacobi_2d` | PASS (`577b0aa62c32a587`) | **20.16** | 20.52 | **1.02x** | 21.25 | **1.05x** | 66,540 B vs 158,208 B |
| PolyBench 4.2.1 | `polybench_fdtd_2d` | PASS (`9a54aa01db545ec5`) | **19.19** | 19.27 | **1.00x** | 19.49 | **1.02x** | 68,588 B vs 161,792 B |
| PolyBench 4.2.1 | `polybench_cholesky` | PASS (`f7bd27e6a3095491`) | **21.72** | 21.79 | **1.00x** | 22.69 | **1.04x** | 67,052 B vs 157,696 B |
| CLBG | `nbody` | PASS (`0357c0f874330dc6`) | **73.20** | 71.44 | 0.98x | 66.40 | 0.91x | 69,127 B vs 167,424 B |
| CLBG | `spectral_norm` | PASS (`3d8548ca51554edc`) | **87.34** | 85.06 | 0.97x | 84.94 | 0.97x | 70,257 B vs 165,376 B |
| CLBG | `fannkuch` | PASS (`26f4debed9b9f8db`) | **168.83** | 130.64 | 0.77x | 155.69 | 0.92x | 71,969 B vs 142,848 B |
| CLBG | `mandelbrot` | PASS (`c1559946887e4b85`) | **177.71** | 186.33 | **1.05x** | 187.48 | **1.05x** | 67,636 B vs 141,824 B |
| Combinatorial | `costas` | PASS (`8f587dff0863b97c`) | **125.60** | 91.84 | 0.73x | 104.61 | 0.83x | 72,039 B vs 142,336 B |
| Retrieval | `wand_topk` | PASS (`1b284446f93fdb54`) | **33.61** | 34.25 | **1.02x** | 36.01 | **1.07x** | 68,234 B vs 138,240 B |
| Retrieval | `wand_topk` vs stock `SQLite 3` | PASS (`1b284446f93fdb54`) | **33.61** | SQLite3: 403.77 | **12.01x** | prepared C API | covering index | setup excluded |
| 0-ULP Numeric | `detmath_0ulp` | PASS (`1a87ecafcac73b67`) | **52.64** | 54.55 | **1.04x** | 52.83 | **1.00x** | 72,313 B vs 144,384 B |

See [`reproduce/METHODOLOGY_AND_BASELINES.md`](METHODOLOGY_AND_BASELINES.md) for the root-cause breakdown of each row (including range-proven `Vec` pointer hoisting, `__restrict` typed `bl_vchk` indexing, `<fn>__bl_rec` self-recursive slice splitting, RMW struct field elision, canonical `for` loops, and 4x FMA unroll-and-jam).

## 2. Standard TPC-H Analytical SQL (`Q1` + `Q6` + 200 Indexed Point + 20 Range)

| Engine | Dataset | 3-Way Parity (SHA-256) | Median Time (ms) | Notes |
|---|---|---|---:|---|
| `BuildLang` Columnar OLAP (`reproduce/tpch_sql/main.bld`) | 5,000 `lineitem` rows | PASS (`ec8aa4b58bf39e41`) | **14.84** | Compiled native columnar scan (**`1.59x` faster** than SQLite 3) |
| Stock Upstream `SQLite 3.53.4` (C API, prepared, indexed) | 5,000 `lineitem` rows | PASS (`ec8aa4b58bf39e41`) | 23.63 | Setup and `ANALYZE` excluded |
| `BuildDB (qdb)` (`bdb/db.bld`, 100% BuildLang SQL engine) | 5,000 `lineitem` rows | PASS (`ec8aa4b58bf39e41`) | **24.75** | Full SQL parser + text `.qdb` load + 4 KiB page CRC check + compound `idx_num` range scans (`1.52x` faster than v2.1.0's `37.71 ms`, `0.95x` vs SQLite 3) |

## 3. Stage 0 -> Stage 1 -> Stage 2 -> Stage 3 Self-Hosting & 5-Target Zero-C Proof

| Verification Gate | Result | Cryptographic SHA-256 |
|---|---|---|
| `stage2_quadarch.c == stage3_quadarch.c` fixed point | PASS (`326,979 B`) | `c78ecbb2ec10abcf19bcb994cf303be4c19d684aebffde1a50f669b0a329bb98` |
| Zero-C `x64-pe` Stage 1 == Stage 2 (0 gcc, 0 rustc, 0 linker) | PASS (`MZ`, `8,704 B`) | `30ed054c44256a27ac8aeeede1466e26387154613189fd4871c50a74935590e4` |
| Zero-C `x64-elf` Stage 1 == Stage 2 (0 gcc, 0 rustc, 0 linker) | PASS (`ELF`, `11,305 B`) | `31c8c22b0afdfeabf0ce31b7ef44506987d08980885e45613806bd6c00d60845` |
| Zero-C `aarch64-elf` Stage 1 == Stage 2 (0 gcc, 0 rustc, 0 linker) | PASS (`ELF`, `12,844 B`) | `f8c780a5cdbdb938cab9a13e6951baaffcce9a9c62b0c43fcfa60e58aa9276d3` |
| Zero-C `rv64-elf` Stage 1 == Stage 2 (0 gcc, 0 rustc, 0 linker) | PASS (`ELF`, `12,520 B`) | `943e6da375f908faabb065d01e2fa7f0cabcda32fa484a820f062be05dff8b51` |
| Zero-C `wasm` Stage 1 == Stage 2 (0 gcc, 0 rustc, 0 linker) | PASS (`WASM`, `2,901 B`) | `715836924b6041dffd66e8cdcdac17db3ff11be37dd5920ada138e4a8c19fbde` |
| Live Host Execution of Zero-C Stage-2 Native Binary (`s2_x64-pe.exe`) | PASS (`exit 0`) | `bb8eb0b34934bbc58ec6c3653197b081f026bc7bdc1d8ab21ecaf20c2d1393df` |

## 4. 5-Backend GPU Shader IR, Any-to-Any Rosetta Migration & Fail-Closed Controls

- Single `.bld` source (`universe/omniverse/buildlang_unified_shader_kernel_n106.bld`) emitted all 5 GPU backends:
  - `SPIR-V`: `3,556 B`, magic `0x07230203` valid (`spirv-val` Vulkan 1.0 verified in CI and Docker), SHA-256 `dadaeb603ecd37144f233bab8638c389f334a5440ed289c2c476b95edba88089`
  - `WGSL`: `1,901 B`, `GLSL`: `1,899 B`, `HLSL`: `1,678 B`, `Apple Metal MSL`: `1,717 B`
- `N145` Open-Ecosystem Any-to-Any Rosetta Migration (`buildc migrate --to <bld|rust|c|js|ts|go|bend|python|zig|verilog>` + `universe/omniverse/polyglot_exabyte_migrator_n145.bld` + `ExabytePolyglotMigrationSoundness.lean`): verified exact `COBOL` `COMP-3` scaled-cent parity (`113,581` cents), `O(1)` `8 MiB` ring-buffer exabyte checkpoint conservation, `8/8` planted negative controls rejected, and `lean --trust=0` machine-checked proofs (`0` `sorry`).
- `buildc verify-cert` PASS on `buildlang.gpu-tv-cert/v1` and `buildlang.superopt-cert/v1`; planted 1-byte stdout and certificate tamper controls rejected.
