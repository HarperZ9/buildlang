# AGENTS.md - BuildLang

## Scope

This file applies to the BuildLang repository. Root workspace instructions
still apply; this repo is a public compiler, language, editor-support, and
semantic-corpus product surface.

## Read first: where this repository sits

These points apply to every session and every model working here.

- **BuildLang is the language of the whole stack.** Every repository, program, tool and
  release across the projects is meant to be written in it. New Rust, Python and JavaScript
  are not added, here or in the other projects. C++, HLSL and GLSL stay in use where
  renderers and GPUs need them, and they are reached through BuildLang.
- **A missing feature is the task.** When another project cannot express something in
  BuildLang, the answer is compiler, runtime or stdlib work in this repository (C++ interop,
  shader targets, a browser target, host APIs). It is never a reason to fall back to another
  language. File the gap and build it.
- **The compiler is still Rust.** Self-hosting (`SELF_HOSTING_PROGRESS.md`) is how that ends.
  Existing Rust keeps working until its BuildLang replacement passes an exact parity check.
- **Ports are proven.** Code moving from another language to BuildLang ships with a check
  that old and new outputs match bit for bit, then the old code is removed.
- **Small repositories fold into large ones.** `suite/` holds the five Build products
  (build-engine, build-ui, build-finance, build-oracle, build-ecosystem), moved here with
  their history; their old repositories are archived. `universe/` holds the Build Universe
  modules, programs and kernel (the build-universe repository until 2026-11-15, imported as
  one commit); `universe/check.sh` and `universe/CHECK-FAILS.txt` record which of its `.bld`
  files the compiler accepts. `editors/` holds the VS Code extensions and the TextMate
  grammar (`editors/README.md`); the buildlang-vscode and buildlang-tmLanguage repositories
  stay in place because the Marketplace listing links to one of them. Do not start a new repository for a tool.
- **Sibling projects:** The Playground (the engine: renderer, type, sound, games) at
  `HarperZ9/superframe`; The Flywheel (accountability and checking) at `HarperZ9/flywheel`;
  The Commons at `HarperZ9/cmmns`; the site at `HarperZ9/HarperZ9.github.io`.
- **Look for what exists before building.** Search this repository and the siblings first.

## Product Boundary (v2.1.0, 2026-12-02)

BuildLang is the public language and compiler anchor for the Build ecosystem.
Treat its maturity layers accurately and honestly:

- Primary verified host execution: C99 backend (`--target c`, default), CLI,
  parser/typechecker/MIR pipeline, Polonius CFG plus Austral linear ownership
  (`--strict-ownership`, `#435`), certified V5/V7 e-graph superoptimizer
  (`--emit-cert`, `verify-cert`), BuildDB/BuildQL (`bdb/db.bld`, `qdb`),
  semantic corpus, and independent zero-trust CI reproduction (`reproduce/`,
  `.github/workflows/independent-reproduction.yml`).
- Certified 5-backend GPU, WebAssembly, and RTL outputs: `--target spirv`
  (`spirv-val` Vulkan 1.0 verified plus `--emit-gpu-cert`), `--target wgsl`,
  `--target hlsl`, `--target glsl`, `--target msl` (Apple Metal 3.1),
  `--target wasm` (zero-dependency browser and V8 modules), and
  `--target verilog` (synchronous Ring -1 RTL).
- Verified self-hosted fixed-point compiler and zero-C native emitters:
  `universe/selfhost/buildc_selfhost_quadarch.bld` (Stage0->Stage1->Stage2->Stage3
  bit-identical C fixed point plus 5/5 Stage1==Stage2 zero-C emitters for
  `x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, and `wasm` with live host
  execution verified in `reproduce/`). See `SELF_HOSTING_PROGRESS.md`.
- Specialized compiler target lanes (`--target x86-64`, `x86_64-native`,
  `arm64`, `riscv64`, `llvm`, `rust`): maintained direct-ISA and IR emitters
  whose exact coverage and fail-closed boundaries are documented in
  `compiler/src/codegen/backend/STATUS.md`.
- Historical design draft: `buildlang/` holds the archived March 2026
  self-hosted architecture draft; active self-hosting lives in
  `universe/selfhost/`.

Publishable surfaces:

- `compiler/` - Rust compiler implementation and tests.
- `semantic-corpus/` - portable executable/semantic examples, manifests, and
  receipts.
- `docs/`, `README.md`, `STATUS.md`, `DESIGN.md`, `SPECIFICATION.md`, and
  `TEST_RESULTS.md` - public claims and verification posture.
- `editors/` - editor integration sources and packaging.

Keep local-only unless deliberately scrubbed:

- `.env`, `.env.*`, `.warden-safe-cache/`, local build caches, generated logs,
  local profiling output, and machine-specific artifacts.
- Unreviewed generated compiler outputs, private experiments, customer/project
  code, or unpublished source corpora.

## Editing Rules

- Keep backend maturity precise. Do not describe an experimental backend as
  production-ready because a subset test passes.
- Preserve semantic-corpus coupling: every executable corpus program should have
  a manifest entry, expected stdout, a Rust execution test when applicable, and
  a receipt entry.
- Update docs and receipts when test counts, corpus coverage, or backend
  guarantees change.
- Prefer focused compiler commits: one backend behavior, one corpus program, one
  receipt guard, or one docs boundary per commit.
- Avoid broad renames across language docs, examples, compiler internals, and
  release packaging without a written checklist.

## Verification

For docs-only or boundary changes:

```powershell
cargo fmt --manifest-path compiler/Cargo.toml -- --check
git diff --check
```

For Rust backend semantic-corpus work:

```powershell
cargo test --manifest-path compiler/Cargo.toml generated_rust_runs --quiet
cargo test --manifest-path compiler/Cargo.toml semantic_corpus_manifest --quiet
cargo test --manifest-path compiler/Cargo.toml semantic_corpus_receipt --quiet
```

For release-readiness claims or test-count changes:

```powershell
cargo test --manifest-path compiler/Cargo.toml --quiet
```

For warning-clean release posture:

```powershell
$env:RUSTFLAGS='-Dwarnings'; cargo test --manifest-path compiler/Cargo.toml --quiet
```

Before committing or pushing, scan changed files for credential-shaped content
and confirm `.env` remains ignored.
