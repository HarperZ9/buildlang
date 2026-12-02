# Stage 0 -> Stage 1 -> Stage 2 -> Stage 3 Self-Hosting and 5-Target Zero-C Proof

This directory documents the exact self-hosting and direct native machine-code verification executed automatically by `reproduce/verify_independent_claims.bld`, `reproduce/run_independent.sh`, `Dockerfile.reproduce`, and `.github/workflows/independent-reproduction.yml`.

## What This Proves Without Trust

1. **Cryptographic Compiler Fixed Point (Stage 1 -> Stage 2 -> Stage 3):**
   - Stage 0 (`buildc`, the Rust bootstrap host compiler) compiles `universe/selfhost/buildc_selfhost_quadarch.bld` (202 KB, 55,791 tokens) into `stage1_quadarch`.
   - Stage 1 compiles `universe/selfhost/buildc_selfhost_quadarch.bld` into `stage2_quadarch.c` (326,979 bytes) and builds `stage2_quadarch`.
   - Stage 2 compiles `universe/selfhost/buildc_selfhost_quadarch.bld` into `stage3_quadarch.c`.
   - The verifier checks `sha256(stage2_quadarch.c) == sha256(stage3_quadarch.c)` byte-for-byte.

2. **Direct Native Machine-Code Emission With Zero C Compiler, Zero Rust, and Zero External Linker:**
   - Using `0` invocations of `gcc`, `0` invocations of `rustc`, and `0` invocations of any external assembler or linker, BOTH `stage1_quadarch` and `stage2_quadarch` directly emit standalone binaries for `universe/selfhost/buildc_micro_zeroc.bld` across all five targets:
     - `x64-pe`: standalone Windows PE32+ executable (`8,704` bytes)
     - `x64-elf`: standalone Linux ELF64 executable (`11,305` bytes)
     - `aarch64-elf`: standalone ARM64 ELF64 executable (`12,844` bytes)
     - `rv64-elf`: standalone RISC-V 64 ELF64 executable (`12,520` bytes)
     - `wasm`: standalone WebAssembly 1.0 module (`2,901` bytes)
   - The verifier asserts `sha256(stage1_out) == sha256(stage2_out)` across all five targets (`5/5` exact parity).

3. **Live Host Execution of the Zero-C Stage-2 Binary:**
   - On Windows, the harness directly executes the zero-C-emitted `stage2_micro_x64.exe` (PE64).
   - On Linux, the harness marks `stage2_micro_x64_elf` executable (`chmod +x`) and runs it directly on the kernel.
   - The zero-C binary compiles three AST programs into raw x86-64 machine code and prints three deterministic digests (`526830724`, `605508686`, `801719863`), whose SHA-256 must match the expected reference digest.

## Manual 10-Second Verification

```bash
# Build Stage 1 from Stage 0 (buildc)
buildc universe/selfhost/buildc_selfhost_quadarch.bld --target c -o /tmp/s1.c
gcc -O2 -w /tmp/s1.c -o /tmp/stage1_quadarch -lm

# Stage 1 -> Stage 2 -> Stage 3 fixed point
/tmp/stage1_quadarch universe/selfhost/buildc_selfhost_quadarch.bld /tmp/stage2.c
gcc -O2 -w /tmp/stage2.c -o /tmp/stage2_quadarch -lm
/tmp/stage2_quadarch universe/selfhost/buildc_selfhost_quadarch.bld /tmp/stage3.c
sha256sum /tmp/stage2.c /tmp/stage3.c

# Zero-C 5-target emission from Stage 1 and Stage 2
for tgt in x64-pe x64-elf aarch64-elf rv64-elf wasm; do
  /tmp/stage1_quadarch --target "$tgt" universe/selfhost/buildc_micro_zeroc.bld "/tmp/s1_${tgt}.bin"
  /tmp/stage2_quadarch --target "$tgt" universe/selfhost/buildc_micro_zeroc.bld "/tmp/s2_${tgt}.bin"
  sha256sum "/tmp/s1_${tgt}.bin" "/tmp/s2_${tgt}.bin"
done

# Execute zero-C ELF64 binary natively on Linux
chmod +x /tmp/s2_x64-elf.bin
/tmp/s2_x64-elf.bin
```
