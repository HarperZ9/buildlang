# Getting Started with BuildLang v2.11.1

BuildLang exists for one human reason: **software and hardware that shape public truth, physical machines, and creative work should state what they touch, compute the exact same answer on every machine, and carry a proof anyone can check offline.**

Modern toolchains force an artificial split. You write fast code in C or C++ and inherit silent undefined behavior; you write numerical or ML code in Python and pay a `16x` to `155x` interpreter tax alongside cross-platform floating-point drift; you write GPU shaders in HLSL, GLSL, WGSL, or Metal and pray your host-side struct padding matches `std140` or `cbuffer` rules. BuildLang (`v2.11.1`, `buildc`, self-hosted with `0` open language gaps, `117` certified omniverse kernels, `274+` built author ideas) unifies systems code, `0`-ULP scientific math, 5-target GPU compute, WebAssembly, BuildDB (`qdb`), and synthesizable Ring -1 Verilog RTL inside one capability-typed language.

This guide walks first through **everyday user workflows** (installing in one command, running programs, checking capability policies, and verifying receipts) and then through **developer compilation workflows** (proving contracts, enforcing linear ownership, certifying e-graph superoptimizer rewrites, and targeting native CPUs, GPUs, WASM, and Verilog RTL).

For migrating existing codebases or compiled binaries into BuildLang, read [docs/MIGRATION-AND-TRANSPILER-GUIDE.md](MIGRATION-AND-TRANSPILER-GUIDE.md).

---

## Part 1: Plain-Spoken User Walkthrough (Zero Setup Friction)

### 1. Install `buildc`, `qdb`, and `port` in One Command

You do not need Rust or LLVM installed to use precompiled BuildLang releases. The official installer downloads `buildc`, `qdb` (BuildDB), and `port`, verifies `SHA256SUMS` fail-closed before unpacking, and adds them to your user `PATH`:

```powershell
# Windows (PowerShell 5.1+ / x64)
irm https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.ps1 | iex
```

```bash
# Linux (x64) and macOS (Apple Silicon arm64 / Intel x64)
curl -fsSL https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.sh | sh
```

Prefer building from crates.io with Cargo? Run:

```bash
cargo install buildlang --locked
```

Verify your installation and inspect detected native and GPU backends:

```bash
buildc --version
buildc doctor
```

`buildc` embeds the full BuildLang standard library (`stdlib/` and the 7-domain `stdlib/domains/` suite) directly inside the binary, so single-file programs and packages work out of the box from any directory.

### 2. Run Your First Capability-Typed Program

In BuildLang, ambient authority does not exist. If a function prints to the terminal, reads a file, opens a socket, or calls a C function, that capability appears right in its signature (`~ Console`, `~ FileSystem`, `~ Network`, `~ Foreign`). Pure functions have no `~` clause and are guaranteed free of side effects.

Create `hello.bld`:

```build
fn greet(name: String) ~ Console {
    println!("Hello, {}! Welcome to BuildLang v2.11.1.", name);
}

fn main() ~ Console {
    greet("builder");
}
```

Compile and execute it in one step:

```bash
buildc run hello.bld
```

What happens if a dependency quietly tries to read a file inside a function that only declared `~ Console`? The compiler refuses the build before a single instruction runs, naming the exact call chain and diagnostic code (`buildc explain BL0403`).

### 3. Enforce a Policy Gate and Verify an Offline Receipt

Users, reviewers, and CI pipelines can check untrusted or third-party `.bld` programs against strict capability policies without executing them:

```bash
# Verify that hello.bld uses at most Console I/O and emit a cryptographic check receipt
buildc check hello.bld --profile console-only --receipt hello.receipt.json

# Re-verify the receipt offline later; exits non-zero if source or policy drifted
buildc receipt verify hello.receipt.json --expect-profile console-only
```

Built-in policy profiles (`buildc policy list`) include `pure` (zero I/O), `console-only`, `offline` (local files + console, zero network), `ci-review`, and `strict-accountability`.

---

## Part 2: Developer Walkthrough (Contracts, Ownership, Superopt Certs, CPU, GPU, WASM & RTL)

### 4. Prove Contracts and Sovereign Safety Invariants (`buildc verify` & `buildc check`)

BuildLang treats formal contracts, integer arithmetic soundness, constant-time cryptography, bounded stack budgets, and linear ownership as everyday compiler passes rather than external PhD tools.

Create `ledger_transfer.bld`:

```build
fn transfer_bounded(balance_a: i64, balance_b: i64, amount: i64) -> i64
    requires amount >= 0
    requires balance_a >= amount
    requires balance_b >= 0
    requires balance_a <= 1000000000
    requires balance_b <= 1000000000
    ensures result == balance_a + balance_b
{
    let next_a: i64 = balance_a - amount;
    let next_b: i64 = balance_b + amount;
    next_a + next_b
}

fn main() ~ Console {
    let conserved: i64 = transfer_bounded(500, 250, 120);
    println!("Conserved total: {}", conserved);
}
```

Prove the contract laws statically and run the 6-pillar MIR sovereign audit:

```bash
# Prove requires/ensures contracts (reports proved, refuted with counterexample, or unknown)
buildc verify ledger_transfer.bld

# Enforce Pillar 5 integer UB soundness + Pillar 6 CFG linear ownership + 4-pillar sovereign audit
buildc check ledger_transfer.bld --sovereign-audit --no-ub-arith --strict-ownership
```

What each flag guarantees at compile time:
- `buildc verify`: Discharges `requires` / `ensures` conservation and bounds contracts.
- `--strict-ownership` (`#435`): Polonius-style CFG loan tracking + Austral linear type verification (catches use-after-move, branch-asymmetric linear drops, loop-carried double moves, and escaping references with zero garbage collector).
- `--no-ub-arith` (`#420`): Rejects unguarded division/modulo by zero, out-of-bounds bit shifts, and unchecked narrowing overflows.
- `--sovereign-audit`: Checks capability effects, transitive stack-frame byte bounds (`--max-stack-bytes`), constant-time secret-taint rules (`--constant-time`), and `0`-ULP strict determinism (`--strict-determinism`).

### 5. Compile to Maximum-Speed Native CPU With Certified Superoptimization

To compile a standalone optimized native executable tuned for your host CPU while preserving strict `0`-ULP floating-point determinism (`DETMATH`: `-ffp-contract=off -fno-fast-math`, preventing rogue FMA contractions from altering results across x86-64 and ARM64):

```bash
# Recommended release build: emits a freestanding zero-libc executable for pure integer/slice/CLI modules
# across Linux x86-64 (static ELF64), Linux ARM64 (static ELF64), Windows x64 (KERNEL32-only PE64), and macOS ARM64
buildc ledger_transfer.bld -O 3 -o ledger_transfer

# Optional cross-target freestanding builds via BUILDC_CC (for example ARM64 ELF64 or Windows PE64):
# BUILDC_CC=aarch64-linux-gnu-gcc buildc ledger_transfer.bld -O 3 -o ledger_transfer_arm64
# BUILDC_CC=x86_64-w64-mingw32-gcc buildc ledger_transfer.bld -O 3 -o ledger_transfer_win64.exe

# Compile at -O 3 with host SIMD/ISA tuning and emit an e-graph superoptimizer proof certificate
buildc ledger_transfer.bld -O 3 --native-cpu --emit-cert ledger_transfer.superopt.cert.json -o ledger_transfer

# Independently verify the superoptimizer rewrite certificate fail-closed
buildc verify-cert ledger_transfer.superopt.cert.json

# Prove 3-run bit-identical deterministic compilation
buildc build-hash ledger_transfer.bld
```

With `-O 3 --native-cpu` (`#436` inter-procedural `int_range`, `Vec` bounds elision, and `__restrict` alias-free slice hoisting), BuildLang matches or beats `gcc -O3` (e.g., `1.02x` faster on SPSC lock-free rings and `1.04x` faster on 512-bit SWAR Kanerva SDM search) and `rustc -O` (`1.01x` faster on Mamba-2 ternary matvec and `1.07x` faster on Ozaki-II RNS-CRT exact linear algebra, with `2.03x` smaller binaries across the 15-category suite).

### 6. Write One Unified Kernel for All 5 GPU Shader Backends (`SPIR-V`, `WGSL`, `HLSL`, `GLSL`, `MSL`)

BuildLang eliminates host-vs-shader split-brain (`N106`, `#442`). One `.bld` source file compiles to all five modern GPU shader targets with static SSA uniformity verification (catching divergent `workgroupBarrier()` / `subgroupBallot()` deadlocks at compile time) and certified GPU polyhedral/subgroup translation validation (`buildlang.gpu-tv-cert/v1`).

Create `fma_reduce_gpu.bld`:

```build
#[compute]
#[workgroup_size(64, 1, 1)]
fn unified_fma_reduce(gid: u32, a: f32, b: f32, c: f32) -> f32 {
    let acc: f32 = fma(a, b, c);
    acc
}
```

Emit all five GPU targets and verify the GPU translation-validation certificate:

```bash
# 1. Vulkan SPIR-V binary + GPU translation-validation certificate
buildc fma_reduce_gpu.bld --target spirv --entry unified_fma_reduce --emit-gpu-cert fma_gpu.cert.json -o fma_reduce.spv
buildc verify-cert fma_gpu.cert.json

# 2. WebGPU WGSL
buildc fma_reduce_gpu.bld --target wgsl --entry unified_fma_reduce -o fma_reduce.wgsl

# 3. DirectX 12 HLSL
buildc fma_reduce_gpu.bld --target hlsl --entry unified_fma_reduce -o fma_reduce.hlsl

# 4. OpenGL / Vulkan GLSL
buildc fma_reduce_gpu.bld --target glsl --entry unified_fma_reduce -o fma_reduce.glsl

# 5. Apple Metal 3.1 MSL
buildc fma_reduce_gpu.bld --target msl --entry unified_fma_reduce -o fma_reduce.metal
```

### 7. Compile to Zero-Dependency WebAssembly (`WASM`) and Bare-Metal ISAs

Every pure BuildLang module can target browser/V8 WebAssembly, LLVM IR, C static libraries (`--emit staticlib` + `--emit header`), or direct machine targets (`x86_64-native`, `arm64`, `riscv64`):

```bash
# Emit standalone WebAssembly (.wasm) for browser or Node V8 execution
buildc ledger_transfer.bld --target wasm -O 3 -o ledger_transfer.wasm

# Build a C-ABI static library and matching C/C++ header for embedding in host engines
buildc build . --release --emit staticlib
buildc build . --release --emit header
```

### 8. Synthesize Cycle-Accurate Ring -1 Verilog RTL (`--target verilog`)

Because BuildLang tracks bit widths, bounded loops, and pure state transitions explicitly, the same verified algorithm lowers directly to synthesizable synchronous Verilog RTL (`N90` Ring -1 hardware backend) for FPGAs and ASIC flows:

```bash
# Lower a deterministic BuildLang datapath or FSM directly to synthesizable Verilog RTL (.v)
buildc ledger_transfer.bld --target verilog -O 3 -o ledger_transfer.v
```

You write, test, and prove the state machine once in BuildLang, verify `0`-ULP test vectors via `buildc run --emit-receipt`, and emit synthesizable `.v` RTL from the exact same AST and MIR.

---

## Part 3: Using the 7-Domain Standard Library (`stdlib/domains/`) & BuildDB (`qdb`)

BuildLang v2.11.1 ships seven domain-specialized, `0`-ULP deterministic modules inside `stdlib/domains/` (`N105`, `#440`):

| Module | Domain Capabilities |
|---|---|
| `stdlib/domains/systems_lockfree.bld` | Lock-free SPSC DMA ring buffers, deterministic protocol FSMs, bounded arenas |
| `stdlib/domains/rns_crt_linalg.bld` | Exact Ozaki-II RNS-CRT matrix multiplication and Garner reconstruction (zero rounding drift) |
| `stdlib/domains/pqc_crypto.bld` | Post-quantum NIST FIPS 203 ML-KEM (`q = 3329`, `n = 256`) constant-time NTT / INTT |
| `stdlib/domains/hybrid_render.bld` | SVO voxel + BVH polygon ray-marching, 8-quad octa-hull CSG SDF, 8-strip octahedral impostors |
| `stdlib/domains/audio_dsp.bld` | `48 kHz` Q16.16 Direct-Form II biquad cascades and Navier-plate physical modal banks |
| `stdlib/domains/symplectic_physics.bld` | Energy-conserving Stormer-Verlet integrators, renormalization-group multigrid, Fast Walsh-Hadamard |
| `stdlib/domains/vsa_sdm_ml.bld` | 2-bit packed ternary shift-add matvec (Mamba-2 / BitNet) and 512-bit SWAR Kanerva SDM search |

Run the full domain integration suite or benchmark all 15 categories locally:

```bash
buildc run --release stdlib/domains/domains_integration_test.bld
bash reproduce/run_independent.sh
buildc benchmarks/categorical_2026_12/run_benchmarks.bld -O 2 -o run_benchmarks && ./run_benchmarks buildc 5 linux
```

### Next Steps

- **Migrate existing code or binaries:** [docs/MIGRATION-AND-TRANSPILER-GUIDE.md](MIGRATION-AND-TRANSPILER-GUIDE.md) (`buildc` / `port` 12-language source transpiler, `debuild` `192,797` funcs/s binary lifter, and domain playbooks from Python/NumPy, SQLite, CUDA FP64, PyTorch Transformers, and Slang/DXC).
- **Capability Effect System:** [docs/EFFECTS_GUIDE.md](EFFECTS_GUIDE.md)
- **Data-Parallel `par_for` & `par_map`:** [docs/PARALLEL.md](PARALLEL.md)
- **Scientific Output Receipts & Dimensional Units:** [docs/SCIENTIFIC-RECEIPT.md](SCIENTIFIC-RECEIPT.md) and [docs/DIMENSIONAL-ANALYSIS.md](DIMENSIONAL-ANALYSIS.md)
