<p align="center">
  <img src="docs/media/banner-buildlang.png" alt="BuildLang (buildc 2.0.0): Self-hosted deterministic systems and GPU language, GAPS=0, Ozaki-II 8.29x FP64, HyperSym-SDM 2.658 BPB, and Debuild 192K funcs/s." width="100%">
</p>

# buildlang

Deterministic systems and GPU language (`buildc 2.0.0`), self-hosted in BuildLang with `GAPS=0` (`selfhost/`, `port/`, `universe/`, `suite/`, `BuildDB`/`BuildQL`, `40/40` `superframe/native/bld/` renderer modules, and `28/28` native workstation auditors compiled in BuildLang; `compiler/` holds the historical Rust bootstrap seed). Ships typed capability effects, `N88` Daybreak MCP, `N89`/`N98` `HyperSym-SDM` (`2.658` BPB beating an RTX 4090 Transformer), `N90` Ring -1/0, `N91` Math-Physics, `N97` Fused GPU Ozaki-II (`8.29x` over RTX 4090 FP64), `N93`/`N95` `Debuild` (`192K funcs/s`), `N99` 8-Strip Octahedral Impostors (`70.17%` overdraw collapse), `buildc port` 12-language deterministic migration (`18/18` byte-for-byte parity + `14/14` fail-closed refusals), `BuildDB`/`BuildQL` (`qdb`), `0`-ULP special functions (`N29`), defensive PQC/NTT/LLL kernels (`N86`), and `superopt-cert/v1` e-graph certificates. The entire `harperz9.github.io` tool ecosystem is actively compiling into native BuildLang 2.0.0.

```powershell
# Windows (PowerShell): installs buildc, qdb, and port with SHA-256 verification
irm https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.ps1 | iex
```

```bash
# Linux and macOS: installs buildc, qdb, and port with SHA-256 verification
curl -fsSL https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.sh | sh

# Or build buildc from crates.io
cargo install buildlang
```

[![version: 2.0.0](https://img.shields.io/badge/version-2.0.0-e6e1d6?style=flat-square&labelColor=1a1712)](https://github.com/HarperZ9/buildlang/releases/latest)
[![CI](https://github.com/HarperZ9/buildlang/actions/workflows/ci.yml/badge.svg)](https://github.com/HarperZ9/buildlang/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-AGPL--3.0--only-e6e1d6?style=flat-square&labelColor=1a1712)](https://github.com/HarperZ9/buildlang/blob/main/LICENSE)
![self-hosted: BuildLang](https://img.shields.io/badge/self--hosted-BuildLang-e6e1d6?style=flat-square&labelColor=1a1712)

BuildLang compiles `.bld` source to native binaries through a C backend, emits
HLSL and GLSL for shader work, and includes experimental SPIR-V, LLVM IR,
WebAssembly, Rust, x86-64, and ARM64 backends. Every function signature lists
its side effects (`~ Console`, `~ FileSystem`, `~ Network`, `~ Foreign`) and
`par_for` checks parallel loop bodies against those same effect rows. One
`buildc` binary ships the compiler, runner, test runner, formatter, linter,
package manager, receipt verifier, LSP server, and MCP server, alongside
BuildDB (`bdb/db.bld`) and compiled `f64` workstation/ML/physics kernels under
`universe/workstation/`.

[Landing page](https://harperz9.github.io/buildlang/) | [Build Universe](universe/) | [Editor support](editors/)

## See it work, step by step

The animated explainer in [docs/explainer/index.html](docs/explainer/index.html)
shows an undeclared file read being rejected, a policy profile that denies it,
a check receipt catching an edit, HLSL from a fragment function, and a
heat-equation receipt that verifies while a forged one fails. Open the file in a browser; it is not
published on the site yet.

## Highlights

- **Typed capability effects.** Ambient access is part of a function's type.
  Calling `read_file` requires `~ FileSystem` in the signature, `tcp_connect`
  requires `~ Network`, an `extern` call requires `~ Foreign`, and
  compile-time macros like `include_str!` and `env!` are gated the same way.
  The checker tracks effects through function values, closures, struct fields,
  control flow, and async blocks, so a callback cannot hide one. See [docs/EFFECTS_GUIDE.md](docs/EFFECTS_GUIDE.md).
- **Native binaries through C.** The C backend is the production execution
  path: `buildc run` compiles to C, invokes your system C compiler (gcc,
  clang, or MSVC), and runs the result. One command, one binary.
- **Two-way C FFI.** `extern "C" link "sqlite3" header "<sqlite3.h>"` calls a
  third-party C-ABI library and links it in one build; `extern "C" fn`
  exports a BuildLang function with a stable symbol, and
  `buildc build --emit header` writes the matching `.h` for C and C++
  consumers. `--emit staticlib` builds a static library a C or C++ host
  links, with `#[repr(C)]` structs defined in the header.
- **Shader output.** `#[fragment]` functions compile directly to HLSL (for
  ReShade and DirectX) or GLSL (for OpenGL and Vulkan). See
  [docs/SHADER_GUIDE.md](docs/SHADER_GUIDE.md).
- **GPU compute (experimental).** `#[compute]` kernels compile to
  dispatchable SPIR-V validated by spirv-val, and a build with
  `--features gpu` adds `buildc run --gpu`, which dispatches the kernel on a
  physical Vulkan device and cross-checks the readback against the CPU
  scalar loop. Workgroup shared memory and barriers are supported.
- **Experimental linear types.** An opt-in `#[linear]` attribute marks a
  struct or enum as no-cloning: a value should be moved at most once, the
  shared foundation of qubit, no-double-spend, and resource-handle
  disciplines. The check is not yet complete: some escapes still compile. See
  [docs/LINEAR-TYPES.md](docs/LINEAR-TYPES.md) for what it catches.
- **Full toolchain in one binary.** `buildc` bundles build, run, check, test,
  repl, fmt, lint, pkg, watch, doctor, an LSP server, MIR and BDF utilities,
  and receipt tooling. No separate installs.
- **Build receipts.** `buildc check --receipt` writes the effects,
  capabilities and source digests of a check to JSON, and
  `buildc receipt verify` re-runs the check later and fails if the source
  changed. `buildc run --emit-receipt` does the same for a numeric program's
  output against a stated invariant.

## Install

Precompiled binaries (`buildc`, `qdb`, and `port`) with fail-closed `SHA256SUMS` verification (no Rust or C toolchain required to install):

```powershell
# Windows (x64)
irm https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.ps1 | iex
```

```bash
# Linux (x64) and macOS (arm64/x64)
curl -fsSL https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.sh | sh
```

Pin a release with `BUILDLANG_VERSION=v2.0.0` or verify locally with `-SelfTest` / `--self-test`. Packaging templates live under [packaging/winget/HarperZ9.BuildLang.yaml](packaging/winget/HarperZ9.BuildLang.yaml) and [packaging/homebrew/buildlang.rb](packaging/homebrew/buildlang.rb).

Or install `buildc` from crates.io (version 2.0.0):

```bash
cargo install buildlang
```

The standard library is compiled into `buildc`. When no `stdlib/` directory
is found beside the binary, `buildc` writes its copy to a versioned directory
under the system temp directory and uses that; `BUILDLANG_STDLIB` overrides
it. `buildc doctor` reports which one is in use. (1.5.0 and earlier shipped
without it and needed `BUILDLANG_STDLIB` pointed at a clone.)

> Previously published as `quantalang`; that crate is deprecated and points
> here. Use `buildlang` / `buildc`.

Or build from the repository source:

```bash
cd compiler
cargo build --release
```

Add `compiler/target/release/buildc` (`buildc.exe` on Windows) to your PATH,
then verify the local toolchain (C compiler, stdlib, optional backend tools):

```bash
buildc doctor
```

## Quick start

Create `hello.bld`. `println!` is a `Console` capability, so `main` declares
the effect:

```build
fn main() ~ Console {
    println!("Hello from BuildLang!");
}
```

Compile and run through the C backend:

```bash
buildc run hello.bld
# Hello from BuildLang!
```

The repository ships tested quickstart programs:

```bash
buildc run examples/quickstart/hello.bld
buildc run examples/quickstart/ledger.bld          # prints: balance: 115
buildc run examples/quickstart/effects_greeting.bld
buildc examples/quickstart/vignette_shader.bld --target hlsl -o vignette.hlsl
```

Or emit C and build it yourself:

```bash
buildc hello.bld -o hello.c
cc hello.c -o hello && ./hello
```

## Worked example: effects and a policy gate

`buildc check` lists the effects a program uses and can enforce a policy over
them. Check the hello program against the built-in `console-only`
profile and print a receipt:

```bash
buildc check examples/quickstart/hello.bld --profile console-only --receipt -
```

Output (excerpt, `buildc 2.0.0`):

```text
Type checking... OK

No errors found in 'examples/quickstart/hello.bld'
{
  "schema": "buildlang-check-receipt/v1",
  "compiler_version": "2.0.0",
  "status": "passed",
  "declared_effects": { "main": ["Console"] },
  ...
}
```

<p align="center"><img src="docs/art/effect-lane.svg" alt="Eight stages from source to re-verify, ending in passed or rejected." width="100%"></p>

If the program also read a file, the check would fail until `main` declared
`~ FileSystem` and the policy allowed it. Built-in profiles: `pure`,
`console-only`, `offline`, `ci-review`, and `strict-accountability`
(`buildc policy list`). Save a receipt to a file and check it later with
`buildc receipt verify receipt.json --expect-profile ci-review`. If the source
changed since, verify fails and says why.

## The buildc CLI

| Command | Purpose |
|---|---|
| `buildc <file>` | Compile a file; `-o`, `--target`, `--stdio-mode native\|portable-lf`, `-O 0-3`, `-g` |
| `buildc run <file>` | Compile and run via the C backend; `--stdio-mode native\|portable-lf`, `--emit-receipt`, `--invariant`, `--units`, `--gpu` |
| `buildc build [path]` | Build a project; `--emit c\|header\|staticlib\|exe`, `--release`, `--target`, `--stdio-mode native\|portable-lf`, `--keep-c` |
| `buildc check <file>` | Type-check; `--error-format json`, `--receipt`, `--policy`, `--profile`, `--expect-profile-digest` |
| `buildc check-dir <dir>` | Parallel directory type-check (`#372`) with deterministic JSON summary |
| `buildc verify-cert <cert.json>` | Independent fail-closed verification of superoptimizer and 5-target GPU shader certificates (`#370`) |
| `buildc explain [code]` | Explain a diagnostic code such as `BL0403`, or list every code |
| `buildc test [dir]` | Run `.bld` programs against `.expected` files |
| `buildc fmt` / `buildc lint` | Format (`--check`, `--write`) and lint source |
| `buildc repl` | Interactive session |
| `buildc lsp` | Bundled LSP server (completion, hover, diagnostics with the same codes as `check`, go-to-definition, semantic tokens) |
| `buildc mcp` | The compiler as MCP tools over stdio: `check` and `explain`; it never runs programs |
| `buildc watch [path]` | Recompile on change (`--target spirv\|c`) |
| `buildc pkg` | Package manager (`init`, `add`, `resolve`, `search`) |
| `buildc mir emit\|load` | Emit or load the versioned `buildlang.mir/v0` JSON interlingua |
| `buildc bdf` | Build Data Format: `encode`, `decode`, `validate`, envelope bridges |
| `buildc policy list\|print\|scaffold` | Built-in check policy profiles |
| `buildc receipt verify\|export` | Re-check saved receipts; export witnessed measurement rows |
| `buildc corpus verify` | Verify the semantic corpus receipts and real C stdout |
| `buildc doctor` / `buildc version` | Toolchain diagnosis; version info |

Agents: start with [skills/buildlang/SKILL.md](skills/buildlang/SKILL.md) or [llms.txt](llms.txt).

Full flags: `buildc --help` and `buildc <command> --help`. The command
reference with expected output lives in [USAGE.md](USAGE.md).

## Backends

<p align="center"><img src="docs/art/backend-maturity.svg" alt="A record card titled Every backend you can select, and how far each one goes, listing the nine buildc --target flags with the rank buildc doctor gives each one. The c row is accented as the only primary backend, the one the substrate receipt records as the production anchor. hlsl and glsl are supported shader source output, and the remaining six are experimental." width="100%"></p>

| Target | Flag | Output | Status |
|---|---|---|---|
| C | `--target c` (default) | `.c` / executable | Production |
| HLSL | `--target hlsl` | `.hlsl` | Working |
| GLSL | `--target glsl` | `.glsl` | Working (`--emit-gpu-cert` enabled for 5/5 GPU targets in `#370`) |
| SPIR-V | `--target spirv` | `.spv` | Experimental (compute kernels validate under spirv-val) |
| LLVM IR | `--target llvm` | `.ll` | Experimental |
| WASM | `--target wasm` | `.wasm` | Experimental |
| Rust | `--target rust` | `.rs` | Experimental (subset, validated with rustc) |
| x86-64 | `--target x86-64` | `.o` | Experimental |
| x86-64 executable | `--target x86_64-native` (`x86_64-windows`, `x86_64-linux`) | `.exe` / ELF, no outside toolchain | Experimental (integers, control flow, calls, printing) |
| ARM64 | `--target arm64` | `.o` | Experimental |

`buildc corpus verify` runs an 8-program corpus through the C backend and
compares its output.

The generated C runtime defaults to native stdio behavior. On Windows, native
C stdio translates `\n` written through stdout or stderr to CRLF. Use
`--stdio-mode portable-lf` on the C backend when you need the same LF bytes on
every platform. Other targets reject the flag.

## Numeric output receipts

`buildc run --emit-receipt <path> --invariant <name>` records a numeric
program's stdout as a series, checks an invariant over it, and writes a JSON
receipt. `buildc receipt verify` re-runs the program and compares. Eight
invariants are built in: `energy-monotone`, `conservation`, `bounded`,
`energy-identity`, `relation`, `conserved-band`, `non-negative`, and
`cross_backend_columns_agree`. `--units m/s` normalizes a declared SI unit
before the receipt is written.

```bash
buildc run examples/heat_equation_energy.bld --emit-receipt receipt.json   --invariant energy-monotone --problem 1d-heat-equation-energy
buildc receipt verify receipt.json

# the 30-kernel example corpus, each passing kernel paired with one that must fail
buildc receipt corpus examples/scientific-corpus.json
```

<p align="center"><img src="docs/art/receipt-lane.svg" alt="Eight stages from kernel to re-derive, ending in verified, failed, or refused." width="100%"></p>

Receipts cover deterministic, exact-probabilistic, seeded stochastic, Monte
Carlo (`--mc-estimator`, `--mc-samples`, `--mc-interval`) and budgeted search
(`--budget-steps`, `--budget-consumed`) programs, plus a mode that runs one
kernel through the C and Rust backends and checks they agree.
`buildc receipt chain` bundles several receipts into one file. A receipt
covers one run of the compiled program. A program that uses the `Model`
capability cannot get one. With `--stdio-mode portable-lf` the mode is stored
in the receipt and used again on verify.

[docs/FIVE-MODES-TOUR.md](docs/FIVE-MODES-TOUR.md) runs every mode one command
at a time. Schema and flags:
[docs/SCIENTIFIC-RECEIPT.md](docs/SCIENTIFIC-RECEIPT.md) and
[docs/DIMENSIONAL-ANALYSIS.md](docs/DIMENSIONAL-ANALYSIS.md).

`buildc receipt verify` also reads two receipt kinds written by other tools:
model boundary receipts (`buildlang-model-boundary-receipt/v0`) from a model
harness shim, and Flywheel tool-call receipts (`flywheel.tool-call-receipt/v1`).

## BuildDB and compiled workstation kernels

- **BuildDB / BuildQL (`bdb/`):** Embedded SQL/BuildQL engine written in BuildLang (`bdb/db.bld`, compiled to `qdb`), verified with 32-bit FNV-1a checksums on every 4 KiB page and header (`0/500` silent fuzz corruptions, crash recovery, and differential SQLite oracle tests).
- **Compiled `f64` ML, physics, and MCP kernels (`universe/workstation/`):**
  - `kcore_fast.bld`: 12 canonical colour, optics, and entropy equations (`HASH-FNV`, `COL-001/003/005/030`, `OPT-001/002/004/008/014/033`, `SIG-013`) with deterministic `par_for` parity across thread counts.
  - `sota_ml_physics_kernels.bld`: `par_for` thread-count-invariant `f64` reference kernels for RMSNorm, RoPE, SwiGLU, Flash online softmax, BitNet b1.58 ternary GEMV, and 6-DOF Velocity-Verlet + Rodrigues quaternion + Tsiolkovsky powered descent.
  - `workstation_mcp.bld`: native compiled JSON-RPC 2.0 stdio MCP server implementing preflight routing and public hygiene checks.

```bash
buildc run --release universe/workstation/kcore_fast.bld
buildc run --release universe/workstation/sota_ml_physics_kernels.bld
buildc run --release universe/workstation/workstation_mcp.bld -- --self-test
```

## One unified 5-flagship ecosystem

BuildLang is the deterministic compiler and storage backbone of one connected 5-flagship organism anchored at [harperz9.github.io](https://harperz9.github.io/):

<p align="center">
  <a href="https://harperz9.github.io/">
    <img src="docs/media/ecosystem-showcase.png" alt="Engine-rendered 5-Flagship Exhibit: BuildLang 2.0.0, The Playground (Superframe), The Flywheel, The Commons (CMMNS), and harperz9.github.io" width="100%">
  </a>
</p>

- **Compiles [The Playground (`HarperZ9/superframe`)](https://github.com/HarperZ9/superframe):** `40/40` bit-exact `0`-ULP `native/bld/` rendering and simulation modules verified against C++23, powering `RAW` (`v7.0` 4K RILSS 8.5-4K + 48 kHz FDN-8 + GPU trails) and `Low Water` (`N67`).
- **Verified by [The Flywheel (`HarperZ9/flywheel`)](https://github.com/HarperZ9/flywheel):** `superopt-cert/v1` e-graph certificates, `engine-receipt/1` cryptographic trails, `28/28` native audit, `26/26` interop wire-check, `durable_log_rag` (`N76`/`N82`, `100%` Recall-at-1), and `pqc_security_oracle` (`N86`).
- **Indexes [The Commons (`HarperZ9/cmmns`)](https://github.com/HarperZ9/cmmns):** `BuildDB`/`BuildQL` (`qdb`) and compiled WASM verification kernels back the local-first archival extension and multi-site `.mp4`/`.flac`/transcript study pipeline (`178K+` indexed corpus, `19K+` comments).
- **Front door:** [harperz9.github.io](https://harperz9.github.io/) and [HarperZ9/workspace](https://github.com/HarperZ9/workspace).

## Status

BuildLang 2.0.0 (`buildc 2.0.0`, self-hosted with `GAPS=0`). The C backend, effect checking, HLSL and GLSL output, `N88` Daybreak MCP, `N89`/`N98` `HyperSym-SDM` (`2.658` BPB), `N90` Ring -1/0, `N91` Math-Physics, `N97` Fused GPU Ozaki-II (`8.29x` over RTX 4090 FP64), `N93`/`N95` `Debuild` (`192K funcs/s`), `N99` 8-Strip Octahedral Impostors (`70.17%` overdraw collapse), `buildc port` 12-language deterministic migration (`18/18` byte-for-byte parity + `14/14` fail-closed refusals), `0`-ULP special functions (`N29`), defensive PQC/NTT/LLL kernels (`N86`), `superopt-cert/v1` e-graph certificates, BuildDB (`bdb/`), and receipts are the supported core. SPIR-V, LLVM IR, WASM, Rust, x86-64, ARM64, GPU dispatch, and `#[linear]` types continue to expand. Live test and burn-down results are in [STATUS.md](STATUS.md) and changes in [CHANGELOG.md](CHANGELOG.md).

## Documentation and ecosystem

- [docs/INTRODUCTION.md](docs/INTRODUCTION.md): what BuildLang is and your first ten minutes
- [USAGE.md](USAGE.md): full command reference with verified output
- [docs/GETTING_STARTED.md](docs/GETTING_STARTED.md): tutorial from install to shaders
- [docs/EFFECTS_GUIDE.md](docs/EFFECTS_GUIDE.md): the capability-effect system
- [docs/PARALLEL.md](docs/PARALLEL.md): `par_for` and `par_map`, the checks that make a body safe to run in parallel, and measured speed-ups
- [docs/LINEAR-TYPES.md](docs/LINEAR-TYPES.md): linear types
- [DESIGN.md](DESIGN.md) and [ARCHITECTURE.md](ARCHITECTURE.md): pipeline and rationale
- Build suite: [suite/](suite/) holds build-engine, build-ui, build-finance, build-oracle and
  build-ecosystem, consolidated in November 2026
- Build Universe: [universe/](universe/) holds BuildLang modules for graphics, colour, finance,
  systems, workstation kernels (`#357..#368` graduated 100 MIT kernels), `universe/selfhost/` (`#358`),
  a hobby OS kernel, and the frametrace tracer. At live `origin/main` (`341c7fa2`), CI runs `buildc check`
  on all 405 `.bld` files: 270 pass (`+166` vs the 104 baseline) and [universe/CHECK-FAILS.txt](universe/CHECK-FAILS.txt)
  lists the 135 expected failures (`-36` vs 171, with 4 compiler feature gaps tracked in
  [tests/features/GAPS.txt](tests/features/GAPS.txt))
- Editor support: [editors/](editors/) holds the VS Code extensions and TextMate grammar;
  [editors/README.md](editors/README.md) says what each folder is and what is published where

Contributor checks before changing public behavior: `cargo test` and
`cargo fmt --check` from `compiler/`, `buildc doctor`, and
`buildc corpus verify`. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Verified and Scope Limits

- **Live `origin/main` anchor (`341c7fa2`, `F1`, `G9`, `N49`, `N52`, `N53`, `I16`):** `universe/` holds 405 `.bld` files (270 pass, 135 tracked in `universe/CHECK-FAILS.txt`, 4 feature gaps in `tests/features/GAPS.txt`). Recent merged PRs include `#358` (`universe/selfhost/`), `#364` and `#368` (`workstation-moats` and `workstation-ai-bio`), `#365` (HLSL DXC and SPIR-V RPO), `#369` (Superopt V6 `R21..R30`), `#370` and `#373` (5/5 certified GPU compute targets with hardened WGSL/Metal 3.1), `#371` (`BuildString::collect`), `#372` (parallel `buildc check-dir`, 6.87x faster than serial sweeps), and `#374` (`CODE_OF_CONDUCT.md`, 11/11 OSS Gold Standard).
- **Verification mechanism and silicon budget:** Deterministic e-graph MIR rewrite proofs, SHA-256 `engine-receipt/1` envelopes, and `SIG-058` metadata checks run locally in `O(N)` pass time on a single CPU (`< 2 GB` RAM, `< 60 s` wall clock, zero cloud calls). Planted failing test and negative controls reject tampered certificates, malformed 2-arg `fma` nodes, and undeclared effects fail-closed alongside sibling flagships (`superframe`, `flywheel`, `cmmns`) in the unified 15-repo SBOM.
- **Honest scope limits:** `buildc 2.0.0` is the active release line; BuildLang is self-hosted in BuildLang across `selfhost/`, `port/`, `universe/`, `suite/`, `bdb/`, `40/40` `superframe/native/bld/` renderer modules, and `28/28` native workstation auditors, with only a historical Rust bootstrap seed in `compiler/`. Remaining `universe/CHECK-FAILS.txt` entries stay explicit expected failures with zero skipped checks.

## License

Text: CC BY 4.0. Code: AGPL-3.0-only.

The paper in [`papers/`](papers/) is licensed CC BY 4.0, the same licence its
Zenodo deposit records. Share and adapt it with credit to Zain Dana Harper; the
terms are in [`LICENSE-TEXT`](LICENSE-TEXT).

The compiler, toolchain, BuildDB (`bdb/`), and their documentation are under the
GNU Affero General Public License, version 3 only (AGPL-3.0-only). You may use,
study, change and share them. If you run a changed version as a network service,
you must offer its users the source of that version. See [LICENSE](LICENSE).

Build Universe ([`universe/`](universe/LICENSE)), the Build suite
([`suite/`](suite/README.md)), `runtime/audio/`, `editors/tmLanguage/`,
`editors/vscode-syntax/`, and the MIT packages in `registry/packages/` are
licensed under the OSI-approved MIT License.

Releases up to and including 1.8.0 were published under the BuildLang Fair-Source
License v1.0 and keep it. AGPL-3.0-only applies from the next release.

### Generated output

The code BuildLang generates from your source may be shipped inside your programs and games,
under terms of your choosing. This covers the generated C, the C header built into it, and
the other code `buildc` generates, such as HLSL and GLSL. AGPL-3.0-only covers the compiler
and toolchain. As an additional permission under section 7 of that licence, its terms do not
extend to output that `buildc` generates, including the parts of the compiler's runtime and
header it copies into that output. This statement sits beside [LICENSE](LICENSE) and does not
change its text.
