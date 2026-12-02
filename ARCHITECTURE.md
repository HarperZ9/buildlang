# BuildLang Architecture (v2.1.0, 2026-12-02)

BuildLang (`buildc v2.1.0`) is a deterministic, capability-effect-typed systems, scientific compute, database, WebAssembly, GPU shader, and hardware RTL language. This document maps every active directory in the repository, distinguishes clearly between the Stage 0 host compiler and the Stage 1/2/3 self-hosted native compiler, and points to the automated verification suite for each subsystem.

## Repository Map

| Path | Language | Role and Current Verification Status |
|---|---|---|
| `compiler/` | Rust | **Stage 0 host compiler (`buildc v2.1.0`)**: full frontend, effect checker, Polonius + Austral linear ownership (`--strict-ownership`), MIR, V7 e-graph superoptimizer (`--emit-cert`, `verify-cert`), SMT contract prover (`verify`), 5-backend GPU Shader IR (`SPIR-V`, `WGSL`, `HLSL`, `GLSL`, `MSL`), WASM, Verilog RTL, `DETMATH` C99 backend, direct `x86_64-native` PE64/ELF64 emitter, `bql`, `bdf`, `fmt`, `lint`, `lsp`, `mcp`. Tested in `.github/workflows/ci.yml`. |
| `universe/selfhost/` | BuildLang | **Stage 1 -> Stage 2 -> Stage 3 self-hosted compiler ladder**: `buildc_selfhost_quadarch.bld` (202 KB, 55,791 tokens) compiles itself to a byte-identical `326,979`-byte C99 fixed point (`sha256(stage2.c) == sha256(stage3.c)`) and directly emits standalone binaries for `x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, and `wasm` with zero C compiler or linker. Verified in `.github/workflows/independent-reproduction.yml`. |
| `reproduce/` | BuildLang, C99, Rust | **Zero-trust independent reproduction suite (`N123`)**: side-by-side identical-algorithm benchmarks (PolyBench/C 4.2.1, CLBG, Costas, WAND vs stock SQLite3, 0-ULP DETMATH, TPC-H Q1/Q6 SQL for BuildDB vs SQLite3), Stage0->Stage1->Stage2->Stage3 self-host checks, 5-backend GPU Shader IR checks, and planted tamper controls, driven by pure BuildLang (`reproduce/verify_independent_claims.bld`) and `Dockerfile.reproduce`. |
| `bdb/` | BuildLang | **BuildDB and BuildQL (`bdb/db.bld`, `qdb`)**: single-file SQL engine written in BuildLang with `4 KiB` FNV-1a page checksums, append-only WAL, sorted-array indexes, prepared C static library (`bdb/lib`), `314` SQL regression tests, `2,000/2,000` SQLite differential agreement, `10,000/10,000` seeded power-cut recovery, and TPC-H Q1/Q6 parity in `reproduce/tpch_sql/`. Verified in `.github/workflows/bdb.yml`. |
| `stdlib/` | BuildLang | Core standard library plus `stdlib/domains/` (`N105` 7-domain 0-ULP library: lock-free systems, RNS-CRT linear algebra, PQC ML-KEM NTT, hybrid voxel/polygon rendering, audio DSP, symplectic physics, VSA/SDM ML). |
| `port/` | BuildLang | Deterministic 12-language source transpiler (`C`, `C++`, `Rust`, `Python`, `TypeScript`, `JavaScript`, `Go`, `Zig`, `Lua`, `SQL`, `HLSL`/`GLSL`/`WGSL`, `Verilog`) with fail-closed diagnostics (`exit 2`). Verified in `.github/workflows/port.yml` and `port-universal.yml`. |
| `typeset/` | BuildLang | BuildTeX typesetting and Knuth-Plass line-breaking engine (`buildlang.doc/v0`). Verified in `.github/workflows/ci.yml`. |
| `universe/` | BuildLang | Build Universe libraries and `universe/omniverse/` certified domain kernels (including `N93`/`N95` `Debuild` lifter, `N97` GPU Ozaki-II RNS-CRT, `N100` Anti-Cheat Sentinel, `N104` `HyperSym-SDM`, `N106` Unified Shader IR and VM, `N112` Universal AST Bus, `N119` Sovereign SSA Forge, `N120`..`N122`). Verified in `.github/workflows/universe.yml`. |
| `benchmarks/` | BuildLang, C, Rust, JS | `benchmarks/categorical_2026_12/` 15-category cross-language benchmark suite with pure-BuildLang runner `run_benchmarks.bld`. |
| `tests/` | BuildLang | `tests/features/` (`0` open gaps in `GAPS.txt`), `tests/detmath/` (`0`-ULP IEEE-754 golden vectors), `tests/programs/`, `tests/proofkernel/`, and differential suites. |
| `editors/` | TypeScript, JSON | VS Code extension (`editors/vscode/`) and TextMate grammar (`editors/tmLanguage/`) wired to `buildc lsp`. Verified in `.github/workflows/editors.yml`. |
| `buildlang/` | BuildLang | Historical early-2026 aspirational design archive retained for provenance; superseded by `compiler/` and `universe/selfhost/`. |

## Compilation Pipelines

### 1. Optimizing Host Pipeline (`buildc`, Default `--target c`)

```text
.bld source
  -> Lexer & Pratt Parser (compiler/src/lexer, parser)
  -> Hindley-Milner Type, Unit & Capability-Effect Checker (compiler/src/types)
  -> Polonius CFG + Austral Linear Ownership Gate (--strict-ownership)
  -> Typed MIR & Drop Insertion (compiler/src/codegen/ir.rs)
  -> V7 E-Graph Superoptimizer (--superopt, --emit-cert -> buildlang.superopt-cert/v1)
  -> C99 DETMATH Emitter (-ffp-contract=off -fno-fast-math, --native-cpu)
  -> System C Compiler (gcc / clang / MSVC) -> Native Executable / Static Library
```

### 2. Multi-Backend GPU, WebAssembly, Hardware RTL, and Direct Native Pipelines (`buildc --target`)

- **5-Backend GPU Shader IR (`--target spirv|wgsl|hlsl|glsl|msl`):** Single `.bld` compute or fragment kernel compiles to all five GPU targets with `--emit-gpu-cert` (`buildlang.gpu-tv-cert/v1`), `spirv-val` Vulkan 1.0 validation, and cross-ABI layout verification (`std140`, `std430`, HLSL `cbuffer`, Metal packed).
- **WebAssembly (`--target wasm` / `wat`):** Direct binary `.wasm` emission powering zero-JS-dependency interactive browser kernels.
- **Ring -1 Verilog RTL (`--target verilog`):** Synchronous hardware RTL generation from deterministic `.bld` functions.
- **Direct Native Executables (`--target x86_64-native`, `x86_64-windows`, `x86_64-linux`):** Direct PE32+ and ELF64 emission from `buildc` with no C compiler, assembler, or linker for the supported integer/control-flow subset.

### 3. Self-Hosted Zero-C Pipeline (`universe/selfhost/buildc_selfhost_quadarch.bld`)

```text
Stage 0 (buildc) -> builds Stage 1 (stage1_quadarch)
Stage 1 -> compiles buildc_selfhost_quadarch.bld -> Stage 2 (stage2_quadarch.c -> stage2_quadarch)
Stage 2 -> compiles buildc_selfhost_quadarch.bld -> Stage 3 (stage3_quadarch.c)
Assert: sha256(stage2_quadarch.c) == sha256(stage3_quadarch.c)

Stage 1 & Stage 2 -> emit 5 standalone binaries with 0 gcc, 0 rustc, 0 linker:
  x64-pe (PE32+), x64-elf (ELF64), aarch64-elf (ARM64), rv64-elf (RISC-V 64), wasm (WASM 1.0)
Assert: sha256(stage1_target) == sha256(stage2_target) for 5/5 targets + live host execution
```

## CLI Surface (`buildc v2.1.0`)

```text
buildc <file> [flags]           Compile (-O 0..3, --native-cpu, --superopt, --target, --emit-cert, --emit-gpu-cert)
buildc run <file>               Compile and execute (--emit-receipt, --invariant)
buildc check <file>             Type, effect, and safety checks (--strict-ownership, --sovereign-audit, --no-ub-arith, --constant-time, --max-stack-bytes)
buildc verify <file>            SMT/SAT contract prover for requires/ensures laws
buildc verify-cert <cert.json>  Independent fail-closed verifier for superopt-cert/v1 and gpu-tv-cert/v1
buildc build-hash <file>        Multi-run deterministic build SHA-256 verification
buildc build [path]             Package build (Build.toml, --emit staticlib, --emit header)
buildc bql / bdf / mir          BuildDB/BuildQL program queries, canonical BDF, MIR JSON round-trip
buildc receipt verify|chain     Re-execute and verify scientific/check receipts offline
buildc test / fmt / lint / lsp / mcp / doctor / version
```

See [STATUS.md](STATUS.md), [compiler/src/codegen/backend/STATUS.md](compiler/src/codegen/backend/STATUS.md), and [reproduce/README.md](reproduce/README.md) for current verification receipts and exact backend coverage boundaries.
