# Status: buildlang/ (Historical March 2026 Self-Hosted Design Draft)

> **v2.1.0 Supersession Note (2026-12-02):** This directory (`buildlang/`) is an **archived March 2026 design draft** preserved for architectural lineage. Active, compiled, and cryptographically verified Stage-2/Stage-3 self-hosting now lives in **`universe/selfhost/buildc_selfhost_quadarch.bld`** (bit-identical `stage2.c == stage3.c` fixed point plus `5/5` zero-C Stage1==Stage2 native emitters across `x64-pe`, `x64-elf`, `aarch64-elf`, `rv64-elf`, and `wasm` with live host execution). See [`SELF_HOSTING_PROGRESS.md`](../SELF_HOSTING_PROGRESS.md), [`STATUS.md`](../STATUS.md), and [`reproduce/LATEST_VERIFIED_RESULTS.md`](../reproduce/LATEST_VERIFIED_RESULTS.md).

Historical audit date of this archived draft: 2026-03-21

## Scope of Archived Draft (`buildlang/`)
- The historical 217K-line design sketches under `buildlang/` were written before the current BuildLang v2.1.0 module system and are not compiled directly; active self-hosting is implemented and tested in `universe/selfhost/`.

## Partial
- None.

## Aspirational

### Self-Hosted Compiler (`src/`, 217,961 lines across many files)
- **Lexer** (`lexer.bld`): Token definitions, keyword lists, literal types. Written in BuildLang syntax.
- **Parser** (`parser.bld`): Recursive descent parser with `ParseError` types and `ParseResult`.
- **AST** (`ast.bld`): AST node definitions.
- **Types** (`types.bld`): Type system definitions.
- **HIR** (`hir.bld`): High-level IR definitions.
- **MIR** (`mir.bld`): Mid-level IR definitions.
- **Codegen** (`codegen.bld`): Code generation with `Target` enum (x86_64, Aarch64, Riscv64).
- **Codegen x86_64** (`codegen_x86_64.bld`): x86_64 register definitions, instruction selection, register allocation.
- **Codegen AArch64** (`codegen_aarch64.bld`): ARM64 code generation.
- **Codegen WASM** (`codegen_wasm.bld`, `codegen_wasm_mir.bld`): WebAssembly code generation.
- **Driver** (`driver.bld`): CLI driver and build system.
- **LSP** (`lsp/`): Language server in BuildLang (5 files: protocol, types, documents, analysis, server).
- **Package Manager** (`pkg/`): Package management in BuildLang (7 files: manifest, version, lockfile, resolver, registry, cli).
- **Formatter** (`fmt/`): Code formatter in BuildLang (5 files: config, printer, visitor, cli).
- **Test Framework** (`test/`): Test runner in BuildLang (6 files: config, discovery, executor, reporter, cli).
- **Build System** (`build/`): Build system in BuildLang (6 files: config, graph, cache, compiler, executor).
- **Linter** (`lint/`): Linter in BuildLang (multiple files).
- **Doc Generator** (`doc/`): Documentation generator (6 files: parser, model, html, markdown, cli).
- **Main** (`main.bld`): Entry point -- 12 lines, calls `driver::main()`.
- **Lib** (`lib.bld`): Library root re-exporting all modules.

### Self-Hosted Standard Library (`stdlib/`, 26,124 lines)
- **Core** (`stdlib/core/`, 9 files): `intrinsics`, `marker`, `primitives`, `option`, `iter`, `cmp`, `ops`, `mem`, `ptr`, `lib`. Modeled after Rust's core library. Includes `Option<T>`, `Result<T,E>`, `Iterator` trait, comparison traits, operator overloading traits, memory/pointer primitives.
- **Alloc** (`stdlib/alloc/`, 6 files): `alloc`, `boxed`, `vec`, `string`, `rc`, `lib`. Heap allocation, `Box<T>`, `Vec<T>`, `String`, `Rc<T>`.
- **Std** (`stdlib/std/`, 9 files): `fs`, `thread`, `sync`, `net`, `time`, `process`, `path`, `env`, `error`, plus `sys/linux.bld`. OS-level abstractions.

### Test Suite (`tests/`, 7,505 lines)
- 7 archived design test files (`basic_tests`, `control_tests`, `function_tests`, `type_tests`, `memory_tests`, `codegen_tests`, plus runner sketches). Active executable compiler and self-host tests live in `tests/features/` (`0` open gaps) and `reproduce/`.

## Historical Assessment (2026-03-21)
This directory preserves the original March 2026 long-horizon vision of a 217K-line self-hosted ecosystem draft written before the current `BuildLang v2.1.0` module system. Active self-hosting was subsequently built and verified in `universe/selfhost/buildc_selfhost_quadarch.bld` (Stage0->Stage1->Stage2->Stage3 fixed point and `5/5` zero-C native emitters; see `SELF_HOSTING_PROGRESS.md`).

The `Build.toml` manifest claims 21,785 lines and lists module line counts, but these are self-reported and the code has grown well beyond that. A live repository count on 2026-06-15 shows 217,961 lines in `src/`, 26,124 in `stdlib/`, and 7,505 in `tests/`.
