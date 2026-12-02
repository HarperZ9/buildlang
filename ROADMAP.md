# BuildLang Roadmap (v2.1.0, 2026-12-02)

BuildLang serves one architectural ideal: software, shaders, scientific kernels, databases, operating-system primitives, and hardware RTL should share one deterministic, capability-checked source of truth where checking a computation is cheaper than trusting a black box.

## Completed Foundations Through v2.1.0 (2026-12-02)

1. **Zero Feature Gaps & Stage-2/Stage-3 Self-Hosting Fixed Point (`#358`, `#434`):**
   - Burned `tests/features/GAPS.txt` down to `0` open gaps (`100%` feature test pass rate) while enforcing zero-regression CI gates.
   - Shipped Stage-2/Stage-3 fixed-point self-hosted compilation (`universe/selfhost/buildc_selfhost_quadarch.bld`, `sha256(stage2.c) == sha256(stage3.c)`) plus `5/5` bit-identical zero-C native emitters (`x64-pe`, `x64-elf`, `rv64-elf`, `aarch64-elf`, `wasm`) with live native host execution alongside the Stage-0 Rust compiler (`compiler/`).
2. **Polonius CFG + Austral Linear Ownership & 4-Pillar MIR Assurance (`#435`):**
   - Delivered path-sensitive borrow/loan provenance, `#[linear]` single-consumption resource enforcement (`--strict-ownership` mode), and unified `--sovereign-audit` compile-time checks covering capability egress, stack bounds, constant-time taint, integer UB freedom, and float determinism.
3. **Unified 5-Backend Host-GPU Shader IR & Certified Superoptimization (`#344`, `#346`, `#442`):**
   - Shipped Superoptimizer V7 (`R1..R40`) with fail-closed `buildc verify-cert` and GPU polyhedral translation validation (`buildlang.gpu-tv-cert/v1`).
   - Shipped `N106` Unified Host-GPU Shader IR across `SPIR-V`, `WGSL`, `HLSL`, `GLSL`, and `MSL` (`600/600` certified compute shaders, cross-ABI layout proofs, `3.88M` inv/s deterministic VM).
4. **Zero-Trust Neutral CI Reproduction & OIDC Provenance (`N123`):**
   - Shipped `reproduce/`, `Dockerfile.reproduce`, and `.github/workflows/independent-reproduction.yml` running PolyBench/C 4.2.1, CLBG, TPC-H analytical SQL (`BuildDB` vs stock `SQLite 3` vs columnar OLAP), WAND retrieval, DETMATH 0-ULP, Stage0->Stage1->Stage2->Stage3 self-host fixed point, 5-backend GPU shaders, and planted tamper controls on neutral GitHub-hosted `ubuntu-latest` and `windows-latest` runners with signed GitHub OIDC attestations (`actions/attest-build-provenance`).
5. **7-Domain 0-ULP Standard Library & Frontier Engines (`#436..#441`, `N108..N122`):**
   - Delivered `stdlib/domains/` (`15/15` `0`-ULP parity in pure BuildLang `benchmarks/categorical_2026_12/run_benchmarks.bld`), `N97` fused GPU Ozaki-II RNS-CRT (`8.29x` faster than consumer RTX 4090 `1:64` FP64), `N104` CPU-only `HyperSym-SDM Pass 4` (`1.799` BPB, `0 MB` VRAM), `N93`/`N95` `Debuild` (`192,797` funcs/s binary lifter), `N100` multi-ring defensive anti-cheat (`83.8M` ticks/s), `N101` (`465,147` multimodal records in `bld_code`), and `122+` certified Omniverse modules.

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
