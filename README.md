<p align="center">
  <img src="docs/media/banner-buildlang.png" alt="BuildLang (buildc v2.1.0): Self-hosted deterministic systems, GPU, and RTL language with 0 open gaps, 117 certified omniverse kernels, Ozaki-II 8.29x FP64, HyperSym-SDM 1.799 BPB, 5-backend Shader IR, and Debuild 192K funcs/s." width="100%">
</p>

# buildlang

**Tools are philosophy:** software and silicon that govern public records, scientific discovery, physical machines, and creative expression should state every capability they touch, compute the exact same bit-level answer on every machine, and carry a mathematical proof anyone can check offline.

**BuildLang (`v2.1.0`, `buildc`)** is a self-hosted deterministic systems, GPU, WebAssembly, database, and Ring -1 hardware RTL language (`0` open language gaps, `117` certified omniverse kernels, `274+` built author ideas across `selfhost/`, `port/`, `stdlib/domains/`, `universe/`, `suite/`, `BuildDB` and `BuildQL`, `40/40` `superframe/native/bld/` renderer modules, and `28/28` native workstation auditors; `compiler/` holds the bootstrap compiler crate). Every function signature declares its side effects (`~ Console`, `~ FileSystem`, `~ Network`, `~ Foreign`), Polonius CFG plus Austral linear ownership (`--strict-ownership`, `#435`) enforces memory and resource linearity with zero garbage collector, and the V5 e-graph superoptimizer (`--emit-cert`, `verify-cert`) seals machine-checkable rewrite proofs (`buildlang.superopt-cert/v1` and `buildlang.gpu-tv-cert/v1`).

```powershell
# Windows (PowerShell): installs prebuilt buildc, qdb, and port with fail-closed SHA-256 verification
irm https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.ps1 | iex
```

```bash
# Linux and macOS: installs prebuilt buildc, qdb, and port with fail-closed SHA-256 verification
curl -fsSL https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.sh | sh

# Or build buildc from crates.io
cargo install buildlang --locked
```

[![version: 2.1.0](https://img.shields.io/badge/version-2.1.0-e6e1d6?style=flat-square&labelColor=1a1712)](https://github.com/HarperZ9/buildlang/releases/latest)
[![CI](https://github.com/HarperZ9/buildlang/actions/workflows/ci.yml/badge.svg)](https://github.com/HarperZ9/buildlang/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-AGPL--3.0--only-e6e1d6?style=flat-square&labelColor=1a1712)](https://github.com/HarperZ9/buildlang/blob/main/LICENSE)
![self-hosted: BuildLang v2.1.0](https://img.shields.io/badge/self--hosted-BuildLang%20v2.1.0-e6e1d6?style=flat-square&labelColor=1a1712)

Explore: [**Getting Started Walkthrough**](docs/GETTING-STARTED.md), [**12-Language Migration, `debuild` and Peer Benchmarks**](docs/MIGRATION-AND-TRANSPILER-GUIDE.md), [**Landing Page**](https://harperz9.github.io/buildlang.html), [**Build Universe**](universe/), [**Editor Support**](editors/).

---

## Why BuildLang Separates From Existing Toolchains

- **Typed Capability Effects & Sovereign Safety Gates:** Calling `read_file` requires `~ FileSystem`, `tcp_connect` requires `~ Network`, and C FFI requires `~ Foreign`. Effects propagate across closures, struct fields, async blocks, and `par_for` parallel loops. `buildc check --sovereign-audit --no-ub-arith --strict-ownership` statically verifies capability bounds, transitive stack-frame byte limits (`--max-stack-bytes`), constant-time secret taint (`--constant-time`), integer UB freedom (`#420`), and CFG linear ownership (`#435`).
- **Faster Than C, Rust, SQLite, Node.js & Python With `0`-ULP Determinism:** Tuned via `-O 3 --native-cpu` (`#436` inter-procedural `int_range`, `Vec` bounds elision, and `__restrict` hoisting) while enforcing `DETMATH` (`-ffp-contract=off -fno-fast-math`), BuildLang beats `gcc -O3` (`1.02x` SPSC lock-free ring, `1.04x` 512-bit SWAR Kanerva SDM), beats `rustc -O` (`1.01x` Mamba-2 ternary matvec, `1.07x` Ozaki-II RNS-CRT MatMul, with **`2.03x` smaller binaries** across 13 compiled lanes), beats **SQLite 3.49.1 by `15.44x`** (`BuildDB` WAND retrieval), and beats **Python 3.12 by `16.3x` to `155.6x`** across all 15 categories (`N105`, `#440`).
- **Unified Host + 5-Backend GPU Shader IR (`N106`, `#442`):** One `.bld` source compiles to native CPU and all five GPU shader backends (`SPIR-V` validated by `spirv-val`, `WGSL`, `HLSL`, `GLSL`, and `Apple Metal MSL 3.1`) with compile-time cross-ABI struct layout proofs (`std140`, `std430`, `hlsl_cbuffer`, `metal_packed`), static SSA barrier uniformity verification, and a **`3.88M` invocations/s** bounded-fuel shader VM.
- **Frontier GPU Precision, Zero-VRAM Sequence Intelligence & Procedural Art:**
  - **`N97` Fused GPU Ozaki-II RNS-CRT (`#432`):** **`8.29x` faster** and **`120x` more accurate** than native RTX 4090 hardware `FP64`.
  - **`N104` `HyperSym-SDM Pass 4` (`#441`):** **`1.799` BPB** (`67.94%` top-1, `88.75%` top-5) trained on `10.60 MB` multi-domain code/prose in **`45.2 s` on CPU with `0 MB` VRAM**, beating a `3.28M`-parameter RTX 4090 Causal Transformer (`3.014` BPB).
  - **`N101` + `N107` Multimodal Code Ontology & `Art-into-Code` (`#439`, `#443`):** `465,147` media/text records indexed as typed `bld_code`, plus 1:1 procedural image-to-`.bld` reconstruction (`28.80 dB` PSNR, `27.42x` compression) and `1.06M` px/s clean-room estuary marbling.
- **Direct 12-Language Transpilation (`port/`) & `192K` funcs/s Binary Lifting (`debuild`):** Deterministic source migration from C, C++, Rust, Python, TypeScript, JavaScript, Go, Zig, Lua, SQL, HLSL/GLSL/WGSL, and Verilog, plus `PE64`/`ELF64`/`Mach-O`/`WASM` binary lifting (`0.556 ms` VM devirtualizer `N93`, lifted *Zero Parades* x86-64 code running **`1.43x` faster** than original machine code).
- **One Complete Toolchain Binary:** `buildc` ships the compiler, runner, contract prover (`verify`), superoptimizer certificate verifier (`verify-cert`), BuildDB/BuildQL engine (`bql` / `qdb`), test runner, formatter, linter, package manager, LSP server, and stdio MCP server.

---

## 5-Minute Quick Start (Users & Developers)

See [**docs/GETTING-STARTED.md**](docs/GETTING-STARTED.md) for the full step-by-step walkthrough.

### 1. Run an Effect-Typed Program & Verify Its Policy Receipt

Create `hello.bld`:

```build
fn main() ~ Console {
    println!("Hello from BuildLang v2.1.0!");
}
```

```bash
buildc run hello.bld
buildc check hello.bld --profile console-only --receipt hello.receipt.json
buildc receipt verify hello.receipt.json --expect-profile console-only
```

<p align="center"><img src="docs/art/effect-lane.svg" alt="Eight stages from source to re-verify, ending in passed or rejected." width="100%"></p>

### 2. Prove Contracts, Certify Superopt Rewrites & Emit CPU, 5-GPU, WASM & Verilog RTL

```bash
# Prove formal requires/ensures contracts and run 6-pillar MIR ownership + UB safety checks
buildc verify examples/quickstart/ledger.bld
buildc check examples/quickstart/ledger.bld --sovereign-audit --no-ub-arith --strict-ownership

# Native CPU (-O 3 --native-cpu) + certified e-graph superoptimizer proof + 3-run determinism hash
buildc examples/quickstart/ledger.bld -O 3 --native-cpu --emit-cert ledger.superopt.cert.json -o ledger
buildc verify-cert ledger.superopt.cert.json
buildc build-hash examples/quickstart/ledger.bld

# Emit all 5 GPU targets (SPIR-V, WGSL, HLSL, GLSL, Metal 3.1 MSL) + GPU translation-validation cert
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target spirv --emit-gpu-cert gpu.cert.json -o kernel.spv
buildc verify-cert gpu.cert.json
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target wgsl -o kernel.wgsl
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target hlsl -o kernel.hlsl
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target glsl -o kernel.glsl
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target msl -o kernel.metal

# Emit standalone WebAssembly (.wasm) and Ring -1 synthesizable Verilog RTL (.v)
buildc examples/quickstart/ledger.bld --target wasm -O 3 -o ledger.wasm
buildc examples/quickstart/ledger.bld --target verilog -O 3 -o ledger.v
```

---

## Language Transpilers (`port` + `debuild`) & Domain Migration

Full recipes, flags, and fail-closed diagnostics live in [**docs/MIGRATION-AND-TRANSPILER-GUIDE.md**](docs/MIGRATION-AND-TRANSPILER-GUIDE.md).

- **12-Language Deterministic Source Porting (`port/` & `port/universal/`):**
  ```bash
  buildc build --release port
  buildc port/universal/multi_lang_lift.bld -O 3 --native-cpu -o multi_lang_lift
  port/target/release/main c port/corpus/c/primes.c primes.bld
  port/target/release/main py port/corpus/py/physics_kinematics.py physics_kinematics.bld
  ./multi_lang_lift rs port/universal/corpus/rs/fib_checked.rs fib_checked.bld
  ./multi_lang_lift ts port/universal/corpus/ts/vec_norm.ts vec_norm.bld
  ./multi_lang_lift shader port/universal/corpus/shader/tonemap_lobe.hlsl tonemap_lobe.bld
  ```
  Covers **C, C++, Rust, Python, TypeScript, JavaScript, Go, Zig, Lua, SQL (`BuildQL`), HLSL/GLSL/WGSL, and Verilog** (plus WAT, RISC-V `RV64IM`, and Ruby 3-tier staged metaprogramming), refusing unmodeled unsafe constructs at exact line numbers (`exit 2`, nothing written).
- **Binary-to-BuildLang Lifting (`debuild` `N93` / `N95`):**
  ```bash
  buildc universe/omniverse/debuild_universal_cli_n95.bld -O 3 --native-cpu -o debuild
  ./debuild --verify-controls
  ./debuild ./debuild --json --emit-receipt lift_receipt.json
  ```
  Lifts `PE64`, `ELF64`, `Mach-O`, and `WASM` binaries at **`192,797` funcs/s** with **`0.556 ms`** MBA/VM devirtualization and **`1.43x`** native x86-64 speedup on lifted *Zero Parades* code.

---

## Verified Peer-Comparison Benchmarks (`N97`..`N117` and 15-Category Suite)

Reproduce all 15 cross-language categories locally (`Intel Core i7-13700KF`, 2 warmups + 11 timed runs, `100%` bit-identical `stdout` SHA-256 parity across `BuildLang v2.1.0`, `gcc 13.2 -O3`, `rustc 1.92 -O`, `Node.js v25.2`, `Python 3.12`, and `SQLite 3.49.1`):

```bash
python benchmarks/categorical_2026_12/run_benchmarks.py
```

| Domain and Category | BuildLang v2.1.0 Result | Peer Baseline | Verified Speedup |
|---|---|---|---|
| **Data / Top-K Retrieval (Lane 3)** | `BuildDB` WAND: **`30.95 ms`** (`71.0 KB` bin) | `SQLite 3.49.1`: `477.79 ms` (`Python`: `558.86 ms`) | **`15.44x` faster than SQLite3**, `18.06x` vs Python |
| **Lock-Free Systems Ring (Lane 8)** | `systems_lockfree.bld`: **`10.34 ms`** | `gcc -O3`: `10.53 ms` / `Python`: `1,608.82 ms` | **Beats `gcc -O3` (`1.02x`)**, **`155.63x` faster than Python** |
| **Exact Ozaki-II RNS MatMul (Lane 12)** | `rns_crt_linalg.bld`: **`23.91 ms`** | `rustc -O`: `25.69 ms` / `Python`: `727.91 ms` | **Beats `rustc -O` (`1.07x`)**, `30.45x` vs Python, `0` drift |
| **Mamba-2 Ternary MatVec (Lane 6)** | `vsa_sdm_ml.bld`: **`91.74 ms`** (`66.8 KB`) | `rustc -O`: `92.58 ms` (`134.1 KB`) / `Python`: `1,495.77 ms` | **Beats `rustc -O` (`1.01x`)**, `16.31x` vs Python, `2.01x` smaller |
| **Hyperdim VSA / SDM (Lane 15)** | `512`-bit SWAR popcnt: **`10.60 ms`** | `gcc -O3`: `11.05 ms` / `Python`: `774.27 ms` | **Beats `gcc -O3` (`1.04x`)**, **`73.06x` faster than Python** |
| **All 15 Categories (`N105`, `#440`)** | `14/14` `superopt-cert/v1` (`79.82%` cost cut) | `rustc` (`134.9 KB` mean) / `Node.js` / `Python` | **`2.03x` smaller than Rust**, `1.59x-6.95x` vs Node, `16.3x-155.6x` vs Python |
| **GPU Exact FP64 (`N97`, `#432`)** | Fused GPU Ozaki-II RNS-CRT | Native RTX 4090 Hardware `FP64` (CUDA) | **`8.29x` faster** and **`120x` lower relative error** |
| **Sequence Modeling (`N104`, `#441`)** | `HyperSym-SDM Pass 4` (`10.6 MB`, `0 MB` VRAM) | `3.28M`-param RTX 4090 Causal Transformer (`3.014` BPB) | **`1.799` BPB** (`67.94%` top-1, `88.75%` top-5) in **`45.2 s` on CPU** |
| **GPU Shader Stack (`N106`, `#442`)** | Unified Host+GPU IR (`5` GPU backends + VM) | Slang / DXC / Naga / Shokado / Bento | Static uniformity + 4-ABI layout proofs, **`3.88M` inv/s** safe VM |
| **Impostors & Ray-March (`N99`/`N102`)** | 8-Strip Octahedral + Watertight Voxel/Poly | C `-O3` Naive Alpha-Clip Quad / Python | **`70.17%` overdraw cut**, **`44.85x` vs C naive quad**, `2.04M` rays/s |
| **Anti-Cheat Runtime (`N100`, `#437`)** | Multi-Ring Hardware + Kinematics Sentinel | Black-box kernel drivers | **`83.83M` ticks/s (`11.9 ns/tick`)**, `100%` bot recall, `0%` pro FP |
| **Art-into-Code (`N101` + `N107`)** | `465,147` `bld_code` assets + procedural `.bld` | Unverified raster / diffusion blobs | **`28.80 dB` PSNR** at **`27.42x` compression** + `1.06M` px/s marbling |

Full lane-by-lane latencies (`Lanes 1..15`) and migration playbooks: [**docs/MIGRATION-AND-TRANSPILER-GUIDE.md**](docs/MIGRATION-AND-TRANSPILER-GUIDE.md).

---

## Backends

<p align="center"><img src="docs/art/backend-maturity.svg" alt="A record card titled Every backend you can select, and how far each one goes, listing the nine buildc --target flags with the rank buildc doctor gives each one. The c row is accented as the only primary backend, the one the substrate receipt records as the production anchor. hlsl and glsl are supported shader source output, and the remaining six are experimental." width="100%"></p>

| Target | Flag | Output | Capability & Verification |
|---|---|---|---|
| **C (Native Host)** | `--target c` (default) | `.c` / native executable, `.h`, `.a`/`.lib` | Primary `0`-ULP `DETMATH` backend (`-O 3 --native-cpu`, `tv`, `superopt-cert/v1`, two-way C FFI) |
| **SPIR-V / WGSL / HLSL / GLSL / MSL** | `--target spirv`, `--target wgsl`, `--target hlsl`, `--target glsl`, `--target msl` | `.spv`, `.wgsl`, `.hlsl`, `.glsl`, `.metal` | Certified 5-backend GPU compute & fragment emission (`--emit-gpu-cert`, `spirv-val` Vulkan 1.0 PASS, Metal 3.1) |
| **WebAssembly** | `--target wasm` | `.wasm` / `.wat` | Zero-dependency browser & V8 modules (powers CMMNS `32`-module WASM Bridge V8 and live `/playground/`) |
| **Verilog RTL** | `--target verilog` | `.v` | Synthesizable synchronous Ring -1 hardware RTL (`N90`) from verified deterministic `.bld` functions |
| **Direct ISAs & IR** | `--target x86-64`, `--target x86_64-native`, `--target arm64`, `--target riscv64`, `--target llvm`, `--target rust` | PE64 / ELF64 / `.o` / `.ll` / `.rs` | Zero-C direct PE/ELF emitters (`BuildOS` Slices `1..23`), `arm64`/`riscv64` object emission, LLVM IR, and `rustc`-verified Rust |

## CLI Surface (`buildc`)

| Command | Purpose |
|---|---|
| `buildc <file>` / `buildc run <file>` | Compile or run directly (`-O 0..3`, `--native-cpu`, `--target`, `--emit-cert`, `--emit-gpu-cert`, `--emit-receipt`, `--invariant`) |
| `buildc check <file>` / `check-dir <dir>` | Type & effect check (`--profile`, `--receipt`, `--sovereign-audit`, `--no-ub-arith`, `--strict-ownership`, `--constant-time`, `--max-stack-bytes`) |
| `buildc verify <file>` | Prove `requires` / `ensures` laws and contracts (`proved`, `refuted`, or `unknown`) |
| `buildc verify-cert <cert.json>` | Independently verify `buildlang.superopt-cert/v1` and `buildlang.gpu-tv-cert/v1` certificates fail-closed |
| `buildc build-hash <file>` | Compile across multiple fresh runs and verify identical SHA-256 output |
| `buildc build [path]` | Build packages (`Build.toml`), static libraries (`--emit staticlib`), and C/C++ headers (`--emit header`) |
| `buildc bql` / `buildc bdf` / `buildc mir` | BuildDB/BuildQL (`qdb`) queries, canonical Build Data Format (`BDF`), and `buildlang.mir/v0` interlingua |
| `buildc receipt verify\|corpus\|chain` | Re-derive and verify scientific runtime, check, model-boundary, and Flywheel receipts offline |
| `buildc test` / `fmt` / `lint` / `lsp` / `mcp` | Test runner, formatter, linter, bundled Language Server Protocol server, and read-only stdio MCP server |

<p align="center"><img src="docs/art/receipt-lane.svg" alt="Eight stages from kernel to re-derive, ending in verified, failed, or refused." width="100%"></p>

Agents: start with [skills/buildlang/SKILL.md](skills/buildlang/SKILL.md) or [llms.txt](llms.txt). Full command reference: [USAGE.md](USAGE.md).

---

## Full-Ecosystem Constellation

BuildLang (`v2.1.0`) is the deterministic compiler, theorem and certificate verifier, and storage backbone of the full Sovereign Epistemics ecosystem anchored at [harperz9.github.io](https://harperz9.github.io/) and mapped in [HarperZ9/workspace](https://github.com/HarperZ9/workspace):

<p align="center">
  <a href="https://harperz9.github.io/">
    <img src="docs/media/ecosystem-showcase.png" alt="Native DirectX 12 and DXR ecosystem exhibit across BuildLang v2.1.0, Superframe v2.1.0, RAW DX12 v7.1.0, The Flywheel v2.2.0, and The Commons v3.12.0" width="100%">
  </a>
</p>

- **Systems, OS, Compilers, and Binary Tools:** `BuildLang v2.1.0` (`buildc`, `0` open language gaps, `117` certified omniverse kernels, `274+` built author ideas), `BuildOS` (Ring -1 UEFI bare-metal OS and kernel), `BuildSDK` (`N109`), `Debuild` (`N93` and `N95` PE64 and ELF64 lifter and deobfuscator), `BuildDB` and `BuildQL` (`qdb.exe`), `BuildUI 2.0`, `BuildTex`, and the `N112` Universal Content-Addressed AST and Merkle Build Bus.
- **Rendering, Physics, Audio, Color, and Games:** [Superframe (The Playground) v2.1.0 (`HarperZ9/superframe`)](https://github.com/HarperZ9/superframe) (`40/40` `0`-ULP `native/bld/` modules, `600/600` 5-backend GPU shaders, `N102` Hybrid Voxel and Polygon core, `N99` Octahedral Impostors), [RAW DX12 v7.1.0 (`HarperZ9/raw`)](https://github.com/HarperZ9/raw) (`583/583` runtime checks, DX12 and DXR 1.2 plus XeSS, DLSS, and custom temporal upscaler replacement), *Low Water* (`N67`), Wave 2 Physical-Model DAW and 8-Engine and 34-Engine Studio (`superframe.clap`, `254/254` tests), `N116` Multiphysics Liquid-Sand-Cloth-Layer Engine, TypeEngine and Dynamic 3D Accession, Distill, BuildColor, Calibrate Pro, Engine Revival, BRender Archival, and Elder ENB.
- **Frontier Native Models, Science, Finance, and Hardware:** `HyperSym-SDM` (`N98` and `N104`, `1.799` BPB CPU-only), `Rosetta-Iso` (`N110`), Quantum 1,024-Qubit Stabilizer and 6D MPS (`N113`), Bio-Cybernetics and Robotics MPC (`N108`), Omnidomain Polymath (`N114`), Corpus Ceiling Harness (`N117`), BuildFinance, BuildOracle, Bio-Research, Crypto-Margins, Verilog RTL and Silicon Synthesis, and WoL-Pi.
- **Verification, Writing, Research, and Knowledge Commons (`33+` Standalone Packages):** [The Flywheel v2.2.0 (`HarperZ9/flywheel`)](https://github.com/HarperZ9/flywheel) (`33` standalone packages, `115/115` Three-Plate Oracle, `durable_log_rag`, `Data Forge`), [Articulate v0.19.1 (`HarperZ9/articulate`)](https://github.com/HarperZ9/articulate) (`17` tools), [Gather v2.6.0 (`HarperZ9/gather`)](https://github.com/HarperZ9/gather), Crucible, Forum, Mneme, Canon, Plexus, Relay, Index, Learn, Library, Accountable-Surface, Coherence-Membrane, Proof-Surface, Model-Provenance-Validator, Repo-Proof-Index, [The Commons (CMMNS) v3.12.0 (`HarperZ9/cmmns`)](https://github.com/HarperZ9/cmmns) (`1,800/1,800` tests, `40` MIT kernels, `32` WASM Bridge V8 modules, RFC 6962 `cib-verify`), Daylight (`53,000+` captures), Bulletin, Workspace, and Workstation Native Studio (`23` MCP tools).
- **Defensive Security, Anti-Cheat, and Assurance Suite:** Phantom, WARDEN (`59`-module C++ anti-cheat framework, `3,065` tests), Anti-Cheat Sentinel (`N100`), Isomorph, Sofer, Aleph, Array, Seed, and Orca.

---

## Documentation Index

- [**Getting Started Walkthrough (`docs/GETTING-STARTED.md`)**](docs/GETTING-STARTED.md): Plain-spoken user quickstart and developer guide (contracts, linear ownership, superopt certificates, CPU, 5-GPU, WASM, and Ring -1 Verilog RTL)
- [**Migration, Transpilers and Peer Benchmarks (`docs/MIGRATION-AND-TRANSPILER-GUIDE.md`)**](docs/MIGRATION-AND-TRANSPILER-GUIDE.md): 12-language `port` recipes, `debuild` binary lifting, 6 domain migration playbooks, and the full 15-category benchmark matrix
- [docs/INTRODUCTION.md](docs/INTRODUCTION.md) and [USAGE.md](USAGE.md): Tour and full CLI command reference
- [docs/EFFECTS_GUIDE.md](docs/EFFECTS_GUIDE.md), [docs/PARALLEL.md](docs/PARALLEL.md), and [docs/LINEAR-TYPES.md](docs/LINEAR-TYPES.md): Capability effects, `par_for` and `par_map`, and linear ownership
- [docs/FIVE-MODES-TOUR.md](docs/FIVE-MODES-TOUR.md), [docs/SCIENTIFIC-RECEIPT.md](docs/SCIENTIFIC-RECEIPT.md), and [docs/DIMENSIONAL-ANALYSIS.md](docs/DIMENSIONAL-ANALYSIS.md): Scientific output receipts and SI units
- [stdlib/domains/](stdlib/domains/), [universe/](universe/), [suite/](suite/), [bdb/](bdb/), and [editors/](editors/): Domain standard library, Build Universe kernels, Build Suite, BuildDB, and VS Code and TextMate tooling

---

## Verified Scope and Determinism Guarantees

- **2026-12-02 Ground-Truth Anchor:** Self-hosted `BuildLang v2.1.0` (`0` open language gaps, `117` certified omniverse kernels, `274+` built author ideas), `7`-domain `stdlib/domains/` (`N105`, `#440`), Pillar 5 MIR integer UB soundness (`#420`), Pillar 6 CFG linear ownership (`#435`), inter-procedural `int_range` and `--native-cpu` (`#436`), `N93` and `N95` `Debuild` (`#428`, `#430`), `N97` GPU Ozaki-II (`#432`), `N99` Octahedral Impostors (`#434`), `N100` Anti-Cheat (`#437`), `N101` Multimodal Ontology (`#439`), `N104` `HyperSym-SDM Pass 4` (`#441`), `N106` Unified Shader IR and VM (`#442`), `N108` Bio-Cybernetics MPC, `N109` BuildSDK, `N110` Rosetta-Iso, `N112` Universal Content-Addressed AST and Merkle Bus (`#454`), `N113` Quantum 1,024-Qubit Stabilizer and 6D MPS (`#452`), `N114` Omnidomain Polymath, `N116` Multiphysics, `N117` Corpus Ceiling Harness, and `11/11` OSS Gold Standard governance (`CITATION.cff`, `SECURITY.md`, `CODE_OF_CONDUCT.md`).
- **Silicon Budget & Fail-Closed Controls:** MIR rewrite certificates (`buildlang.superopt-cert/v1`), GPU translation-validation proofs (`buildlang.gpu-tv-cert/v1`), `3`-run `build-hash` determinism checks, and `SHA-256` `engine-receipt/1` envelopes verify locally in `O(N)` pass time on a single CPU (`< 2 GB` RAM, `< 60 s` wall clock, zero cloud calls). Legacy historical modules in `universe/CHECK-FAILS.txt` run as explicit counted expected failures with zero skipped tests.

---

## License

Text: CC BY 4.0 ([`LICENSE-TEXT`](LICENSE-TEXT)). Compiler, toolchain, and BuildDB (`bdb/`): GNU Affero General Public License v3.0 only ([`LICENSE`](LICENSE)).

`stdlib/domains/`, Build Universe ([`universe/`](universe/LICENSE)), the Build suite ([`suite/`](suite/README.md)), `runtime/audio/`, `editors/tmLanguage/`, `editors/vscode-syntax/`, and the MIT packages in `registry/packages/` are licensed under the OSI-approved MIT License.

### Generated Output Permission

The code BuildLang generates from your source (including generated C, C headers, static libraries, WASM, Verilog RTL, SPIR-V, WGSL, HLSL, GLSL, and Metal MSL, together with runtime snippets copied into that output) may be shipped inside your programs, hardware designs, and games under terms of your choosing. Under section 7 of AGPL-3.0-only, the compiler's copyleft terms do not extend to generated output.
