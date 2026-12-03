# Native Non-C 6-Pass Optimizer and 10-Ecosystem Differential Parity Suite (`N126`)

This specification documents the two pillars verified in `universe/omniverse/ecosystem_parity_native_opt_n126.bld` (`build_migrate_parity_n126.exe`):

1. **A 6-Pass Native Non-C Optimizer and Direct Machine-Code Emitter (`PE64`, `ELF64`, `WASM`)** that lowers BuildLang MIR directly to native x86-64 and WebAssembly SIMD128 binary images with zero C compiler or external linker invocations.
2. **A 10-Ecosystem, `10,000`-Vector (`10 x 1,000`) Differential Parity and Legacy Migration Suite** verifying `1:1` bit-exact equivalence across modern systems/ML/GPU/web/database ecosystems and legacy mainframe/scientific languages (`COBOL-85`, `FORTRAN-90`, `C/C++20`).

## 1. Six-Pass Native Non-C Optimizer Pipeline

Rather than relying solely on C emission (`--target c`), the native optimizer pipeline transforms typed BuildLang MIR through six deterministic, Linear-Ownership-aware passes before direct binary encoding:

| Pass | Name | Transformation | Safety Invariant |
|---:|---|---|---|
| 1 | **Tarjan SCC Cost-Model Inlining** | Inlines non-recursive callees whose body cost sits below the call-site threshold (`<= 24` MIR ops); rejects cyclic SCC call graphs (`control -1261`). | Preserves effect annotations (`~ FileSystem`, `~ Foreign`) and linear ownership drop order. |
| 2 | **Cytron SSA, Hash-Consed GVN, and SCCP** | Converts mutable locals to minimal Dominance-Frontier SSA (`phi` nodes), eliminates redundant subexpressions via structural hash-consing, and folds lattice constants. | Verified value-equivalence per basic block. |
| 3 | **Natural-Loop LICM, Strength Reduction, and Range Bounds-Elision** | Hoists loop-invariant expressions to preheaders, reduces `i * 2^k` to shifts, and elides `idx < len` traps only when affine interval analysis proves `0 <= idx < len` (`control -1263`). | Out-of-range or unproven indices retain fail-closed hardware/trap bounds checks. |
| 4 | **Dependence-Checked SIMD Auto-Vectorization** | Packs proven loop-independent scalar lanes (`distance == inf` or `>= VF`, `control -1262`) into 8-lane `x86_64 AVX2` (`VEX.256` `vpaddd`, `vpmulld`, `vfmadd213ps`), 4-lane `AArch64 NEON`, and `WASM SIMD128` (`0xFD` prefix) instructions. | Preserves IEEE-754 `DETMATH` lane order unless `--superopt` horizontal reduction is explicitly requested. |
| 5 | **Certified E-Graph Canonicalization (`superopt-cert/v1`)** | Applies the Lean-verified `SuperoptSoundness.lean` rewrite basis and emits an offline-checkable cost-reduction certificate. | Checked by `buildc verify-cert` (`after_cost <= before_cost`). |
| 6 | **Liveness Interference Graph Coloring & Linear-Scan RegAlloc** | Computes exact live intervals and allocates across `14` general-purpose x86-64 registers (`RAX..R15` excluding `RSP`/`RBP`) and `16` `YMM0..YMM15` vector registers; rejects live-overlapping same-register assignments (`control -1264`). | Zero spill instructions on kernels with register pressure `<= 14`. |

### Direct Binary Emission (`0` C Compiler Calls)

From allocated physical registers, the backend emits standalone executable images directly in memory and verifies magic headers, section alignments, and instruction execution parity (`control -1265`):

- **Windows x86-64 (`PE32+`):** `MZ` DOS stub + `PE\0\0` COFF header (`Machine = 0x8664`) + `OptionalHeader64` + `.text` section (`0x60000020`) with `REX.W` / `VEX.256` machine code.
- **Linux x86-64 (`ELF64`):** `\x7fELF` (`EI_CLASS = 2`, `e_machine = EM_X86_64 = 62`, `PT_LOAD` `PF_R | PF_X`) + System V AMD64 machine code.
- **Browser / Portable (`WebAssembly 1.0 + SIMD128`):** `\0asm\x01\0\0\0` + Type (`0x01`), Function (`0x03`), Memory (`0x05`), Export (`0x07`), and Code (`0x0a`) LEB128 sections including `0xFD` `v128` SIMD opcodes.

## 2. Ten-Ecosystem `10,000`-Vector (`10 x 1,000`) Differential Parity Suite

Every ecosystem lane runs `1,000` seeded input vectors comparing reference ecosystem semantics against migrated `BuildLang 2.1.0` execution (`0` divergences required; `1`-ULP tamper caught by `control -1266`):

| Lane | Source Ecosystem | Migrated BuildLang Target | Vectors Verified | Max Divergence |
|---:|---|---|---:|---|
| 1 | `Python 3.12 / NumPy / PyTorch` | Broadcast tensor reduction, `LayerNorm`, Q16.16 `Softmax` | `1,000 / 1,000` | `0 ULP` |
| 2 | `Rust` | `Result<T, E>` `?`-propagation, `Option` combinators, linear drop order | `1,000 / 1,000` | `0` |
| 3 | `C11 / C++20` | Safe slice ring-buffers (eliminating raw pointer UB) + `#[repr(C)]` layout | `1,000 / 1,000` | `0` |
| 4 | `TypeScript / Three.js / Anime.js` | `Mat4` TRS perspective hierarchy + analytical underdamped harmonic spring | `1,000 / 1,000` | `0 ULP` |
| 5 | `SQLite 3 / DuckDB SQL` | Columnar filter pushdown + hash `GROUP BY` + Top-K Block-Max WAND | `1,000 / 1,000` | `0` (`control -1268`) |
| 6 | `CUDA / WGSL / GLSL ES 3.00` | Workgroup shared-memory prefix scan + `16B` `std140` / NDC `[0,1]->[-1,1]` | `1,000 / 1,000` | `0` (`control -1267`) |
| 7 | `Lean 4 / LaTeX` | `BuildProve` constructive evaluator + `BuildTeX` Knuth-Plass badness DP | `1,000 / 1,000` | `0` |
| 8 | `COBOL-85 Mainframe Core Banking` | `PIC S9(18)V9(4) COMP-3` packed BCD fixed-point interest & ledger settlement | `1,000 / 1,000` | `0` (`0.0000` penny drift) |
| 9 | `FORTRAN-90 Scientific Computing` | Column-major 2D Jacobi/FDTD stencil & strided `DAXPY` | `1,000 / 1,000` | `0 ULP` |
| 10 | `Java / Go Enterprise Services` | Bounded MPSC message channel + structured capability cancellation | `1,000 / 1,000` | `0` |

## 3. Reproducing Locally

```bash
buildc check --strict-ownership universe/omniverse/ecosystem_parity_native_opt_n126.bld
buildc lint universe/omniverse/ecosystem_parity_native_opt_n126.bld
buildc universe/omniverse/ecosystem_parity_native_opt_n126.bld -O 3 --native-cpu --superopt --emit-cert n126.superopt.cert.json -o build_migrate_parity_n126.exe
buildc verify-cert n126.superopt.cert.json
./build_migrate_parity_n126.exe --json
```
