# Sexcentennial Five-Backend GPU Compute Kernels

This bundle graduates twenty-four pure-MIT BuildLang `#[compute]` GPU kernels that compile to WGSL / HLSL / MSL / SPIR-V / GLSL through `buildc` under `strict-bit-exact` subgroup validation. Every source file passes `buildc check` plus `buildc lint` inside `buildc check-dir` cleanly and emits verified `buildlang.gpu-tv-cert/v1` certificates for all five shader targets.

| Kernel File | Domain | Compute Scope |
| :- | :- | :- |
| `karplus_strong_modal_gpu.bld` | Physical Audio | Karplus-Strong waveguide lowpass feedback blended with a second-order modal body |
| `lqr_riccati_control_gpu.bld` | Optimal Control | Discrete algebraic Riccati feedback gain `K`, cost-to-go `P` and optimal input `u` |
| `signed_octahedral_gbuffer_gpu.bld` | G-Buffer Packing | L1 octahedral normal encoding with lower-hemisphere fold and round trip |
| `huffman_canonical_bitpack_gpu.bld` | Compression | Parallel `u32` canonical Huffman codeword bit packing with 32-bit spill |
| `navier_stokes_vorticity_conf_gpu.bld` | Fluid Turbulence | Normalized vorticity gradient cross product confinement force on velocity |
| `monte_carlo_heston_barrier_gpu.bld` | Barrier Pricing | Full-truncation Milstein Heston path step with continuous knock-out payoff |
| `gaussian_splat_tile_blend_gpu.bld` | Gaussian Splatting | Elliptical 2D conic Mahalanobis falloff with front-to-back alpha blend |
| `keccak_f1600_theta_rho_gpu.bld` | SHA-3 Crypto | Bit-sliced `u32` Keccak Theta parity, Rho-Pi rotation, Chi mixing and Iota |
| `gpu_dft_hartree_fock_eri.bld` | Quantum Chemistry | Gaussian product theorem four-center s-shell ERI with rational Boys `F_0(T)` |
| `gpu_mpm_snow_plasticity.bld` | Continuum Physics | 3D MPM singular value yield clamp with plastic hardening and Kirchhoff stress |
| `gpu_pippenger_msm_bucket.bld` | ZK Cryptography | Windowed Pippenger MSM digit extraction with BabyBear modular `u32` bucket sum |
| `gpu_ntt_dilithium_8380417.bld` | Post-Quantum Crypto | FIPS 204 ML-DSA `q=8380417` overflow-safe split NTT Cooley-Tukey butterfly |
| `gpu_neural_radiance_hashgrid.bld` | Neural Rendering | Instant-NGP trilinear voxel blend with Beer-Lambert transmittance march |
| `gpu_av1_cdef_deringing.bld` | Video Codec | AV1 CDEF directional nonlinear tap constraint with neighborhood clamp |
| `gpu_sparse_block_jacobi.bld` | Sparse Linear Algebra | Regularized 2x2 diagonal block inversion with damped Jacobi residual update |
| `gpu_lbm_d3q19_collision.bld` | Fluid Dynamics | D3Q19 Lattice-Boltzmann two-relaxation-time collision step |
| `gpu_3dgs_splat_raster.bld` | Neural Rendering | 3D Gaussian Splatting conic Mahalanobis alpha compositing |
| `gpu_diff_raymarch_sdf.bld` | Differentiable Graphics | Smooth-minimum SDF sphere tracing with finite difference surface gradient |
| `gpu_neural_codec_rvq_lookup.bld` | Neural Audio Codec | Two-stage residual vector quantization codebook distance search |
| `gpu_cryoem_ctf_wiener.bld` | Structural Biology | Cryo-EM contrast transfer function phase with Wiener deconvolution |
| `gpu_protein_rmsd_kabsch.bld` | Structural Biology | C-alpha rotation and squared residual distance for Kabsch RMSD |
| `gpu_lob_hawkes_intensity.bld` | Market Microstructure | Limit order book exponential Hawkes self-exciting intensity recursion |
| `gpu_fhe_ntt_ckks_60bit.bld` | Homomorphic Crypto | Overflow-safe split wrapping `u32` CKKS prime butterfly |
| `gpu_volumetric_cloud_henyey.bld` | Atmospheric Rendering | Dual-lobe Henyey-Greenstein phase scattering with Beer-powder optical march |

The kernels originate from the verified 520-shader, 560-shader and 600-shader GPU compute packs. On `buildc 1.15.0` the floating point kernels reach exact five-way FMA parity across every target, while the integer kernels use explicit wrapping `u32` arithmetic that passes the GPU overflow proof. Each file carries pure-OSI MIT licensing through `LICENSE` with self-contained compute math and zero external dependencies.
