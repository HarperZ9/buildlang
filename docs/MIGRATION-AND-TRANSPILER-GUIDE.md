# BuildLang v2.3.0 Open-Ecosystem Any-to-Any Migration, Legacy COBOL/Binary Rosetta Hub, and Peer-Comparison Guide

Migration only earns trust when there is **zero ecosystem lock-in**, **zero silent precision drift**, and **bounded memory at petabyte/exabyte scale**. BuildLang v2.3.0 serves as an **Open Polyglot Rosetta Hub** where every language is welcome both inbound and outbound:

0. **Open Any-to-Any Polyglot, COBOL/Mainframe & Exabyte Streaming Hub (`buildc migrate` + `N145`):** Ingest mixed-language repositories (`COBOL` `.cbl`/`.cob`/`.cpy`, `Fortran`, `Ada`, `PL/I`, `RPG`, `C`, `C++`, `Rust`, `Java`, `C#`, `Python`, `TypeScript`, `JavaScript`, `Go`, `Bend`, `Zig`, `Lua`, `Ruby`, `SQL`, `HLSL`/`GLSL`/`WGSL`, `Verilog`), compiled binaries (`PE64`, `ELF64`, `Mach-O`, `WASM`), and multi-terabyte/exabyte streaming datasets (`.csv`, `.tsv`, `.jsonl`, `.vsam`, `.comp3`) in **`O(1)` ring-buffer RAM (`--chunk-mb 8`)** across all CPU cores, and emit verified code to **BuildLang (`bld`), Rust (`rust`), ISO C99 (`c`), JavaScript (`js`), TypeScript (`ts`), Go (`go`), Bend (`bend`), Python (`python`), Zig (`zig`), or Verilog-2001 (`verilog`)** with sealed `buildlang.migrate-checkpoint/v1` receipts and `Lean 4 --trust=0` machine-checked proofs ([`ExabytePolyglotMigrationSoundness.lean`](../proofs/lean4/Migration/ExabytePolyglotMigrationSoundness.lean)).
1. **Source-to-BuildLang Transpilation (`port/` & `port/universal/`):** One-command deterministic source migration across **12 languages and hardware/shader dialects** (`C`, `C++`, `Rust`, `Python`, `TypeScript`, `JavaScript`, `Go`, `Zig`, `Lua`, `SQL / BuildQL`, `HLSL / GLSL / WGSL`, and `Verilog` / `WAT` / `RISC-V` / `Ruby`), paired with exact line-numbered fail-closed refusals (`exit 2`, nothing written) whenever an unmodeled unsafe escape appears.
2. **Binary-to-BuildLang Lifting (`debuild` / `N93` / `N94` / `N95`):** Deterministic machine-binary analysis, VM devirtualizer (`0.556 ms`), cryptographic envelope inspection, and SSA lifting for `PE64`, `ELF64`, `Mach-O`, and `WASM` executables at **`192,797` functions/second**, producing superoptimized `.bld` code that runs **`1.43x` faster than original x86-64 machine code** on real production game binaries (*Zero Parades*).

---

## Part 0: Any-to-Any Rosetta Hub (`buildc migrate --to <lang>`) & Exabyte Streaming

Teams modernizing legacy **COBOL** (`PIC S9(13)V99 COMP-3` packed BCD), **Fortran**, **C/C++**, or **compiled binaries** can emit directly to **Rust**, **C**, **Go**, **JavaScript/TypeScript**, **Bend** (HVM2 interaction nets), **Python**, **Zig**, **Verilog**, or **BuildLang** from one verified pipeline:

```bash
# Migrate a mixed COBOL + Fortran + C + Rust + Python + binary + streaming directory to BuildLang, Rust, C, JS, Go, or Bend
buildc migrate ./legacy-enterprise-repo --to bld --compile -o migrated.bld
buildc migrate ./legacy-enterprise-repo --to rust --compile -o migrated.rs
buildc migrate ./legacy-enterprise-repo --to c --compile -o migrated.c
buildc migrate ./legacy-enterprise-repo --to go -o migrated.go
buildc migrate ./legacy-enterprise-repo --to js -o migrated.mjs
buildc migrate ./legacy-enterprise-repo --to bend -o migrated.bend

# Stream multi-TB / PB / EB tabular or mainframe COMP-3 datasets in fixed O(1) 8 MiB ring-buffer chunks
buildc migrate /mnt/archive/ledger_stream.comp3 --to rust --chunk-mb 8 --json -o ledger_rosetta.rs
```

Every run writes a crash-resumable `buildlang.migrate-checkpoint/v1` manifest recording exact committed bytes, row/line counts, `COMP-3` fixed-point decimal fields, refusal diagnostics (such as COBOL `ALTER ... TO PROCEED TO`), throughput, and a 64-bit FNV-1a Merkle root identical across all target languages.

---

## Part 1: Source-to-BuildLang Transpiler Walkthrough (`port` Across 12 Languages)

### Build the Native Transpilers Once

Both the core `port` frontend (`port/main.bld`) and the Universal Hourglass multi-language lifter (`port/universal/multi_lang_lift.bld`, `wasm_lift.bld`, `asm_riscv_lift.bld`) compile directly with `buildc`:

```bash
# Build the core C / Python / Controlled-Plain-English transpiler
buildc build --release port

# Build the Universal Hourglass multi-language lifter
buildc port/universal/multi_lang_lift.bld -O 3 --native-cpu -o multi_lang_lift

# Run the full 12-language byte-for-byte parity + fail-closed refusal verification suites
bash port/check.sh buildc
bash port/universal/check.sh buildc
```

Every transpiler obeys one rule: **translate completely and verify parity, or refuse at the exact source line (`exit 2`) without writing a partial output file.**

### Step-by-Step Recipes by Source Language

#### 1. C -> BuildLang (`port c`)
Translates typed scalar/array C functions, `#define` constants, `for`/`while`/`do`/`switch` control flow, explicit casts, `math.h` intrinsics (`sqrt`, `sin`, `cos`, `tan`, `exp`, `log`, `pow`, `floor`, `ceil`, `fabs`), and `printf` (automatically inferring `~ Console`), while refusing raw pointer aliasing (`*`, `&`) and fallthrough `switch` bugs by line number.

```bash
port/target/release/main c port/corpus/c/primes.c primes.bld
buildc check primes.bld --no-ub-arith --strict-ownership
buildc run --release primes.bld
```

#### 2. C++ -> BuildLang (`multi_lang_lift cpp`)
Lifts `const`/`constexpr` expressions, `struct` value layouts, typed methods/functions, and deterministic loops into ownership-checked `.bld` structs and functions. Refuses `reinterpret_cast`, raw `malloc`/`new`, and inline `asm` at exact line numbers (`port/universal/corpus/cpp/`).

```bash
./multi_lang_lift cpp port/universal/corpus/cpp/constexpr_struct.cpp constexpr_struct.bld
buildc run --release constexpr_struct.bld
```

#### 3. Rust -> BuildLang (`multi_lang_lift rs`)
Carries `fn`, `struct`, `let`/`let mut`, integer/float widths, loops, and branching directly into BuildLang while swapping Rust's borrow-checker syntax boilerplate for Polonius CFG + Austral linear verification (`--strict-ownership`) and `2.03x` smaller release binaries. Refuses `unsafe` blocks and opaque `macro_rules!` escapes (`port/universal/corpus/rs/`).

```bash
./multi_lang_lift rs port/universal/corpus/rs/fib_checked.rs fib_checked.bld
buildc check fib_checked.bld --strict-ownership
buildc fib_checked.bld -O 3 --native-cpu -o fib_checked
```

#### 4. Python -> BuildLang (`port py`)
Translates numeric, algorithmic, string, and kinematics Python functions (`int` -> `i64`, `float` -> `f64`, `bool`, `str` -> `String`, `range(a, b, step)`, `//`, `**`) into native compiled BuildLang running **`16.3x` to `155.6x` faster** with `0`-ULP determinism. Refuses dynamic `eval`, monkey-patched `class` metaclasses, and `lambda` closures (`port/corpus/py/`).

```bash
port/target/release/main py port/corpus/py/physics_kinematics.py physics_kinematics.bld
buildc run --release physics_kinematics.bld
```

#### 5. TypeScript & JavaScript -> BuildLang (`multi_lang_lift ts` / `multi_lang_lift js`)
Maps TypeScript `interface` declarations to typed `.bld` `struct` definitions, converts numeric/boolean functions and `for`/`while` control flow into native code (`1.59x` to `6.95x` faster than Node.js V8), and refuses `any`, `eval`, `Proxy`, and `new Function` (`port/universal/corpus/ts/` and `js/`).

```bash
./multi_lang_lift ts port/universal/corpus/ts/vec_norm.ts vec_norm.bld
./multi_lang_lift js port/universal/corpus/js/collatz.js collatz.bld
buildc run --release collatz.bld
```

#### 6. Go -> BuildLang (`multi_lang_lift go`)
Ports deterministic `func`, `struct`, and loop kernels into garbage-collector-free `.bld` modules with bounded stack frames (`--max-stack-bytes`), refusing nondeterministic `go` routines and unbuffered `chan` races (`port/universal/corpus/go/`; use `par_for` for deterministic data parallelism).

```bash
./multi_lang_lift go port/universal/corpus/go/power_loop.go power_loop.bld
buildc run --release power_loop.bld
```

#### 7. Zig -> BuildLang (`multi_lang_lift zig`)
Ports explicit-width Zig `fn` and `const`/`var` numeric kernels into `.bld` with MIR `--no-ub-arith` verification, refusing `@ptrCast` and unconstrained `comptime` type reflection (`port/universal/corpus/zig/`).

```bash
./multi_lang_lift zig port/universal/corpus/zig/popcount_loop.zig popcount_loop.bld
buildc run --release popcount_loop.bld
```

#### 8. Lua -> BuildLang (`multi_lang_lift lua`)
Designed specifically for migrating game-scripting, combat-rotation, and embedded control loops (`local function`, numeric `for i = a, b, step`, `while`, `if`/`elseif`/`else`) into native `.bld` at native C speed while refusing `loadstring`, `setmetatable`, `os.execute`, and `debug.*` escapes (`port/universal/corpus/lua/`).

```bash
./multi_lang_lift lua port/universal/corpus/lua/fib_and_sum.lua fib_and_sum.bld
buildc run --release fib_and_sum.bld
```

#### 9. SQL -> BuildQL & BuildDB (`bdb/` & `buildc bql`)
Migrate relational tables, full-text/WAND postings, and analytical queries from SQLite or DuckDB into embedded **BuildDB / BuildQL (`qdb`)**, written in native BuildLang (`bdb/db.bld`) with 32-bit FNV-1a checksums on every 4 KiB page (`0/500` silent fuzz corruptions) and **`15.44x` faster** WAND top-K query throughput than SQLite 3.49.1:

```bash
# Inspect and query compiled program/data tables via BuildQL
buildc bql --help
buildc run --release bdb/db.bld
```

#### 10. HLSL, GLSL & WGSL Shaders -> Unified BuildLang Shader IR (`multi_lang_lift shader` + `N106`)
Lifts pure compute/fragment math (`float3`/`vec3`/`vec3<f32>`, `dot`, `clamp`, `fma`/`mad`) from HLSL, GLSL, or WGSL into a single `.bld` shader module that compiles back out to **all 5 GPU targets** (`spirv`, `wgsl`, `hlsl`, `glsl`, `msl`) with static uniformity and `std140`/`std430`/`cbuffer`/`metal` layout proofs (`port/universal/corpus/shader/` and `universe/omniverse/buildlang_unified_shader_vm_n106.bld`):

```bash
./multi_lang_lift shader port/universal/corpus/shader/tonemap_lobe.hlsl tonemap_lobe.bld
buildc tonemap_lobe.bld --target wgsl -o tonemap_lobe.wgsl
buildc tonemap_lobe.bld --target spirv --emit-gpu-cert tonemap.gpu.cert.json -o tonemap_lobe.spv
```

#### 11. Verilog RTL & Low-Level Assembly (`--target verilog`, `wasm_lift`, `asm_riscv_lift`)
Hardware state machines migrate into pure, bit-exact `.bld` functions verified on CPU with `buildc verify`, then re-emit clean synthesizable Verilog (`--target verilog`, `N90`). WebAssembly Text (`.wat`) and structured RISC-V (`RV64IM`) assembly lift deterministically via `wasm_lift.bld` and `asm_riscv_lift.bld`:

```bash
buildc port/universal/wasm_lift.bld -O 3 -o wasm_lift
buildc port/universal/asm_riscv_lift.bld -O 3 -o asm_riscv_lift
./asm_riscv_lift port/universal/corpus/riscv/fact_iter.s fact_iter.bld
buildc fact_iter.bld --target verilog -O 3 -o fact_iter.v
```

---

## Part 2: Binary-to-BuildLang Lifting Walkthrough (`debuild` `N93` / `N94` / `N95`)

When source code is lost, obfuscated, or locked inside legacy `PE64`, `ELF64`, `Mach-O`, `WASM`, `.spv`, or `.dxbc` binaries, **Debuild** lifts machine binaries into deterministic, auditable BuildLang v2.1.0 with zero LLM calls and zero network access.

### Architecture and Verified Throughput
- **Stage 1 (`N95` Universal Point-and-Run Sniffer, `universe/omniverse/debuild_universal_cli_n95.bld`):** Zero-dependency magic-byte detector, structural section/import/export extractor, Q16 fixed-point Shannon entropy analyzer, and NIST FIPS 180-4 SHA-256 receipt emitter across `PE64`, `ELF64`, `Mach-O`, `WASM`, `ZIP`, `ZSTD`, `GZIP` (with `-953` zip-slip guard), `SQLite3`, `BuildDB`, and 10 source languages.
- **Stage 2 (`debuild_pe64_hourglass_lifter.bld` and `w209_k68_debuild_pdata_dominator_vtable_lifter.bld`):** Exception-directory (`.pdata`) function boundary recovery, Lengauer-Tarjan dominator structuring, vtable reconstruction, and SSA Hourglass lifting at **`192,797` functions/second** (`123 us` on a `64.9 KB` 18-section x86-64 PE64 executable).
- **Stage 3 (`N93` Superopt Deobfuscator and VM Devirtualizer, `debuild_superopt_deobfuscator_n93.bld`):** Collapses MBA (mixed Boolean-arithmetic) obfuscation and bytecode-VM dispatchers in **`0.556 ms`** via certified e-graph rewrite rules (`buildlang.superopt-cert/v1`), paired with `N94` (`debuild_crypto_cryptanalysis_n94.bld`) for lawful envelope auditing.
- **Measured Real-World Result (*Zero Parades* Benchmark):** Lifted PE64 x86-64 production binary slices recompiled through `buildc v2.1.0 -O 3 --native-cpu --superopt` execute **`1.43x` faster than the original native x86-64 binary**, because dead flag materializations, redundant stack spills, and opaque indirect jumps collapse during MIR e-graph saturation.

### Step-by-Step Binary Lifting Commands

```bash
# 1. Compile the native Debuild CLI and Superopt Deobfuscator from source
buildc universe/omniverse/debuild_universal_cli_n95.bld -O 3 --native-cpu -o debuild
buildc universe/omniverse/debuild_superopt_deobfuscator_n93.bld -O 3 --native-cpu -o debuild_n93

# 2. Verify all 6/6 fail-closed binary safety controls (-951..-956: truncated headers, corrupt PE/ELF offsets, zip-slip, overflow sections, empty files, digest drift)
./debuild --verify-controls

# 3. Inspect and lift a PE64, ELF64, Mach-O, or WASM binary with a sealed SHA-256 receipt
./debuild ./debuild --json --emit-receipt lift_receipt.json

# 4. Run the N93 VM devirtualizer & superoptimizer benchmark
./debuild_n93
```

---

## Part 3: Six Domain Migration Playbooks

### Playbook 1: Python / NumPy / SciPy -> `stdlib/domains/` (`16.3x` to `155.6x` Faster, `0`-ULP Exact)
- **Why migrate:** Python scientific pipelines suffer from interpreter loop overhead (`30x` to `155x`), GIL contention, BLAS thread-reduction non-determinism across machines, and fragile virtualenv/C-extension packaging.
- **How to migrate:** Run `port py` on algorithmic kernels and replace NumPy/SciPy calls with `stdlib/domains/{rns_crt_linalg,symplectic_physics,audio_dsp,vsa_sdm_ml}.bld` plus `universe/workstation/kcore_fast.bld` (`par_for` thread-count-invariant reductions).
- **Verified win:** **`16.31x` faster** on 26.2M-MAC ternary matvec, **`30.45x` faster** on exact linear algebra, **`51.13x` faster** on symplectic Verlet + RG multigrid physics, **`69.35x` faster** on 48 kHz modal audio DSP, and **`155.63x` faster** on bursty ring-buffer state machines, with `100%` bit-identical `stdout` hashes across platforms.

### Playbook 2: SQLite / DuckDB -> `BuildDB` (`bdb/db.bld` / `qdb`, `15.44x` Faster)
- **Why migrate:** External C/C++ database libraries introduce FFI boundary overhead, opaque query planners, and silent bit-rot when pages lack per-block cryptographic/FNV seals.
- **How to migrate:** Store structured tables, inverted postings, and program facts in `bdb/db.bld` (`qdb`) using `stdlib/domains/` WAND top-K retrieval (`benchmarks/categorical_2026_12/lane3_wand_retrieval/main.bld`).
- **Verified win:** **`30.95 ms` vs `477.79 ms` in SQLite 3.49.1 (`15.44x` faster)** across 400 3-term top-10 queries over `209,838` postings (`20,000` documents), `70.9 KB` standalone binary, `0/500` silent corruptions under fuzzing.

### Playbook 3: CUDA FP64 / HPC -> `N97` Fused GPU Ozaki-II RNS-CRT (`8.29x` Faster & `120x` More Accurate)
- **Why migrate:** Consumer and workstation GPUs (including NVIDIA Ada RTX 4090) throttle hardware `FP64` throughput to `1/64` of tensor/integer rate, while naive `FP32` splits lose mantissa bits on ill-conditioned matrices.
- **How to migrate:** Replace `double` CUDA GEMM kernels with `universe/omniverse/ozaki2_fused_rns_crt_gpu_n97.bld` (`ozaki2_fused_rns_crt_gpu_n97_shaders.bld`) and `stdlib/domains/rns_crt_linalg.bld`, which fuse Residue Number System (RNS) modular encoding and Garner Chinese Remainder Theorem (CRT) reconstruction on GPU.
- **Verified win:** **`8.29x` faster** and **`120x` lower relative error** than native RTX 4090 hardware `FP64`, backed by `buildlang.superopt-cert/v1` and `spirv-val` proofs.

### Playbook 4: PyTorch / GPU Transformers -> `N104` `HyperSym-SDM Pass 4` (`1.799` BPB on CPU, `0 MB` VRAM)
- **Why migrate:** Dense neural Transformers burn gigabytes of VRAM and billions of floating-point multiplies to memorize local syntax and structural motifs, yet still suffer greedy repetition collapse.
- **How to migrate:** Use `universe/omniverse/hypersym_sdm_pass4_n104.bld` (`#441`), combining adaptive Order `1..12` MDL context trees, e-graph structural motif compression, `4 KiB` long-range skip-VSA, `256`-location discriminative Kanerva Sparse Distributed Memory, and pure-integer Q16 nucleus (`top-p = 0.90`, `top-k = 32`) sampling.
- **Verified win:** Trained on **`10.60 MB`** of multi-domain code and prose (`.bld`, `.rs`, `.py`, `.md`, `.hlsl`, `.c`, `.wgsl`, `.h`, zero overlapping 32-byte windows) in **`45.24 s` on CPU with `0 MB` VRAM** (`0` FP multiplies, `358 MB` RAM), achieving **`1.799` bits-per-byte (`67.94%` top-1 byte accuracy, `88.75%` top-5)** and beating a `3.28M`-parameter RTX 4090 Causal Transformer (`3.014` BPB) while cutting 4-gram repetition by **`92.31%`** (`6.06x` higher `distinct-4`).

### Playbook 5: Slang / DXC / Naga / Shokado / Bento -> `N106` Unified Host-GPU Shader IR
- **Why migrate:** Separate shader DSLs (HLSL/DXC, Slang, Naga, Shokado/Bento) require fragile C++ struct reflection bridges where a single `vec3` `16`-byte `std140`/`cbuffer` alignment mismatch corrupts GPU reads, or a divergent `workgroupBarrier()` hangs the GPU driver.
- **How to migrate:** Author host structures and `#[compute]` / `#[fragment]` shaders together in `universe/omniverse/buildlang_unified_shader_vm_n106.bld` + `buildlang_unified_shader_kernel_n106.bld` (`#442`).
- **Verified win:**
  - **Single-source host + GPU:** Zero C-header reflection drift.
  - **Compile-time Cross-ABI Layout Proof (`-1061`):** Static verification across `std140`, `std430`, `hlsl_cbuffer`, and `metal_packed` (`0` unaligned padding traps).
  - **Static SSA+CFG Uniformity Lattice (`-1062`):** Rejects divergent `workgroupBarrier()` and `subgroupBallot()` deadlocks at compile time and emits `buildlang.gpu-tv-cert/v1`.
  - **5-Backend Native Emission:** Simultaneous `SPIR-V` (`spirv-val` Vulkan 1.0 PASS), `WGSL`, `HLSL`, `GLSL`, and `MSL 3.1`.
  - **Bounded-Fuel Deterministic Shader VM (`-1063..-1065`):** Executes untrusted user/mod shaders safely on CPU at **`3.88M` shader invocations/s (`27.19M` VM ops/s)** with `0`-ULP CPU-GPU parity and guaranteed fuel/OOB termination.

### Playbook 6: Multimodal & Procedural Art -> `N101` (`465,147` Records) + `N107` (`Art-into-Code`)
- **Why migrate:** Diffusion checkpoints and opaque media blobs discard physical provenance, cannot be edited symbolically line-by-line, and blur structural boundaries between clean-room synthesis and verbatim copying.
- **How to migrate:** Digest image, video, audio, and text references through `universe/omniverse/multimodal_corpus_descriptors_n101.bld` (`#439`, indexing `465,147` multimodal records across `168,862` photos, `5,301` videos, `3,135` audio tracks, and `287,849` documents into typed `BuildLang v2.1.0` `bld_code` descriptors) and synthesize executable `.bld` procedural art via `universe/omniverse/art_into_code_n107.bld` (`#443`).
- **Verified win:**
  - **Mode A (1:1 Procedural Reconstruction):** Decomposes visual fields into OKLab/BT.2020 palettes, 2D DCT-II harmonics, SDF shapes, and Fresnel shafts, emitting standalone `.bld` code at **`28.80 dB` PSNR**, **`27.42x` compression** (`12,288 B -> 448 B`), and `687k` px/s (`5.96 ms` median, bit-exact FNV-1a `12953260981096027790`).
  - **Mode B (Multi-Source Clean-Room Estuary Marbling):** Combines `K >= 3` heterogeneous sources (`blend_strata`, `transfer_palette_oklab`, `modulate_field_by_spectrum`, `weave_symmetry_group`) at **`1.06M` px/s** (`3.86 ms` median) with a fail-closed anti-plagiarism minimum-distance guard (`-1074`, `min_l1_dist = 30.59`).

---

## Part 4: Full 15-Category + Frontier Peer-Comparison Benchmark Matrix

All 15 categorical lanes (`N105`, `#440`, `benchmarks/categorical_2026_12/`) were measured on the same workstation (`Intel Core i7-13700KF`, 24 logical CPUs, Windows 11 x64, 2 warmups + 11 timed runs, `p50` median) against `gcc 13.2.0 -O3`, `rustc 1.92.0 -O`, `Node.js v25.2.1`, `Python 3.12.10`, and `SQLite 3.49.1`, with **`100%` verified bit-identical `stdout` SHA-256 parity** across every implementation.

### Reproducible Benchmark Commands

```bash
# Run the complete zero-trust independent verification suite (PolyBench 4.2.1, CLBG, TPC-H, self-host, shaders)
bash reproduce/run_independent.sh

# Run the pure BuildLang 15-category cross-language benchmark harness (zero Python)
buildc benchmarks/categorical_2026_12/run_benchmarks.bld -O 2 -o run_benchmarks && ./run_benchmarks buildc 11 linux

# Run individual frontier omniverse benchmarks natively
buildc universe/omniverse/ozaki2_fused_rns_crt_gpu_n97.bld -O 3 --native-cpu -o ozaki_n97
./ozaki_n97

buildc universe/omniverse/hypersym_sdm_pass4_n104.bld -O 3 --native-cpu -o hypersym_n104
./hypersym_n104

buildc universe/omniverse/engine_octa_impostor_poc_n99.bld -O 3 --native-cpu -o octa_n99
./octa_n99

buildc universe/omniverse/anticheat_sentinel_n100.bld -O 3 --native-cpu -o sentinel_n100
./sentinel_n100

buildc universe/omniverse/buildlang_unified_shader_vm_n106.bld -O 3 --native-cpu -o shader_vm_n106
./shader_vm_n106
```

### Table A: 15-Category Cross-Language CPU & Data Matrix (`N105`, `p50` Median)

| Category and Lane | Workload | BuildLang v2.1.0 (`p50`) | `gcc -O3` (`p50`) | `rustc -O` (`p50`) | `Node.js v25` (`p50`) | `Python 3.12` (`p50`) | Key BuildLang Advantage |
|---|---|---:|---:|---:|---:|---:|---|
| **1. Systems / FSM Audit** | `4.0M` 8-state protocol + contract events | `16.92 ms` (`65.8 KB`) | `14.13 ms` | `15.42 ms` (`133.1 KB`) | `59.87 ms` (`3.54x`) | `1,454.06 ms` (`85.92x`) | `236.4M` events/s + static capability effects |
| **2. Numeric / 0-ULP Q16.16** | `2.0M` `exp2`/`sin`/`atan2`/`rsqrt` ops | `15.37 ms` (`66.3 KB`) | `14.23 ms` | `15.23 ms` (`133.6 KB`) | `87.05 ms` (`5.66x`) | `957.72 ms` (`62.31x`) | Cross-ISA `0`-ULP deterministic math |
| **3. Data / BuildDB WAND** | `400` top-10 queries over `209,838` postings | **`30.95 ms`** (`71.0 KB`) | `477.79 ms` *(SQLite3)* | n/a | `89.59 ms` (`2.89x`) | `558.86 ms` (`18.06x`) | **`15.44x` faster than SQLite 3.49.1** |
| **4. Crypto / PQC ML-KEM** | `2,000` FIPS 203 NTT + INTT roundtrips | `13.57 ms` (`68.0 KB`) | `11.62 ms` | `12.43 ms` (`134.7 KB`) | `88.63 ms` (`6.53x`) | `942.62 ms` (`69.49x`) | `--constant-time` MIR secret-taint proof |
| **5. Rendering / SDF CSG** | `500k` 3D octa-hull + smooth-min CSG evals | `11.36 ms` (`66.4 KB`) | `9.34 ms` | `10.61 ms` (`134.7 KB`) | `64.95 ms` (`5.72x`) | `489.38 ms` (`43.08x`) | Same `.bld` lowers to 5 GPU shader backends |
| **6. AI / Ternary MatVec** | `400 x 256x256` Mamba-2 shift-add (`26.2M` MACs) | **`91.74 ms`** (`66.8 KB`) | `90.83 ms` | `92.58 ms` (`1.01x`) | `145.95 ms` (`1.59x`) | `1,495.77 ms` (`16.31x`) | **Beats `rustc -O`**, `2.01x` smaller binary |
| **7. Determinism & Footprint** | `14/14` `superopt-cert/v1` + `3`-run `build-hash` | **`66.5 KB` mean** | `64.4 KB` mean | `134.9 KB` mean | Unverified JIT | Unverified Bytecode | **`79.82%` MIR cost cut**, **`2.03x` smaller than Rust** |
| **8. Lock-Free SPSC Ring** | `4.5M` bursty DMA ring push/pop ops | **`10.34 ms`** (`65.8 KB`) | `10.53 ms` (`1.02x`) | `9.80 ms` (`134.1 KB`) | `60.07 ms` (`5.81x`) | `1,608.82 ms` (**`155.63x`**) | **Beats `gcc -O3` (`1.02x`)**, **`155.6x` vs Python** |
| **9. Compression / LZ4 + Sniff** | `524 KB` LZ4 match + rolling hash + magic | `11.75 ms` (`67.0 KB`) | `11.12 ms` | `11.20 ms` (`134.7 KB`) | `74.21 ms` (`6.32x`) | `462.30 ms` (`39.36x`) | `--no-ub-arith` OOB/overflow proof |
| **10. Audio DSP / Modal** | `48 kHz x 8ch` biquad + Navier plate (`384k` ticks) | `11.00 ms` (`66.8 KB`) | `9.37 ms` | `10.27 ms` (`133.6 KB`) | `76.48 ms` (`6.95x`) | `762.92 ms` (`69.35x`) | Powers Superframe Wave 2 physical DAW |
| **11. Symplectic Physics** | `512k` Stormer-Verlet steps + RG multigrid + FWHT | `11.02 ms` (`66.8 KB`) | `10.22 ms` | `10.06 ms` (`143.9 KB`) | `68.45 ms` (`6.21x`) | `563.35 ms` (`51.13x`) | `energy-monotone` / `conservation` receipts |
| **12. Ozaki-II RNS-CRT** | `12 x 48x48` exact 3-modulus MatMul + Garner CRT | **`23.91 ms`** (`66.8 KB`) | `23.28 ms` | `25.69 ms` (**`1.07x`**) | `92.35 ms` (`3.86x`) | `727.91 ms` (`30.45x`) | **Beats `rustc -O` (`1.07x`)**, exact zero-drift |
| **13. Tropical Graph** | `128`-node `(min, +)` Floyd-Warshall (`2.10M` ops) | `11.57 ms` (`65.8 KB`) | `10.27 ms` | `10.43 ms` (`133.1 KB`) | `70.80 ms` (`6.12x`) | `499.50 ms` (`43.17x`) | Exact semiring closure + `superopt` proof |
| **14. Hybrid Voxel+Poly Ray** | `200k` SVO voxel + BVH slab + octa-impostor rays | `12.43 ms` (`66.3 KB`) | `9.45 ms` | `12.15 ms` (`133.6 KB`) | `78.97 ms` (`6.35x`) | `1,234.09 ms` (`99.31x`) | Watertight `0`-leak `RawBridge` ABI (`N102`) |
| **15. Hyperdim VSA / SDM** | `1.05M` 512-bit SWAR popcount Hamming searches | **`10.60 ms`** (`65.8 KB`) | `11.05 ms` (**`1.04x`**) | `9.98 ms` (`135.7 KB`) | `67.56 ms` (`6.38x`) | `774.27 ms` (`73.06x`) | **Beats `gcc -O3` (`1.04x`)**, `0` FP multiplies |

### Table B: Frontier Systems, GPU, AI, Security & Creative Peer Comparisons

| Domain | BuildLang v2.1.0 Engine | Industry Peer Baseline | Measured Result and Structural Separation |
|---|---|---|---|
| **GPU Exact Scientific Compute** | `N97` Fused GPU Ozaki-II RNS-CRT (`#432`) | Native RTX 4090 Hardware `FP64` (CUDA) | **`8.29x` faster** and **`120x` more accurate** via fused RNS encode + Garner CRT decode |
| **Sequence Modeling (Zero-VRAM)** | `N104` `HyperSym-SDM Pass 4` (`#441`, `10.6 MB` multi-domain) | `3.28M`-param Causal Transformer on RTX 4090 | **`1.799` BPB** (`67.94%` top-1, `88.75%` top-5) trained in **`45.2 s` on CPU (`0 MB` VRAM)** vs Transformer `3.014` BPB |
| **Unified GPU Shader Stack** | `N106` Host+GPU IR & Shader VM (`#442`) | Slang / DXC / Naga / Shokado / Bento | **Single host+GPU language**, `5` backends (`SPIR-V`/`WGSL`/`HLSL`/`GLSL`/`MSL`), static uniformity + 4-ABI layout proofs, **`3.88M` inv/s** safe VM |
| **Binary Lifting & Deobfuscation** | `N93` + `N95` `Debuild` (`#428`, `#430`) | Static decompilers / manual VM analysis | **`192,797` funcs/s** PE64 lifting, **`0.556 ms`** MBA/VM devirtualizer, lifted *Zero Parades* code **`1.43x` faster** than native x86-64 |
| **Impostor & Visibility Culling** | `N99` 8-Strip Octahedral Impostors (`#434`) | C `-O3` Naive Alpha-Clip Quad / Python | **`70.17%` pixel overdraw reduction**, `16,384x` geometry collapse (`8 B/view`), **`44.85x` faster** than C naive alpha-clip quad |
| **Defensive Anti-Cheat Runtime** | `N100` Multi-Ring Kinematics Sentinel (`#437`) | Kernel-only black-box hooks | **`83.83M` ticks/s (`11.9 ns/tick`)**, `6/6` (`100%`) AI-bot recall, `0/6` (`0%`) pro-player false positives, signed vtable + Ring 0 IOMMU |
| **Multimodal & Procedural Art** | `N101` (`#439`) + `N107` `Art-into-Code` (`#443`) | Unverified raster/diffusion pipelines | **`465,147` files** indexed as typed `bld_code`; **`28.80 dB` PSNR** at **`27.42x` compression** (`448 B`) + `1.06M` px/s clean-room marbling |
