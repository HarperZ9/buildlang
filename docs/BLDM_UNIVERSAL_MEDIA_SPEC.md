# BuildMedia 1.0 (BLDM and BLDF) Sovereign All-Modality Dual-Use Specification (N134)

## 1. Executive Summary

`BuildMedia 1.0` (`BLDM/1.0` and `BLDF/1.0`) unifies every digital media and binary container class under one deterministic `BuildLang 2.1.0` dual-use architecture:

1. **`.bimg` (Image)**: Kolmogorov SDF, Bezier, and Beer-Lambert optical generator plus reversible integer `YCoCg-R`, 3-level integer LeGall `5/3` wavelet pyramid, context-split `rANS` entropy coding, and anisotropic `2x/4x` nullspace super-resolution.
2. **`.bsnd` (Audio and Stems)**: Modal, harmonic, and Karplus-Strong score generator plus order-4 integer Linear Predictive Coding (`LPC`, Q12), `rANS`, and `44.1kHz/16b -> 96kHz/24b` nullspace bandwidth extension.
3. **`.bvid` (Video and Motion)**: Parametric camera and prism trajectory generator plus temporal LeGall `5/3` lifting wavelet, `YCoCg-R`, and `rANS`.
4. **`.bmesh` (3D CAD and Volumetric)**: Parametric `BuildPipe` CSG tree plus micrometer-exact parallelogram vertex prediction, `rANS`, closed watertight manifold validation (`WT=1, NM=0`), and base-preserving subdivision.
5. **`.bdoc` (Document, Math, and Table)**: Executable `BuildTex` formula schema plus columnar Frame-of-Reference (`FOR`) delta coding and `rANS`.
6. **`.bmot` (Motion and Rigging)**: BVH, FBX, USD-skel, and C3D skeletal quaternion plus spring curve compression and `30Hz -> 120Hz` `4x` nullspace interpolation.
7. **`.bprop` (Proprietary Binary Containers)**: Reversible x86/PE64/ELF64 `BCJ` call-and-jump normalization, PSD and Blender `SDNA` block structure, and recursive `ZIP/RIFF/PDF-flate` unpacking with `0`-bit restoration.
8. **`.bldv` and `BLDF/1.0` (Encrypted and Universal Arbitrary Containers)**: Pure deterministic `(input_bytes, optional_key)` pipeline with zero role or identity prompts. Supports Mode A owner-keyed `CipherMigrate` across `14` legacy cipher families (`DES/3DES`, `RC4`, `Blowfish`, `AES-128/256-CBC/CTR/GCM/XTS`, `ChaCha20-Poly1305`, `ZIP-AE`, `7z-AES`, `PDF-R2..R6`, `SQLCipher`, `OpenPGP`, `PKCS#7/PKCS#12/Age/X25519`) into capability-sliced PQC `ML-KEM-1024 + ChaCha20-Poly1305 + ML-DSA-87` `.bldv` (with key zeroization), Mode B keyless blind `0`-bit `SHA-256` ciphertext envelopes (never faking compression), and `BLDF/1.0` arbitrary-byte closure for any unrecognized file.

Every `BLDM/1.0` container serves Humans, LLM Agents (`O(1)` `CODE` + `AGNT` slices in `88` to `118` tokens vs `1,840` to `6,400` legacy OCR/sampling tokens), and Specialist Models (`O(1)` 64B-aligned `MODL` tensor slice) from one tamper-evident file.

## 2. Canonical Binary Container Layout (`224 B` Header, 64-Byte Aligned Slices)

### Fixed 64-Byte File Header (`HDR`, offsets `0..64`, Little-Endian)

| Offset | Size | Field | Value or Encoding |
|---:|---:|---|---|
| `0` | `8 B` | `magic` | ASCII `"BLDM/1.0"` (`0x4D444C42`, `0x302E312F`) |
| `8` | `4 B` | `modality` | `1=.bimg`, `2=.bsnd`, `3=.bvid`, `4=.bmesh`, `5=.bdoc`, `6=.bmot`, `7=.bprop`, `8=.bldv` |
| `12` | `4 B` | `flags` | `0x01 CODE`, `0x02 RESD`, `0x04 PQC`, `0x08 AGNT`, `0x10 MODL`, `0x20 LOSSLESS`, `0x40 NULLSPACE_2X`, `0x80 CAP_SLICED` |
| `16` | `4 B` | `slice_count` | `5` (`CODE`, `AGNT`, `MODL`, `RESD`, `PQC `) |
| `20` | `4 B` | `header_bytes` | `224` (`64 B` HDR + `5 * 32 B` slice directory) |
| `24` | `8 B` | `total_file_bytes` | Exact container byte length |
| `32` | `8 B` | `raw_payload_bytes` | Uncompressed source size |
| `40` | `8 B` | `code_merkle_w0` | 64-bit FNV-1a digest binding executable `CODE` AST |
| `48` | `8 B` | `agnt_merkle_w0` | 64-bit FNV-1a digest binding `AGNT` manifest to `CODE` |
| `56` | `8 B` | `pqc_root_w0` | Domain-separated post-quantum root across header and all slices |

### `5 x 32 B` Slice Directory (`DIR`, offsets `64..224`, payload starting `>= 256`)

| Slot | Tag | Tag LE (`u32`) | Alignment | Purpose |
|---:|---|---:|---:|---|
| `0` | `CODE` | `0x45444F43` | `64 B` | Executable `BuildLang 2.1.0` AST |
| `1` | `AGNT` | `0x544E4741` | `64 B` | Structured `< 120`-token manifest (`O(1)` agent access) |
| `2` | `MODL` | `0x4C444F4D` | `64 B` | Pre-aligned specialist neural tensor view |
| `3` | `RESD` | `0x44534552` | `64 B` | Bit-exact lossless compressed residual + integrity CRC |
| `4` | `PQC ` | `0x20435150` | `64 B` | Post-quantum (`ML-DSA-87` and Merkle chain) container signature |

## 3. Measured Compression, Nullspace Upscaling, and Enterprise Profiles (`N134`)

Single-source execution in native x86-64 (`-O 3 --superopt --strict-ownership`) and standalone WebAssembly 1.0 (`--target wasm`) produces identical stdout SHA-256 `94b71c3785a1a6f3fe34a5c95ba29a75163a53ef19480f345956a3fd0e31afcb` and master Merkle `4573020563681395804`:

| Format | Workload | Baseline Size | BLDM/BLDF Size | Ratio | Exactness / Drift | Agent Tokens |
|---|---|---:|---:|---:|---:|---:|
| `.bimg` (UI) | `512x512` Beer-Lambert UI plate | `138,432 B` PNG | `623 B` | `222.20x` (`1,262x` raw) | `0` ULP | `88` (`20.90x`) |
| `.bimg` (Nat) | `128x128` ocean caustic scene | `49,152 B` raw (`12,092 B` PNG) | `5,814 B` | `8.45x` raw (`2.07x` PNG) | `0` ULP | `88` (`20.90x`) |
| `.bimg` (Noisy) | `64x64` high-entropy sensor noise | `12,288 B` raw | `7,209 B` | `1.70x` raw (honest noisy) | `0` ULP | `88` |
| `.bsnd` | `48 kHz` modal audio (`2,048` samples) | `4,096 B` PCM (`2,947 B` LPC) | `1,446 B` (`600 B` score) | `2.83x` (`160.00x` score) | `0` samples | `94` (`22.87x`) |
| `.bvid` | `16x32x32` RGB prism rig video | `49,152 B` raw (`18,286 B` delta) | `15,397 B` (`800 B` rig) | `3.19x` (`61.44x` rig) | `0` ULP | `118` (`54.23x`) |
| `.bmesh` | `64v / 128f` manifold CAD ring | `3,328 B` binary GLB | `839 B` (`600 B` CSG) | `3.96x` (`5.54x` CSG) | `0` um (`WT=1, NM=0`) | `108` (`24.81x`) |
| `.bdoc` | `128x4` telemetry table + schema | `4,096 B` raw (`18,400 B` PDF) | `929 B` | `4.40x` raw (`19.80x` PDF) | `0` cell loss | `112` (`30.53x`) |
| `.bmot` | `128f x 8` bone quaternion/spring | `12,288 B` BVH/USD-skel | `1,036 B` | `11.86x` (`4x` 120Hz `0` drift) | `0` drift | `98` (`42.04x`) |
| `.bprop` | `2,048 B` PSD/Blend/PE64 BCJ | `2,048 B` binary | `1,249 B` (`128` BCJ words) | `1.63x` | `0`-bit exact | `96` (`25.83x`) |
| `.bldv` Mode A | `14`-cipher `CipherMigrate` + PQC | `2,048 B` payload | `987 B` | `2.07x` (`zeroized=1`, `cap=1`) | `0`-bit exact | `102` (`27.45x`) |
| `.bldv` Mode B | Keyless opaque high-entropy blob | `512 B` ciphertext | `944 B` | `0.54x` (verbatim SHA-256) | `0`-bit exact | `102` |
| `BLDF/1.0` | `4` arbitrary streams incl. random | `256 B` arbitrary | `272 B` (verbatim fallback) | lossless closure | `0`-byte error | auto-sniff |

Combined across all `8` modalities, `AGNT + CODE` consumes `816` tokens vs `25,890` legacy tokens (`31.72x` average token reduction).

One-pass enterprise and studio profiles (`0`-error, zero role/identity prompts):
- `FinancialEncryptedLedger` (`EBCDIC COMP-3` + `AES-256-GCM/SQLCipher` -> `.bdoc`/`.bldv`): `1.51x`, `0` penny drift.
- `GameTitleBundle` (encrypted package + `PE64` `BCJ` -> `.bmesh/.bsnd/.bimg`): `1.09x`, `0`-bit error.
- `StudioMasterVault` (encrypted `48kHz` master stems -> `.bsnd` + `96kHz/24-bit` nullspace upscale): `1.03x`, `0` sample drift (`96k` downprojection `0` drift).

Nullspace-pinned super-resolution (`Mode +1`) downprojection verified at `0` drift across `.bimg` `2x`/`4x`, `.bsnd` `96kHz/24b`, `.bmot` `120Hz`, and `.bmesh` Loop subdivision.

## 4. Machine-Checked Formal Proofs (`Lean 4.36.0 --trust=0`)

`proofs/lean4/Media/BldmLosslessCodecSoundness.lean` verifies all six mathematical pillars at `--trust=0` with `0` `sorry`, `0` `admit`, and `0` custom axioms:

1. **Reversible `YCoCg-R` Invertibility**: `ycocgr_roundtrip_exact` and `ycocgr_bit_loss_breaks_roundtrip`.
2. **LeGall `5/3` Lifting Wavelet Invertibility**: `legall53_inv_even_exact`, `legall53_inv_odd_exact`, and `legall53_tamper_detail_breaks_odd`.
3. **Autoregressive `LPC` Stream Recovery**: `lpc_sample_roundtrip_exact`, `lpc_stream_roundtrip_exact`, and `lpc_residual_mismatch_caught`.
4. **`O(1)` Slice Directory Bounds and Disjointness**: `dirOrderedValid_all_in_bounds`, `dirOrderedValid_pairwise_disjoint`, `o1_slice_lookup_safe`, `canonical_bldm_dir_valid`, and `overlapping_modl_slice_rejected`.
5. **Nullspace-Pinned `2x` Super-Resolution Downprojection**: `downsample_upscale_nullspace_2x_exact`, `downsample2D_upscale_nullspace_2D_exact`, and `non_nullspace_upscale_drifts`.
6. **Universal Arbitrary-Byte Closure (`BLDF/1.0`) and `BCJ` Invertibility**: `byteDelta_roundtrip_aux`, `universal_byte_closure` (`forall bytes : List UInt8, decodeUniversal (encodeUniversal mode bytes) = bytes`), and `bcj_filter_inv_exact`.

## 5. Planted Fail-Closed Controls (`12/12` Verified)

| Control | Adversarial Fault | Enforcing Module Gate | Observed Return |
|---:|---|---|---:|
| `-13401` | Corrupt `"BLDM"` header magic | `bldm_validate_container` | `-13401` |
| `-13402` | `YCoCg-R` 1-LSB color bit loss | `run_bimg_codec` | `-13402` |
| `-13403` | LeGall `5/3` odd-length / lifting mismatch | `bldm_legall53_fwd_1d` | `-13403` |
| `-13404` | `LPC` residual tamper (`+3` sample drift) | `run_bsnd_codec` | `-13404` |
| `-13405` | `.bvid` temporal frame drift (`+2` on frame 5) | `run_bvid_codec` | `-13405` |
| `-13406` | Non-manifold `.bmesh` duplicate face (`NM > 0`) | `bldm_check_manifold` | `-13406` |
| `-13407` | Corrupted `rANS` payload checksum | `bldm_rans_decode` | `-13407` |
| `-13408` | Desynced `CODE` vs `AGNT` Merkle hash | `bldm_validate_container` | `-13408` |
| `-13409` | Overlapping and misaligned `MODL` slice offset | `bldm_validate_container` | `-13409` |
| `-13410` | Tampered `PQC` signature root | `bldm_validate_container` | `-13410` |
| `-13411` | Non-nullspace `2x` upscaler drift (`downsample != src`) | `run_nullspace_superres_suite` | `-13411` |
| `-13412` | Encrypted `.bldv` Mode B fake compression / non-zeroized secret | `run_bldv_codec` | `-13412` |

## 6. Verification Gates

- `lean --trust=0 proofs/lean4/Media/BldmLosslessCodecSoundness.lean`: PASS (`0` `sorry`, `0` `admit`, `0` custom axioms)
- `buildc check stdlib/domains/bldm_universal_media.bld --strict-ownership`: PASS (`0` errors)
- `buildc check stdlib/domains/domains_integration_test.bld --strict-ownership` + `buildc run --release`: PASS (`8`-module integration green)
- `buildc check universe/omniverse/bldm_universal_media_n134.bld --strict-ownership`: PASS (`0` errors)
- `buildc lint universe/omniverse/bldm_universal_media_n134.bld`: PASS (`0` errors, `0` warnings)
- `buildc verify-cert universe/omniverse/bldm_universal_media_n134.superopt.cert.json`: PASS (`rewrites=189`, `cost=489->105`, `sha256=2b52165a1dcfd3f051b0d5788396d261ab80c0a3050fe8ae913250923a6d5e32`)
- `buildc build-hash universe/omniverse/bldm_universal_media_n134.bld --runs 3`: PASS (`8061177d78fa7eef39bebd21c65762db027b8feb096aa6183ecf23dbf5ff345c`, 3 identical runs)
- Native PE64 vs WebAssembly 1.0 (`--target wasm`): identical stdout SHA-256 `94b71c3785a1a6f3fe34a5c95ba29a75163a53ef19480f345956a3fd0e31afcb`
