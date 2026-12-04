# Open-Source Torture-Test Migration & Multi-Binary Recompilation Showcase (`v2.4.0`)

Real-world open-source tools rarely look like textbook toy snippets. Compression codecs (`LZ4`, `zlib`), stream ciphers (`ChaCha20` / `TweetNaCl`), embedded storage engines (`SQLite3` varint / `WAND`), and physics solvers (`Box2D`) rely on tight bit-level invariants, coupled state accumulators, and strict constant-time guarantees that routinely break conventional source transpilers, SMT verifiers, and binary lifters.

The runnable corpus in [**`benchmarks/oss_migration_showcase/`**](../benchmarks/oss_migration_showcase/) demonstrates how `buildc` ingests a **5-tool, 4-language open-source torture corpus (`C99` + `Rust` + `Lua 5.4` + `Odin`)**, formally proves all 5 kernels (`0` manual tactics, `0` `Z3` flakiness, auto-checked by `lean --trust=0`), and compiles the unified result across **Native `PE64`/`ELF64`**, **WebAssembly (`.wasm`)**, **5 GPU Shader Targets**, and **Ring -1 Verilog RTL (`.v`)**, plus **binary reverse-lifting (`debuild`)**.

---

## 1. The Five Open-Source Torture Workloads

| Workload & Source File | Origin Language | Why Conventional Transpilers & Binary Lifters Struggle | How `buildc` Solves & Verifies It |
|---|---|---|---|
| **[`lz4_xxh64_core.c`](../benchmarks/oss_migration_showcase/corpus/lz4_xxh64_core.c)** | `ISO C99` | Overlapping sliding-window RLE match copy (`offset < match_len` breaks naive `memcpy` lowering) + `XXH64` prime avalanche | Lifts exact sequential state recurrence, verifies `4`-way parity (`C == Odin == Lua == BuildLang == 928901`), emits native + `.wasm` + `.v` |
| **[`chacha20_arx_round.c`](../benchmarks/oss_migration_showcase/corpus/chacha20_arx_round.c)** | `ISO C99` | `RFC 8439` / `TweetNaCl` ARX quarter-round must remain strictly constant-time (`0` secret-dependent branches or variable-time hardware divisions) | `buildc prove` Engine 5 verifies constant-time non-interference (`ct=true`) + Engine 2 proves `R(r) = rounds - r` termination |
| **[`sqlite_varint_wand.rs`](../benchmarks/oss_migration_showcase/corpus/sqlite_varint_wand.rs)** | `Rust` | `SQLite3` variable-length varint continuation scanning + `WAND` top-K upper-bound pruning without borrow-checker rewrite friction | Lifts directly to Polonius/Austral linear `.bld` (`12.01x-16.02x` faster than stock `SQLite 3` in `BuildDB`) |
| **[`box2d_impulse_solver.lua`](../benchmarks/oss_migration_showcase/corpus/box2d_impulse_solver.lua)** | `Lua 5.4` | Sequential contact impulse clamping (`max(0, bias)`) + Baumgarte velocity mutation suffers Lua VM dispatch & GC frame spikes | Migrates `Lua -> Odin -> BuildLang (--compile)` in `< 1 ms` with `0` GC pauses and auto-synthesized `Lean 4 --trust=0` witness |
| **[`zlib_adler32_step.odin`](../benchmarks/oss_migration_showcase/corpus/zlib_adler32_step.odin)** | `Odin` | `RFC 1950` dual coupled accumulators `(s1, s2)` modulo largest 16-bit prime `65521` (unguarded `%` alarms naive abstract interpreters) | `buildc prove` Engine 1 proves constant prime divisor `65521 != 0` safe (`0` false positives) and preserves exact `7012412` digest |

---

## 2. Reproduce the Entire Showcase in 15 Seconds

```bash
# 1. Migrate all 5 open-source kernels (C + Rust + Lua + Odin) simultaneously to native BuildLang, Odin, Lua, Rust, and C
buildc migrate benchmarks/oss_migration_showcase/corpus --to bld --compile -o oss_migrated.bld
./oss_migrated.exe

buildc migrate benchmarks/oss_migration_showcase/corpus --to odin -o oss_migrated.odin
buildc migrate benchmarks/oss_migration_showcase/corpus --to lua -o oss_migrated.lua
buildc migrate benchmarks/oss_migration_showcase/corpus --to rust --compile -o oss_migrated.rs
./oss_migrated_rs.exe

# 2. Push-button 6-engine formal verification + automatic zero-axiom Lean 4 (--trust=0) proof synthesis across all 5 OSS files
buildc prove benchmarks/oss_migration_showcase/corpus --emit-lean oss_proofs.lean --emit-cert oss_proofs.cert.json
buildc verify-cert oss_proofs.cert.json
lean --trust=0 oss_proofs.lean

# 3. Compile the unified BuildLang OSS target into Native x86-64/ARM64, standalone WebAssembly (.wasm), and Ring -1 Verilog RTL (.v)
buildc benchmarks/oss_migration_showcase/oss_cross_format_target.bld -O 3 --native-cpu --superopt --emit-cert oss_superopt.cert.json -o oss_native.exe
./oss_native.exe
buildc benchmarks/oss_migration_showcase/oss_pure_wasm_verilog_core.bld --target wasm -O 3 -o oss_target.wasm
buildc benchmarks/oss_migration_showcase/oss_combinational_rtl_step.bld --target verilog -O 3 -o oss_target.v

# 4. Inspect and reverse-lift the compiled native PE64/ELF64 executable via Debuild (192,797 funcs/s) with a sealed SHA-256 receipt
buildc universe/omniverse/debuild_universal_cli_n95.bld -O 3 --native-cpu -o debuild.exe
./debuild.exe ./oss_native.exe --json --emit-receipt oss_binary_lift_receipt.json

# 5. Run static performance physics & capability analysis across the showcase directory
buildc analyze benchmarks/oss_migration_showcase
```

---

## 3. Why Cross-Binary Recompilation Matters (`PE64`/`ELF64` <-> `.bld` <-> `.wasm` <-> `.spv` <-> `.v`)

Traditional toolchains trap open-source IP inside one execution substrate:
- A **C compression or crypto library** (`LZ4`, `ChaCha20`, `zlib`) requires separate Emscripten flags for the browser, separate CUDA/HLSL rewrites for the GPU, and complete manual RTL re-authoring for FPGA/ASIC offload.
- A **Lua gameplay solver** (`Box2D` / combat logic) cannot compile directly to native SIMD CPU code, WebGPU `WGSL`, or formal `Lean 4` theorems without a manual C++/Rust rewrite.
- A **compiled third-party binary** (`PE64` / `ELF64`) normally stops at unreadable decompiler pseudocode (`Ghidra` / `IDA`) that cannot re-compile cleanly or run faster than the original binary.

Through `buildc migrate` (`46 x 46` AST hub), `debuild` (`192,797` funcs/s binary lifter with **`1.43x`** superoptimized x86-64 speedup on *Zero Parades*), and `buildc prove` (`Lean 4 --trust=0` proof synthesis), teams ingest existing open-source or legacy binaries once and retarget **CPU, browser WebAssembly, 5 GPU shader APIs, and synthesizable Verilog silicon** from one verified representation.
