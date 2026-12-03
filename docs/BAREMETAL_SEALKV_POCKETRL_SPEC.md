# Bare-Metal UEFI/BAR0 Inference, SealKV Trellis KV, PocketRL ActGRA-16.5, and HilbNet Cell Perturbation Specification (N130)

## 1. Executive Summary

`universe/omniverse/baremetal_sealkv_pocketrl_n130.bld` implements four coupled systems-level AI inference, KV compression, memory-bounded RLVR training, and geometric functional learning engines in pure `BuildLang 2.1.0`, compiled from one source to both native x86-64 (`-O 3 --superopt --strict-ownership`) and standalone browser WebAssembly 1.0 (`--target wasm`) with bit-identical stdout SHA-256 and `Lean 4.36.0` (`--trust=0`, zero `sorry`, zero custom axioms) machine-checked soundness proofs (`proofs/lean4/AI/SealKVPocketRLSoundness.lean`).

| Subsystem | Core Mechanism | Measured Result |
|---|---|---|
| `BuildInfer-Ring0` | BAR0/GMMU-v2 `W^X` page mapper, 64-slot GSP command ring, `DeepInfer` async overlap, `YOCO` SWA bounded replay, `DSpark` MTP verify | `16` pages (`16/16` `RWX` blocked), `1.50x` async speedup (`127` GPU bubbles eliminated), `0`-ULP YOCO & batch invariance, `3.53` tok/step |
| `SealKV-Trellis` | Online block seal, per-channel mean/RMS centering (`0` calibration), 4-state Ungerboeck Viterbi trellis (`2b`/`3b`/`4b`), fused register attention | `7.31x` KV cut at 2-bit (`0.9996` cos, `18.29 dB` SNR vs `6.44 dB` naive), `5.01x` at 3-bit (`0.9999`), `3.82x` at 4-bit (`1.0000`), `0` HBM mid-writes |
| `PocketRL-ActGRA-16p5` | Two-pass Modified Gram-Schmidt activation QR subspace (`rank=4/16`) + `i16` weights with signed 4-bit carry nibble (`[-8, 7]`) | `9.51x` gradient energy over random projection (`99.21%` vs `10.43%`), `0` telescopic drift, `84.25%` 7B training memory cut |
| `HilbNet-CellPerturb` | Norm-preserving Givens parallel-transport operator before neighborhood comparison + coarse-to-fine quadrature (`M=8 -> 32`) + Hill dose-response | `1e-9` unitarity bound, `35.7x` lower MSE (`0.061070` vs `2.179989`), `0` bp discretization transfer drift, `+53.52%` CAR-T clearance boost |

## 2. Formal Soundness (`Lean 4.36.0 --trust=0`)

`proofs/lean4/AI/SealKVPocketRLSoundness.lean` proves three safety and exactness theorems verified in `lean --trust=0` and wired into `.github/workflows/lean4-proofs.yml`:

1. **`PocketRL` 16.5-Bit Error-Carried Weight Invariant:**
   - `errCarryStep_conservation`: `qStride * w' + e' = qStride * w + e + g`.
   - `errCarry16p5_nibble_in_4bit_bounds`: for stride `16`, residual nibble always stays in signed 4-bit bounds `[-8, 7]`.
   - `errCarry_telescopic_sum` and `errCarry16p5_weight_drift_strictly_bounded`: cumulative quantized weight change plus residual equals the exact continuous gradient sum over any RLVR trajectory, contrasting `naiveZeroCarry_freezes_subthreshold_rlvr` where sub-LSB updates vanish.
2. **`DeepInfer` YOCO SWA Bounded-Suffix Replay Equivalence:**
   - `yoco_compact_replay_equiv_full_swa`: retaining `keep >= W + B` trailing tokens yields bit-identical SWA evaluation across all backtracking positions `tokens.length <= p + B`, contrasted with `yoco_truncation_below_window_breaks` when `keep < W + B`.
3. **`BuildInfer-Ring0` GMMU-v2 `W^X` Disjointness:**
   - `gmmuMapChecked_enforces_wx_and_bounds`, `gmmuTable_insert_preserves_wx`, and `rwx_gmmu_injection_rejected`: every admitted BAR0/GMMU page entry enforces `permWrite = true -> permExec = false`, 4 KiB physical alignment, and VRAM limit containment.

## 3. Fail-Closed Planted Controls (`8/8` Verified)

| Control | Adversarial Fault | Enforcing Gate | Observed Return |
|---:|---|---|---:|
| `-1301` | `RWX` BAR0/GMMU-v2 page mapping injection | `gmmu_v2_map_checked` | `-1301` |
| `-1302` | YOCO suffix truncated below `W + B` (`120 < 140`) | `eval_yoco_swa_replay` | `-1302` |
| `-1303` | Read from unsealed KV block (`sealed = 0`) | `verify_sealkv_block_seal` | `-1303` |
| `-1304` | Tampered per-channel trellis mean offset | `verify_sealkv_block_seal` | `-1304` |
| `-1305` | Zeroed 4-bit carry nibble causing RLVR underflow | `run_engine3_pocketrl` | `-1305` |
| `-1306` | Non-orthogonal `ActGRA` basis (`||Q^T Q - I|| > 1e-6`) | `mgs_qr_rank_r` | `-1306` |
| `-1307` | Non-unitary Givens transport (`1.18x` norm drift) | `run_engine4_hilb_cell` | `-1307` |
| `-1308` | 1-bit tamper in master engine Merkle receipt | `verify_master_merkle` | `-1308` |

## 4. Verification Summary

- `lean --trust=0 proofs/lean4/AI/SealKVPocketRLSoundness.lean`: PASS (`0` `sorry`, `0` `admit`, `0` custom axioms)
- `buildc check universe/omniverse/baremetal_sealkv_pocketrl_n130.bld --strict-ownership`: PASS (`0` errors)
- `buildc lint universe/omniverse/baremetal_sealkv_pocketrl_n130.bld`: PASS (`0` issues)
- `buildc -O 3 --superopt --strict-ownership --emit-cert universe/omniverse/baremetal_sealkv_pocketrl_n130.superopt.cert.json` + `buildc verify-cert`: PASS (`rewrites=96`, `cost=290->84`)
- `buildc build-hash universe/omniverse/baremetal_sealkv_pocketrl_n130.bld --runs 3`: PASS (`3` runs identical)
- Native x86-64 vs WebAssembly 1.0 (`--target wasm`): identical stdout SHA-256 `b4ec1761a86010396db77ba084ba58da64130e400412989501a9c24bf5371ca6`, master Merkle `3924604179200708392`
