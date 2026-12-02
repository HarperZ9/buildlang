# BuildLang v2.1.0 Zero-Trust Independent Reproduction Suite

Verify every performance, 0-ULP determinism, TPC-H SQL, Stage0->Stage1->Stage2->Stage3 self-hosting, 5-backend GPU shader, and `verify-cert` claim yourself in under two minutes with zero trust in author-supplied numbers and zero Python.

## One-Command Reproduction Options

### 1. Clean Docker Container (`ubuntu:24.04`)

Builds `buildc v2.1.0` from source alongside stock `gcc`, `rustc`, `libsqlite3-dev`, and `spirv-tools`, then runs the entire verification suite from scratch:

```bash
docker build -f Dockerfile.reproduce .
```

### 2. Native Local Run (Linux, macOS, or Windows Git Bash / WSL)

```bash
bash reproduce/run_independent.sh
```

Set `ROUNDS=7` (default `5`) or pass an existing `BUILDC=/path/to/buildc` to skip building `compiler/`.

### 3. Neutral GitHub-Hosted CI Logs & Signed OIDC Provenance

Every push and pull request runs this exact suite on GitHub's own neutral `ubuntu-latest` and `windows-latest` runners via [`.github/workflows/independent-reproduction.yml`](../.github/workflows/independent-reproduction.yml).

- Job summary tables print directly in the public GitHub Actions UI (`$GITHUB_STEP_SUMMARY`).
- Full TSV, Markdown, and `engine-receipt/1` JSON receipts upload as downloadable CI artifacts (`independent-reproduction-receipt-ubuntu-latest` and `independent-reproduction-receipt-windows-latest`).
- Each receipt is cryptographically signed by GitHub's Sigstore OIDC issuer via `actions/attest-build-provenance@v2` and can be verified offline:

```bash
gh attestation verify reproduce_receipt.json --repo HarperZ9/buildlang
```

## What Is Verified (100% Pure BuildLang Harness, Zero Python)

| Directory / File | Contents | Verification Gate |
|---|---|---|
| `reproduce/polybench_gemm/` | PolyBench/C 4.2.1 `gemm` (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 vs `gcc -O3 -march=native` and `rustc -C opt-level=3 -C target-cpu=native` |
| `reproduce/polybench_2mm/` | PolyBench/C 4.2.1 `2mm` (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/polybench_jacobi_2d/` | PolyBench/C 4.2.1 `jacobi-2d` (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/polybench_fdtd_2d/` | PolyBench/C 4.2.1 `fdtd-2d` (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/polybench_cholesky/` | PolyBench/C 4.2.1 `cholesky` (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/nbody/` | CLBG `n-body` 5-planet symplectic integrator (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/spectral_norm/` | CLBG `spectral-norm` eigenvalue iteration (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/fannkuch/` | CLBG `fannkuch-redux` permutation flips (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/mandelbrot/` | CLBG `mandelbrot` `2048x2048` escape-time hash (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/costas/` | Costas array backtracking search (`.bld`, `.c`, `.rs`) | Identical stdout SHA-256 across all 3 compilers |
| `reproduce/wand_topk/` | WAND top-K postings retrieval (`.bld`, `.c`, `.rs`, `main_sqlite.c`) | 4-way SHA-256 parity including stock `SQLite 3` C API |
| `reproduce/detmath_0ulp/` | 12 IEEE-754 transcendentals + 2M Q16.16 ops (`.bld`, `.c`, `.rs`) | Exact 0-ULP hex bit-pattern parity across all 3 compilers |
| `reproduce/tpch_sql/` | Standard TPC-H `lineitem` (`Q1`, `Q6`, 200 point, 20 range) | 3-way row-for-row SHA-256 parity: `BuildDB (qdb)` vs stock `SQLite 3` vs `BuildLang` columnar OLAP |
| `reproduce/stage0_stage1_stage2_selfhost/` | `universe/selfhost/buildc_selfhost_quadarch.bld` fixed-point guide | `sha256(stage2.c) == sha256(stage3.c)`, `5/5` zero-C Stage1==Stage2 (`x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, `wasm`), live native host execution |
| `reproduce/verify_independent_claims.bld` | Pure BuildLang verification orchestrator, FIPS 180-4 SHA-256, and report writer | Passes `buildc check --strict-ownership` and `buildc lint`, plus 3 planted tamper controls |

## Reading the Published Methodology & Baseline Numbers

- [`reproduce/METHODOLOGY_AND_BASELINES.md`](METHODOLOGY_AND_BASELINES.md): Exact compiler flags, fairness rules, honest root-cause breakdown of where BuildLang currently wins vs trails C/Rust/SQLite, and GPU FP64 hardware context.
- [`reproduce/LATEST_VERIFIED_RESULTS.md`](LATEST_VERIFIED_RESULTS.md): Full uncherry-picked benchmark tables, binary sizes, TPC-H timings, and SHA-256 digests from the verified `v2.1.0` run.
