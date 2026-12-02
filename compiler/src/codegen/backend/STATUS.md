# Status: compiler/src/codegen/backend/ (v2.1.0, 2026-12-02)

Last audited: `2026-12-02` (`BuildLang v2.1.0`). This document replaces the historical `2026-06-15` wind-down inventory with an exact, verified accounting of every code-generation backend in `buildc` (`compiler/src/codegen/backend/`) and its companion self-hosted zero-C emitter (`universe/selfhost/buildc_selfhost_quadarch.bld`).

## Summary Matrix

| Target Flag (`buildc --target`) | Output Format | Maturity Tier | What Is Verified in CI | Honest Scope Boundary |
|---|---|---|---|---|
| `c` (default) | C99 + native executable, `.h`, `.a`/`.lib` | **Primary Production Anchor** | Full language (`GAPS=0`), `0`-ULP `DETMATH` (`-ffp-contract=off -fno-fast-math`), `--native-cpu`, V7 superopt (`buildlang.superopt-cert/v1`), `BuildDB` (`bdb/db.bld`), `PolyBench 4.2.1` + `CLBG` + `TPC-H` in `reproduce/`. | Relies on a host C compiler (`gcc`, `clang`, or MSVC) for final machine-code lowering and linking. |
| `spirv` | Binary SPIR-V (`.spv`) | **Certified GPU Backend (`N106`)** | `spirv-val` Vulkan 1.0 validation PASS, `buildlang.gpu-tv-cert/v1` offline verification PASS, Mesa lavapipe GPU device dispatch (`--features gpu` in `ci.yml`), verified in `independent-reproduction.yml`. | Covers GPU compute/fragment shader subset; host-only syscalls/strings are refused at compile time. |
| `wgsl`, `hlsl`, `glsl`, `msl` | WebGPU WGSL, DXC HLSL, GLSL 450, Apple Metal 3.1 MSL | **Certified Multi-GPU Backends (`N106`)** | Single-source 5-backend emission from `buildlang_unified_shader_kernel_n106.bld`, cross-ABI struct layout checks (`std140`, `std430`, HLSL `cbuffer`, Metal packed), `dxc` and `glslangValidator` CI checks. | Shader source output; runtime device execution on Windows D3D12 / Metal hardware is outside Linux CI runners. |
| `wasm` / `wat` | Binary WebAssembly 1.0 (`.wasm`) / WAT | **Verified Binary Module Backend** | Direct compiler-encoded `.wasm` binary (no LLVM/wabt required), Node.js execution parity (`compiler/tests/wasm_node.rs`), powers live zero-JS-dependency browser apps. | Covers core numeric, control-flow, linear-memory, and host-import subset; full OS/POSIX I/O is refused. |
| `verilog` | Synthesizable Verilog RTL (`.v`) | **Verified Hardware RTL Backend (`N90`)** | Synchronous fixed-point/integer datapath emission and 1,000-vector parity + planted bit-flip tests (`compiler/tests/wave49c_reshade_verilog_as_bytes.rs`). | Covers synchronous integer/fixed-point hardware subset; dynamic heap allocation is refused. |
| `x86_64-native` (`x86_64-windows`, `x86_64-linux`) | Standalone PE32+ (`.exe`) or ELF64 binary | **Direct Zero-C Native Emitter** | Writes complete runnable PE64/ELF64 executables with zero C compiler, assembler, or linker (`compiler/tests/native_exe.rs`, `9/9` stdout parity vs C backend + planted-fault control). | Covers 64-bit integer, bool, arithmetic, loops, calls, recursion, and `println!`; floats, structs, and `Vec` fail closed with explicit diagnostics. |
| `x86-64`, `arm64`, `riscv64` | Assembly / object output | **Target ISA Research Lanes** | Unit-tested instruction encoding (`x86_64.rs`, `arm64.rs`, `riscv64.rs`) plus RV64 emulator tests. | Partial MIR coverage and external linker integration; not a substitute for `--target c` on arbitrary programs. |
| `llvm` | LLVM IR (`.ll`) | **Experimental IR Lane** | Valid LLVM IR emission for core MIR operations (`llvm.rs` unit tests). | Executable output requires external `clang`/`llc`; struct/index lowering remains partial. |
| `rust` | Rust source (`.rs`) | **Semantic-Corpus Validation Lane** | Executable stdout agreement with `rustc` across the semantic corpus (`generated_rust_runs`). | Covers semantic corpus subset rather than full language parity. |

## Companion Self-Hosted Zero-C Multi-ISA Compiler (`universe/selfhost/`)

Outside `compiler/src/codegen/backend/`, the pure-BuildLang self-hosted compiler `universe/selfhost/buildc_selfhost_quadarch.bld` independently implements five direct zero-C binary emitters (`x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, and `wasm`) alongside a self-compiling C99 backend:

- **Stage 2 == Stage 3 fixed point:** `stage1_quadarch` and `stage2_quadarch` emit byte-identical `326,979`-byte C99 output when compiling `buildc_selfhost_quadarch.bld`.
- **Zero-C 5-target Stage 1 == Stage 2 parity:** Both stages emit byte-identical PE32+ (`8,704 B`), x86-64 ELF64 (`11,305 B`), ARM64 ELF64 (`12,844 B`), RISC-V 64 ELF64 (`12,520 B`), and WebAssembly 1.0 (`2,901 B`) binaries for `universe/selfhost/buildc_micro_zeroc.bld` with zero `gcc`, zero `rustc`, and zero external linker invocations.
- **Live host execution:** `.github/workflows/independent-reproduction.yml` directly executes the zero-C Stage-2 binary on both `windows-latest` (`s2_x64-pe.exe`) and `ubuntu-latest` (`s2_x64-elf.bin`) and verifies its stdout SHA-256.

## Note on `buildc doctor` Labels

`buildc doctor` intentionally keeps conservative maturity labels (`primary` for `c`, `supported` for `hlsl`/`glsl`, `experimental` for narrow-subset backends) tied to the compiler's own substrate receipt tests so no partial-subset backend is overstated as supporting 100% of MIR. See `STATUS.md` and `reproduce/METHODOLOGY_AND_BASELINES.md` for full scope details.
