# BuildLang Self-Hosting Progress (v2.1.0, 2026-12-02)

> **Status: Stage 1 -> Stage 2 -> Stage 3 fixed-point self-hosting and 5-target zero-C native emission are live and CI-verified in `universe/selfhost/buildc_selfhost_quadarch.bld`.** This document replaces the historical March 2026 exploratory log (`2026-03-21`), which predated `buildc v2.1.0`, `GAPS=0`, and the `universe/selfhost/` compiler ladder.

## Executive Summary

BuildLang separates two distinct compiler layers honestly and transparently:

1. **Stage 0 Host Compiler (`compiler/`, Rust, `buildc v2.1.0`):**
   Compiles the full BuildLang language with `0` open feature gaps (`tests/features/GAPS.txt`), Hindley-Milner type and capability-effect inference, Polonius CFG plus Austral linear ownership (`--strict-ownership`), V7 e-graph superoptimizer certificates (`--emit-cert`, `verify-cert`), SMT contract verification (`verify`), 5-backend GPU Shader IR (`SPIR-V`, `WGSL`, `HLSL`, `GLSL`, `MSL`), WebAssembly, Verilog RTL, `DETMATH` C99, and direct `x86_64-native` PE64/ELF64 emission.
2. **Stage 1 -> Stage 2 -> Stage 3 Self-Hosted Compiler (`universe/selfhost/buildc_selfhost_quadarch.bld`, pure BuildLang):**
   A `202 KB` (`55,791`-token) compiler written entirely in BuildLang that compiles itself to a byte-identical `326,979`-byte C99 fixed point (`sha256(stage2_quadarch.c) == sha256(stage3_quadarch.c)`) AND directly emits standalone executables and modules for five architectures (`x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, and `wasm`) with zero `gcc`, zero `rustc`, and zero external assembler or linker invocations during target emission.

## Verified Self-Hosting Ladder (`universe/selfhost/`)

| File | Slice | Capability | Verification Status |
|---|---|---|---|
| `universe/selfhost/buildc_selfhost_s3.bld` | Slice 3 | Lexer, parser, type checker (`struct`, `enum`, `match`), deterministic C99 backend | Stage 2 == Stage 3 SHA-256 fixed point |
| `universe/selfhost/buildc_selfhost_wasm.bld` | Slice 4 | Direct zero-C WebAssembly 1.0 binary encoder (`ULEB128`, `SLEB128`, control flow, recursion) | Valid `.wasm` (`00 61 73 6d`), Stage 1 == Stage 2 |
| `universe/selfhost/buildc_selfhost_x64.bld` | Slice 5 | Direct zero-C `x86-64` machine-code and Windows PE32+ executable emitter | Valid `MZ`/PE64 binary, runs natively |
| `universe/selfhost/buildc_selfhost_cross.bld` | Slice 6 | Unified table-driven emitter for `x64-pe`, `x64-elf`, and `wasm` | Cross-OS parity verified |
| `universe/selfhost/buildc_selfhost_io.bld` | Slice 7 | Native stdout (`WriteFile` PE64, `SYS_write` ELF64) and stack arrays `[i64; N]` | Native stdout execution verified |
| `universe/selfhost/buildc_selfhost_quadarch.bld` | Slices 8 and 9 | Five-target zero-C compiler (`x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, `wasm`) plus self-compiling C fixed point | CI-verified on `ubuntu-latest` and `windows-latest` |
| `universe/selfhost/buildc_micro_zeroc.bld` | Slice 10 | Pure-BuildLang zero-C micro-compiler payload compiled directly by Stage 1 and Stage 2 | `5/5` targets Stage 1 == Stage 2 SHA-256 identical; Stage 2 binary executes natively on Windows and Linux |

## Independent One-Command Verification

Every push and pull request runs the full Stage 0 -> Stage 1 -> Stage 2 -> Stage 3 bootstrap and 5-target zero-C parity check on GitHub-hosted `ubuntu-latest` and `windows-latest` runners via `.github/workflows/independent-reproduction.yml` and `reproduce/run_independent.sh`:

```bash
# Run the complete zero-trust suite (benchmarks, TPC-H SQL, self-host, 5-backend shaders)
bash reproduce/run_independent.sh

# Or run the Stage 0 -> Stage 1 -> Stage 2 -> Stage 3 bootstrap directly:
buildc universe/selfhost/buildc_selfhost_quadarch.bld --target c -o /tmp/s1.c
gcc -O2 -w /tmp/s1.c -lm -o /tmp/stage1_quadarch
/tmp/stage1_quadarch universe/selfhost/buildc_selfhost_quadarch.bld /tmp/stage2.c
gcc -O2 -w /tmp/stage2.c -lm -o /tmp/stage2_quadarch
/tmp/stage2_quadarch universe/selfhost/buildc_selfhost_quadarch.bld /tmp/stage3.c
sha256sum /tmp/stage2.c /tmp/stage3.c

# Direct zero-C 5-target emission (0 gcc, 0 rustc, 0 external linker):
for tgt in x64-pe x64-elf aarch64-elf rv64-elf wasm; do
  /tmp/stage1_quadarch --target "$tgt" universe/selfhost/buildc_micro_zeroc.bld "/tmp/s1_${tgt}.bin"
  /tmp/stage2_quadarch --target "$tgt" universe/selfhost/buildc_micro_zeroc.bld "/tmp/s2_${tgt}.bin"
  sha256sum "/tmp/s1_${tgt}.bin" "/tmp/s2_${tgt}.bin"
done
```

## Honest Scope Boundary and Remaining Expansion

- **What IS self-hosted today:** Lexing, parsing, type checking, C99 fixed-point self-compilation (`stage2.c == stage3.c`), and zero-C standalone binary emission (`x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, `wasm`) for the core imperative and systems subset (`universe/selfhost/buildc_selfhost_quadarch.bld`).
- **What still lives in the Stage 0 Rust host (`compiler/`):** Full Hindley-Milner generic monomorphization, trait/associated-type dispatch, Polonius CFG + Austral linear ownership checking, V7 e-graph superoptimizer + certificate generation, SMT contract verification (`buildc verify`), and the 5-backend GPU Shader IR emitter. Porting these advanced passes into the self-hosted compiler is ongoing Horizon 1/2 work.
- **Historical Archive Note:** Early March 2026 exploratory design sketches preserved under `buildlang/` represent an older uncompiled syntax draft and are superseded by the working, CI-verified self-hosted compilers in `universe/selfhost/`.
