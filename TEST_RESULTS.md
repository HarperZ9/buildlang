# BuildLang Verification & Test Results (v2.1.0, 2026-12-02)

> **Current release gate (v2.1.0, 2026-12-02):** All active CI verification gates run continuously on GitHub Actions in `.github/workflows/ci.yml`, `.github/workflows/bdb.yml`, and `.github/workflows/independent-reproduction.yml` (with signed GitHub OIDC build-provenance attestations). For neutral-runner PolyBench/C 4.2.1, CLBG, TPC-H SQL, Stage0->Stage1->Stage2->Stage3 self-host fixed-point, 5-backend GPU shader, and `verify-cert` results, see [`reproduce/LATEST_VERIFIED_RESULTS.md`](reproduce/LATEST_VERIFIED_RESULTS.md), [`STATUS.md`](STATUS.md), and [`SELF_HOSTING_PROGRESS.md`](SELF_HOSTING_PROGRESS.md).

## Active v2.1.0 Verification Matrix

| Gate | Command / Workflow | Scope & Result |
|---|---|---|
| Compiler unit, integration, and doc-block tests | `cargo test` in `compiler/` (`.github/workflows/ci.yml`) | Full lexer, parser, Hindley-Milner + effect checker, Polonius CFG + Austral linear ownership (`--strict-ownership`), MIR superoptimizer (`R1..R40`), `verify-cert`, C/WASM/GPU/RTL backends, and `README.md` doc-block checks (`0` failing) |
| Feature test suite | `tests/features/` (`GAPS.txt`) | `0` open language gaps (`100%` feature pass rate) |
| Independent zero-trust benchmark & self-host suite | `bash reproduce/run_independent.sh` / `.github/workflows/independent-reproduction.yml` | 12 standard PolyBench/C 4.2.1 + CLBG + WAND + DETMATH benchmarks vs stock `gcc -O3 -march=native` and `rustc -C opt-level=3 -C target-cpu=native` (bit-identical SHA-256 stdout parity), TPC-H analytical SQL (`BuildDB` vs stock `SQLite 3` vs columnar OLAP), Stage0->Stage1->Stage2->Stage3 fixed point + `5/5` zero-C target parity + live native execution, 5-backend GPU shaders (`SPIR-V`, `WGSL`, `GLSL`, `HLSL`, `MSL`), `verify-cert`, and `3/3` planted tamper controls |
| BuildDB / BuildQL (`qdb`) | `.github/workflows/bdb.yml` (`bdb/db.bld`) | `214+` SQL tests, crash recovery, page-checksum fuzzing (`0/500` silent corruptions), and TPC-H 3-way parity against stock SQLite 3 |
| Build Universe & Omniverse | `universe/check.sh`, `universe/omniverse/` | `122+` certified omniverse kernels (`buildc check --strict-ownership`, `buildc lint`, `verify-cert`, 3-run `build-hash`) |

---

## Historical Archive (March 2026 `buildc 1.0.0` C-Backend Baseline)

The sections below are preserved unchanged as a historical March 2026 snapshot from `buildc 1.0.0` (early C-backend and prototype `v1..v9` self-host milestones). They do not describe the current `v2.1.0` compiler or self-host state.

Historical pipeline (2026-03-28): `.bld` -> `buildc 1.0.0` (Rust) -> `.c` (C99) -> `cl.exe` (MSVC) -> `.exe` -> run

## Historical Test Execution

```
Total: 108
Pass:  108
Fail:  0
Timeout: 0
```

At the time this historical record was captured, programs at
`tests/programs/01_hello.bld` through `tests/programs/99_calibrate_lut.bld`
plus advanced test programs compiled to native Windows x86-64 executables via
the C backend and produced the outputs below.

## Sample Outputs

### 01_hello - Basic output
```
Hello, World!
```

### 06_recursion - Function recursion
```
5! = 120
fib(10) = 55
```

### 16_closures - First-class functions
```
Result: 42
Negated: -7
Add ten: 15
```

### 20_traits - Trait dispatch
```
Circle area: 78.5397
Rectangle area: 24
```

### 27_effects - Algebraic effects
```
Hello, Alice!
```

### 35_vectors - Vector math
```
sum: (5, 7, 9)
dot: 32
cross: (-3, 6, -3)
length of normalized: 1
```

### 49_dynamic_dispatch - Vtable dispatch
```
Circle area: 78.5397
Rectangle area: 24
Dynamic dispatch test complete
```

### 68_hashmap - Hash map operations
```
len: 3
get(1): 100
get(2): 200
get(3): 300
```

### 71_color_spaces - Domain-specific color science
```
yellow: (1, 1, 0)
white lum: 1
linear(0.5): 0.214041
```

### 78_delta_e - Color difference computation
```
identical: 0
JND: 1
red-blue: 176.329
L*(white): 100
```

## Feature Coverage

Programs test the full language feature set:

| Feature | Programs | Status |
|---------|----------|--------|
| Functions, recursion | 01-10 | Pass |
| Structs, enums | 11-12 | Pass |
| Strings, arrays | 13-14 | Pass |
| Methods, closures | 15-16 | Pass |
| Higher-order functions | 17 | Pass |
| Generics | 18, 50-57 | Pass |
| Modules | 19, 59-60, 74 | Pass |
| Traits, dynamic dispatch | 20, 49, 51 | Pass |
| Captures | 21, 66 | Pass |
| Stdlib (math, collections) | 22-26 | Pass |
| Algebraic effects | 27 | Pass |
| Try operator, Option/Result | 23, 28, 55, 57 | Pass |
| For-in loops, iterators | 29, 58, 61 | Pass |
| Self-hosted components | 30-33 | Pass |
| References | 34 | Pass |
| Vectors, matrices, swizzle | 35-37 | Pass |
| Graphics stdlib | 38-48 | Pass |
| Vec type, HashMap | 62, 68 | Pass |
| File I/O | 63 | Pass |
| Pattern matching | 67, 69 | Pass |
| Color spaces, Delta E | 71, 78 | Pass |
| Calibration pipeline | 79-83, 98-99 | Pass |

## Self-Hosted Compiler (Written in BuildLang)

9 versions of a compiler written IN BuildLang, each adding a compiler phase. 6 of 9 compile and run to completion. 3 (v7-v9) compile but have runtime bugs (infinite loops in while-loop exit logic).

### Verified: Runs to Completion with Correct Output

| Version | Lines | What It Does | Output |
|---------|-------|-------------|--------|
| v1 | 310 | 3-pass pipeline (parse→typecheck→codegen) | Generates `int x = 3 + 4; int y = x * 2; printf("%d\n", y);` |
| v2 | 340 | Functions + if/else + while | Generates `square()`, `abs_val()`, `sum_to()` - 3 complete C functions |
| v3 | 370 | Character-by-character lexer | Tokenizes `fn add(a, b)` into 28 tokens (FN, IDENT, LPAREN...) |
| v4 | 482 | Token-driven parser → AST | Parses `let x = 3 + 4;` into 8 AST nodes with BINOP/INT/LET |
| v5 | 361 | Function definition parsing | Parses `fn double(n){n+n}` from token stream, emits C |
| v6 | 400 | Structs + if/else + while from tokens | Generates `abs()`, `sum_to()` with branching and loops |

### Also Verified (after bug fixes)

| Version | Lines | What It Does | Output |
|---------|-------|-------------|--------|
| v7 | 382 | End-to-end source→C: raw text lexing + parsing + codegen | Generates `int add(int a, int b) { return (a + b); }` from source text |
| v8 | 411 | Multi-char identifiers + multi-digit numbers | Generates `int area(int w, int h) { return (w * h); }` with `area(12, 25)` |
| v9 | 371 | Dynamic string table - no hardcoded name lookup | Generates `int multiply(int left, int right) { return (left * right); }` with names from source buffer |

v7-v9 originally had a systemic bug: while-loop exit tricks (`pos = slen + 1`) destroyed position state. Fixed by replacing with `break` statements. v9 additionally requires 64-bit compilation (x86-64 ABI) for correct large-struct passing.

### Self-Hosted Support Libraries (Compiled and Verified)

| Program | What It Implements | Output |
|---------|-------------------|--------|
| 30_self_hosted_option | `Option<T>` with map/unwrap/or | `some.unwrap_or(0): 42`, `map_add(Some(10),5): 15` |
| 31_self_hosted_cmp | `Ordering` (Less/Equal/Greater) | `compare(1,5): Less`, `reverse(Less): Greater` |
| 32_self_hosted_span | Source spans with containment/merge | `span(10,20).contains(15): true`, `merge(10-20, 15-30).end: 30` |
| 33_self_hosted_lexer_tokens | Token kinds with operator classification | `char(+): +`, `+ is operator: true`, `-> name: ->` |

## Meta-Compilation: Compiler Output Produces Correct Programs

The C code generated by the self-hosted compiler has been compiled and run, verifying correctness through three levels of compilation:

```
BuildLang (Rust) → compiles → self_hosted_v2.bld → C
MSVC → compiles → selfhost_v2.exe
selfhost_v2.exe → generates → square/abs_val/sum_to C code
MSVC → compiles → v2_program.exe
v2_program.exe → outputs → 25, 7, 55 ✓
```

### v2 Meta-Compilation

The self-hosted compiler generates `square(5)`, `abs_val(-7)`, `sum_to(10)`:
```
25   (square: 5*5)
7    (abs_val: -(−7))
55   (sum_to: 1+2+...+10)
```
All correct. Proves functions, if/else branching, and while loops generate correct C.

### v7 Meta-Compilation (End-to-End from Source Text)

Raw BuildLang source `fn add(a, b) { a + b }` → lexed → parsed → C generated → compiled → runs:
```
5    (add(2,3) = 2+3)
```
Correct. Proves the self-hosted lexer and parser produce semantically valid C from raw source text.

## Compiler Robustness

### Error Recovery (no input crashes the compiler)

| Input | Behavior | Exit Code |
|-------|----------|-----------|
| Empty file | Produces empty C | 0 |
| Syntax error (`fn main( {`) | `Parse error: expected pattern, found '{'` | 1 |
| Type error (`let x: i32 = "hello"`) | `type mismatch: expected i32, found &'static str` with source caret | 1 |
| Unclosed string | `Lexer error: unterminated string literal` | 1 |
| Keywords as identifiers | `Parse error: expected pattern, found 'fn'` | 1 |
| Random bytes (256B /dev/urandom) | `stream did not contain valid UTF-8` | 0 |
| 20-deep nested parens | Compiles correctly | 0 |
| 1,003-line function | Compiles in 29ms | 0 |
| Recursive struct type | Compiles (C struct is pointer-based) | 0 |

**Result: No crashes on any input. Diagnostic errors include source location and caret pointing.**

### Compile-Time Performance

| Program | Lines | Time |
|---------|-------|------|
| 01_hello | 3 | 24ms |
| 20_traits | 42 | 25ms |
| 46_color_science | 51 | 25ms |
| 84_benchmark | 92 | 25ms |
| 1000-line synthetic | 1,003 | 29ms |

Compilation is I/O-bound (process startup). Incremental cost is ~5ms per 1,000 lines.

## Environment

- Compiler: `buildc 1.0.0` (Rust, 81K LOC)
- C compiler: MSVC 14.44 (Visual Studio 2022 Build Tools)
- OS: Windows 11 x86-64
- Date: 2026-03-28
