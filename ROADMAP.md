# BuildLang Roadmap (v2.1.0, 2026-12-01)

BuildLang serves one architectural ideal: software, shaders, scientific kernels, databases, operating-system primitives, and hardware RTL should share one deterministic, capability-checked source of truth where checking a computation is cheaper than trusting a black box.

## Completed Foundations Through v2.1.0 (2026-12-01)

1. **Zero Feature Gaps & Stage-2 Zero-C Self-Hosting (`#358`, `#434`):**
- Burned `tests/features/GAPS.txt` down to `0` open gaps (`100%` feature test pass rate) and reduced `universe/CHECK-FAILS.txt` from `195` to `101` while enforcing zero-regression CI gates.
- Shipped Stage-2 zero-C self-hosted compilation across five target architectures (`x64-pe`, `x64-elf`, `rv64-elf`, `aarch64-elf`, and `wasm`) alongside the Stage-0 Rust compiler (`buildc`).
2. **Polonius CFG + Austral Linear Ownership & 4-Pillar MIR Assurance (`#435`):**
- Delivered path-sensitive borrow/loan provenance, `#[linear]` single-consumption resource enforcement (`strict-ownership` mode), and unified `sovereign-audit` compile-time checks covering capability egress, stack bounds, constant-time taint, and float determinism.
3. **Unified 5-Backend Host-GPU Shader IR & Certified Superoptimization (`#344`, `#346`, `#442`):**
- Shipped Superoptimizer V7 (`R1..R40`) with fail-closed `buildc verify-cert` and GPU polyhedral translation validation (`buildlang.gpu-tv-cert/v1`).
- Shipped `N106` Unified Host-GPU Shader IR across `SPIR-V`, `WGSL`, `HLSL`, `GLSL`, and `MSL` (`600/600` certified compute shaders, cross-ABI layout proofs, `3.88M` inv/s deterministic VM).
4. **7-Domain 0-ULP Standard Library & Frontier Engines (`#436..#441`):**
- Delivered `stdlib/domains/` (`15/15` `0`-ULP benchmark parity, outperforming `gcc -O3`, `rustc -O3`, SQLite3 by `15.44x`, and Python by up to `155.6x`), `N97` fused GPU Ozaki-II RNS-CRT (`8.29x` faster and `120x` more accurate than native RTX 4090 FP64), `N104` CPU-only `HyperSym-SDM Pass 4` (`1.799` BPB, `0 MB` VRAM), `N93`/`N95` `Debuild` (`192,797` funcs/s binary lifter), `N100` multi-ring defensive anti-cheat (`83.8M` ticks/s), and `N101` (`465,147` multimodal records in `bld_code`).

## Active 2026-2027 Horizons

### Horizon 1: Universal Adoption, BuildSDK & Seamless Digital + Analog Porting
- Expand `BuildSDK` C-ABI and JSON-RPC studio contracts so C, C++, Rust, Python, TypeScript, SQL, shader, and hardware teams adopt BuildLang in a single command.
- Extend `buildc port` and `debuild` with automated parity harnesses covering digital source, compiled machine binaries, synchronous Verilog RTL, and continuous-time analog transfer functions (`H(s)` bilinear/symplectic discretization).
- Burn the remaining legacy imported `universe/CHECK-FAILS.txt` entries (`101` down to `0`) to `100%` `universe/` green.

### Horizon 2: Cross-Domain Mathematical Isomorphisms & CPU-First Specialist Models
- Unify domain-specific mathematical operators across physics, graphics, acoustics, control theory, bioelectricity, and compilers inside `stdlib/domains/` with machine-precision equivalence proofs.
- Expand deterministic CPU-first specialist model architectures (`HyperSym-SDM`, symplectic Hamiltonian integrators, tropical semiring routers, multi-timescale homeostatic state-space models, passive scattering operators) with zero GPU memory lock-in.

### Horizon 3: Bio-Cybernetics, Embodied Sim2Real Robotics & Bare-Metal BuildOS
- Couple bioelectric morphogenesis, multi-timescale behavioral regulation, variational active inference, and articulated Sim2Real robotics (`PHY-076`) with deterministic cycle-bounded control loops.
- Advance `BuildOS` (`universe/buildos/`) from verified QEMU/UEFI and distributed storage kernels to direct bare-metal workstation and microcontroller deployment with end-to-end hardware attestation receipts.
