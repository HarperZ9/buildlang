# BuildLang Vision: Language, Database, and Hardware Stack (v2.1.0, 2026-12-02)

> **Updated 2026-12-02 to BuildLang v2.1.0 ground truth.** The original 2026-11-02 architectural vision is preserved below with every status table synchronized to verified `v2.1.0` reality. For live neutral-VM benchmark numbers and cryptographic self-hosting receipts, see `STATUS.md`, `reproduce/`, and `.github/workflows/independent-reproduction.yml`.

The author, 2026-11-02:

> "We are going to make BuildLang the best language in the world, and make it very simple
> to automatically migrate everything at the click of a button using BuildDB/BuildQL
> (BDB/BQL), and auto migration of languages to native running programs, self compiling,
> hardware level control (machine), low<->high hierarchy and structure with elegant
> design. Also connecting the relation of the RAM, CPU, GPU, and Motherboard to better
> interoperate, and build new architectures that improve the next horizon of computing."

## 1. Shipped and CI-Verified Foundations (v2.1.0)

Every capability listed below is checked by automated tests or neutral GitHub-hosted CI workflows in this repository:

| Subsystem | Location | Status (v2.1.0) | Independent Evidence |
|---|---|---|---|
| **Stage 0 Host Compiler (`buildc v2.1.0`)** | `compiler/` | Shipped and CI-gated | `0` open feature gaps (`tests/features/GAPS.txt`), Polonius + Austral linear ownership (`--strict-ownership`), V7 e-graph superoptimizer (`--emit-cert`, `verify-cert`), SMT contract prover (`buildc verify`), `.github/workflows/ci.yml`. |
| **Stage 1/2/3 Self-Hosted Compiler** | `universe/selfhost/buildc_selfhost_quadarch.bld` | Shipped and CI-verified | `55,791`-token pure-BuildLang compiler reaches `stage2.c == stage3.c` SHA-256 fixed point and directly emits standalone `x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, and `wasm` binaries with zero C compiler or linker (`.github/workflows/independent-reproduction.yml`). |
| **BuildDB and BuildQL (`qdb`)** | `bdb/db.bld`, `compiler/src/bql/` | Shipped and CI-gated | `314` SQL regression checks, `2,000/2,000` SQLite differential agreement, `10,000/10,000` seeded power-cut recovery (`4 KiB` FNV-1a page checksums), `bdb/lib` prepared C API, and 3-way TPC-H Q1/Q6 + indexed parity vs stock SQLite 3 (`reproduce/tpch_sql/`, `.github/workflows/bdb.yml`). |
| **Unified 5-Backend GPU Shader IR** | `compiler/src/gpu/`, `universe/omniverse/buildlang_unified_shader_*_n106.bld` | Shipped and CI-verified | Single `.bld` source emits `SPIR-V` (`spirv-val` Vulkan 1.0 PASS + `buildlang.gpu-tv-cert/v1`), `WGSL`, `HLSL`, `GLSL`, and `Metal 3.1 MSL`, plus static uniformity/layout verification and bounded-fuel VM. |
| **Standard Industry Benchmarks** | `reproduce/`, `benchmarks/categorical_2026_12/` | Shipped and CI-verified (OIDC-attested) | Zero-Python pure-BuildLang harness (`reproduce/verify_independent_claims.bld` + `Dockerfile.reproduce`) comparing BuildLang against stock `gcc -O3 -march=native`, `rustc -C opt-level=3 -C target-cpu=native`, and stock `SQLite 3` across PolyBench/C 4.2.1, CLBG, Costas, WAND, 0-ULP DETMATH, and TPC-H SQL. |
| **12-Language Migration (`port/`) and Binary Lifter (`debuild`)** | `port/`, `universe/omniverse/debuild_*` | Shipped and CI-tested | Deterministic source transpilation from C, C++, Rust, Python, TypeScript, JavaScript, Go, Zig, Lua, SQL, HLSL/GLSL/WGSL, and Verilog with fail-closed refusal (`exit 2`), plus PE64/ELF64/Mach-O/WASM binary lifting (`.github/workflows/port.yml`, `port-universal.yml`). |
| **BuildTeX Typesetting (`typeset/`)** | `typeset/` | Merged and CI-tested | Knuth-Plass line breaking and document layout engine (`buildlang.doc/v0`) verified in `.github/workflows/ci.yml`. |
| **WebAssembly & Verilog RTL** | `compiler/src/codegen/backend/` | Shipped and verified | Direct binary `.wasm` modules powering zero-JS-dependency browser apps plus synchronous Ring -1 Verilog RTL (`--target verilog`). |
| **Editor & Agent Tooling** | `editors/`, `compiler/src/lsp/`, `skills/` | Shipped and CI-tested | VS Code extension, TextMate grammar, bundled `buildc lsp`, and read-only stdio `buildc mcp` (`.github/workflows/editors.yml`). |

## 2. Honest Competitive Comparison and Active Engineering Gaps

Where BuildLang leads, matches, or still trails mature toolchains as of `v2.1.0`:

| Area | Peer Toolchains | Verified v2.1.0 Reality | Active 2026-2027 Target |
|---|---|---|---|
| **Capability Effects & Offline Receipts** | Koka, OCaml 5, Zig explicit I/O | **Shipped differentiator:** ten built-in capabilities tracked across closures, fields, and `par_for`; source-bound check receipts, scientific runtime receipts, and fail-closed superopt/GPU certificates (`verify-cert`). | Multi-shot algebraic effect handlers and full effect-polymorphic standard libraries. |
| **Runtime Speed & Determinism** | C (`gcc -O3 -march=native`), Rust (`rustc -O3 native`), SQLite 3 | **Verified in neutral CI (`reproduce/`):** matches or beats native C/Rust on Mandelbrot, lock-free SPSC rings, 512-bit SWAR SDM, Mamba-2 ternary matvec, and RNS-CRT; beats stock SQLite 3 on WAND retrieval and compiled columnar TPC-H; trails unchecked C/Rust by `1.2x` to `2.2x` on bounds-checked PolyBench/C 4.2.1 dense loops while keeping every bounds check, overflow trap, and strict IEEE-754 `DETMATH` non-FMA guarantee. | Proved bounds-check elimination on affine loops via `buildc verify` so PolyBench/C kernels reach `<= 1.05x` of `gcc -O3 -march=native` without sacrificing memory safety. |
| **Memory Safety & Reclamation** | Rust | **Active hardening:** Polonius CFG + Austral linear ownership (`--strict-ownership`) enforces linear consumption and catches use-after-move / dangling escapes statically; runtime heap reclamation continues expanding across all container types. | Default-on zero-leak drop insertion for all nested heap containers across every backend. |
| **Self-Hosting** | Rust, Zig, Go | **Core systems compiler self-hosted (`universe/selfhost/buildc_selfhost_quadarch.bld`):** Stage 2 == Stage 3 C fixed point plus zero-C 5-ISA binary emission (`x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, `wasm`). Full type inference, ownership, SMT prover, and GPU IR remain in Stage 0 Rust (`compiler/`). | Incrementally port the Stage 0 ownership checker, superoptimizer, and GPU IR into the self-hosted compiler. |
| **GPU Compute & Graphics** | CUDA C++, Slang, DXC, Naga | **Shipped 5-backend Shader IR (`N106`) + Fused Ozaki-II RNS-CRT (`N97`):** compiles one `.bld` source to `SPIR-V`, `WGSL`, `HLSL`, `GLSL`, and `MSL` with `spirv-val` PASS and `buildlang.gpu-tv-cert/v1`. Note on `N97` Ozaki-II `8.29x` FP64 result: measured against consumer RTX 4090 hardware `FP64` (which is architecturally throttled at `1:64` vs FP32/INT8 Tensor throughput; datacenter H100/A100 GPUs have `1:2` native FP64 ratios). | Expanded physical device execution tests across Vulkan, D3D12, WebGPU, and Metal CI runners. |
| **Formal Proofs** | Lean 4, Rocq | **Shipped `buildc verify` + `verify-cert`:** discharges `requires`/`ensures` contracts and independently checks e-graph MIR and GPU rewrites offline. | Richer inductive proofs and machine-checked export bridges to external theorem provers. |
| **Package Ecosystem** | Cargo, npm | Local content-hashed registry (`20` packages) and `buildc pkg` offline verification shipped; no public multi-tenant hosted package index yet. | Public content-addressed package mirror with mandatory capability-effect manifests. |

## 3. Architectural Principles Going Forward

1. **Zero-Trust Reproducibility:** Every performance, determinism, and self-hosting claim is backed by neutral GitHub-hosted CI logs, `Dockerfile.reproduce`, and OIDC-attested receipts under `reproduce/`.
2. **Honest Full-Distribution Reporting:** Wins, ties, and losses against stock `gcc -O3 -march=native`, `rustc -C opt-level=3 -C target-cpu=native`, and `SQLite 3` are reported side by side without cherry-picking.
3. **One Deterministic Substrate:** Language (`buildc`), database (`BuildDB`/`BuildQL`), shader IR (`N106`), typesetting (`BuildTeX`), migration (`port`/`debuild`), and zero-C native targets (`universe/selfhost/`) share one capability-checked, verifiable source of truth.
