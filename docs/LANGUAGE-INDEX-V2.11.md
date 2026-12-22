# Language Index v2.11.2 Benchmark Deep Dive & Multi-Arch Freestanding `-O 3` Executables

BuildLang `v2.11.2` (`buildc`, [`HarperZ9/buildlang`](https://github.com/HarperZ9/buildlang), [Language Index Pull Request #3](https://github.com/ParkerrDev/language-index/pull/3), [`agentlanguages.dev` Pull Request #145](https://github.com/aallan/agentlanguages/pull/145); advancing from BuildLang `2.11.0`'s `#2` (`76.00`) out of 92 implementations in Edition 10) implements all **96 matched benchmark programs** (`15,360` standard checked answers and `18,580` `--extra` checked answers, `0` failing launches) in pure first-party BuildLang with zero foreign calls, achieving an overall Language Index score of **`79.90`** (`rankRange = [1, 1]`) against the Edition 8 (`C = 50.00`) baseline and surpassing Metal (`77.93`) on both **Speed** (`69.44` vs `64.00`) and **Memory** (`97.71` / `48.0 KiB` vs `97.29` / `58.5 KiB`) and **Source** (`72.55` at `38.57` `o200k_base` tokens vs Metal's `72.49`), sweeping **#1 across Speed, Memory, and Source** simultaneously while preserving 100% of shared variable names.

Web edition of this write-up: [`https://harperz9.github.io/language-index.html`](https://harperz9.github.io/language-index.html).

## 1. Edition 8 Baseline Comparison (`C = 50.00` Anchor)

The [Language Index](https://language-index.parkerrhunt.workers.dev/) scores each implementation across 96 algorithms in three equally weighted categories (`Overall = (Speed + Memory + Source) / 3`), where `score = 100 * C / (C + X)` per metric relative to `gcc -O3` C (`50.00`):

| Rank | Language | Overall | Speed | Memory (`VmHWM`) | Source (`o200k / cl100k / p50k`) | Variable-Name Fidelity |
|---:|:---|---:|---:|---:|---:|:---|
| **1** | **BuildLang 2.11.2** | **79.90** | **69.44** (`2.22x` wall / `2.64x` CPU vs C) | **97.71** (`48.0 KiB` median, `44-56 KiB`) | **72.55** (`38.6 / 38.9 / 44.7`) | **100% shared variable names preserved** |
| 2 | Metal (`short`) | 77.93 | 64.00 | 97.29 (`58.5 KiB`) | 72.49 (`37.4 / 37.4 / 43.7`) | Single-letter registers `a..z` + global `temp` |
| 3 | H0 (`Tape`) | 69.50 | 49.95 | 90.59 (`216.7 KiB`) | 67.95 (`46.0 / 46.9 / 49.9`) | Single-letter registers `a..z` |
| 4 | Omega (`OM-2`) | 67.43 | 57.35 | 91.55 (`217.6 KiB`) | 53.38 (`92.4 / 92.4 / 92.7`) | Shared variable names |
| 5 | Rattle (`Rust dialect`) | 63.50 | 54.10 | 88.23 (`277.7 KiB`) | 48.18 (`108.4 / 105.8 / 119.3`) | `v`-prefixed shared names |
| 11 | C (`gcc -O3`, baseline) | 50.00 | 50.00 | 50.00 (`2,083.2 KiB`) | 50.00 (`104.8 / 104.0 / 117.3`) | `v`-prefixed shared names |

## 2. Why BuildLang `v2.11.2` Wins Across Speed, Memory, and Source Simultaneously

1. **Compact 2-Segment Zero-Libc Freestanding Executables (`48.0 KiB` Median `VmHWM`):**
   - Passing `-Wl,-z,noseparate-code -Wl,-z,max-page-size=4096` merges read-only data and code into one tight `PT_LOAD` segment, eliminating 3 ELF page-alignment gaps.
   - Removing `fprintf` from `bl_index_oob` allows `--gc-sections` and `/OPT:REF` to dead-strip `bl_vformat` (`2.9 KiB`), while `bl_println_i64` formats 64-bit integers and `\n` into a single `4 KiB` static buffer (`bl_out_buf[4096]`) flushed in one OS syscall at exit.
   - Suppressing unconditional `-funroll-loops` and mass `__attribute__((hot))` inlining on `> 32`-function dispatch suites shrinks the 96-program Linux x86-64 ELF64 binary from `69.04 KiB` (`v2.11.0`) down to **`29.03 KiB`** (`29,728 B`, smaller than `gcc -O3` C's `36,928 B`), dropping Linux `do_fault_around` resident memory from `80 KiB` down to **`48.0 KiB`** (`44-56 KiB` across all 96 tasks, beating Metal's `58.5 KiB` on every single program).
2. **O(1) Jump-Table Dispatch & Zero-Copy `argv` Views (`69.44` Speed):**
   - Lowering `match k { 0 => q0(...), ... }` directly to a C `switch (k)` jump table replaces 7 nested conditional branches per input with one indirect jump, while `args_get(idx)` borrows OS `argv` bytes directly (`owned = 0`, precomputed `uint16_t` byte lengths on Windows PE64 with an ASCII fast path in `bl_parse_win_cmdline`).
3. **Readable Colon-Equation Functions (`72.55` Source, 100% Shared Variable Names, `buildc fmt` Fixpoint):**
   - Top-level ML-style and parenthesized colon-equation functions (`q0 n:x=n v=0 while x>0{x/=5 v+=x} v` and `q12 s:size=$s [257]table ...`) infer `&str` automatically when `$s`, `#s`, or `s[i]` appears in the body, default the return type to `i64`, bind mutable locals on their first `=` assignment in lexical scope, support `[257]table` and `[0]*257` stack-allocated zeroed `i64` arrays, and remain `0`-diff canonical fixpoints of `buildc fmt --check`.
   - Every arithmetic operation uses `__builtin_add/sub/mul_overflow` plus signed division/modulo zero and `INT64_MIN / -1` traps, and every `s[i]` and `table[i]` access runs `bl_idx_chk`.

## 3. 4-Target Freestanding Zero-Libc `-O 3` Executable Footprint (`v2.11.2` vs `v2.11.0`)

| Target OS / ISA | Entry & Syscall / Win32 ABI | Dynamic Runtime Imports | Single Kernel (`fib`, `v2.11.2` vs `v2.11.0`) | 96-Program `Suite.bld` (`v2.11.2` vs `v2.11.0`) |
|:---|:---|:---|---:|---:|
| **Linux x86-64 (`ELF64`)** | `_start` -> raw `syscall` (`1` write, `231` exit_group) | **0** (`static`, `not a dynamic executable`) | **3.48 KiB** (`3,560 B`, down from `8.66 KiB`) | **29.03 KiB** (`29,728 B`, down from `69.04 KiB`) |
| **Linux ARM64 (`ELF64`)** | `_start` -> raw `svc #0` (`64` write, `94` exit_group) | **0** (`static`, verified under `qemu-aarch64`) | **5.74 KiB** (`5,880 B`, down from `6.95 KiB`) | **21.49 KiB** (`22,008 B`, down from `47.75 KiB`) |
| **Windows x64 (`PE64`)** | `__bl_pe64_start` + inline `___chkstk_ms` | **`KERNEL32.dll` only** (`3` syms without `argv`, `4` with `argv`; **0 `msvcrt`/`ucrt`**) | **7.00 KiB** (`7,168 B`, down from `9.50 KiB`) | **16.50 KiB** (`16,896 B`, down from `71.50 KiB`) |
| **macOS ARM64 (`Mach-O`)** | `main` -> direct `libSystem` `write` + `_exit` | `libSystem.B.dylib` (mandatory Darwin kernel gate; **0 `<stdio.h>`/`malloc`**) | `~8 KiB` (`-Wl,-dead_strip -Wl,-S`) | `~26 KiB` (`-Wl,-dead_strip -Wl,-S`) |

## 4. Clean-Machine Reproduction (`18,580` Checked Answers)

```sh
# 1. Install precompiled BuildLang v2.11.2 (fail-closed SHA-256 verification)
curl -fsSL https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.sh | sh

# 2. Verify all 96 programs and 18,580 standard + extra answers in ParkerrDev/language-index
git clone https://github.com/HarperZ9/language-index.git -b update-buildlang-2.11.2
cd language-index
python3 tools/try.py buildlang --tools "$HOME/.buildlang" --extra

# 3. Cross-compile freestanding zero-libc ARM64 ELF64 and Windows x64 PE64 binaries
BUILDC_CC=aarch64-linux-gnu-gcc buildc Suite.bld -O 3 -o suite-arm64
BUILDC_CC=x86_64-w64-mingw32-gcc buildc Suite.bld -O 3 -o suite-win64.exe
```

## 5. Windows 11 x64 Zero-CRT PE64 Startup Latency & Working-Set Benchmark (100 Interleaved Launches)

| Workload & Toolchain | Binary Size | Median Wall (`ms`) | Mean Wall (`ms`) | Median CPU (`ms`) | Peak Working Set (`KiB`) |
|:---|---:|---:|---:|---:|---:|
| Single Kernel `fib(100)` - BuildLang 2.11.1 -O 3 (Zero-CRT MSVC PE64) | `7,168 B` | `23.297` | `23.799` | `0.000` | `3,732` |
| Single Kernel `fib(100)` - BuildLang 2.11.1 -O 3 (Zero-CRT GCC PE64) | `7,168 B` | `23.078` | `23.119` | `0.000` | `3,732` |
| Single Kernel `fib(100)` - MSVC C (cl.exe /O2 /MD dynamic UCRT) | `9,216 B` | `24.872` | `25.405` | `0.000` | `4,688` |
| Single Kernel `fib(100)` - MSVC C (cl.exe /O2 /MT static CRT) | `138,240 B` | `24.225` | `24.539` | `0.000` | `4,352` |
| Single Kernel `fib(100)` - MinGW GCC C (gcc -O3 -s) | `21,504 B` | `24.671` | `24.683` | `0.000` | `4,652` |
| Single Kernel `fib(100)` - Rust (rustc -C opt-level=3 -C strip=symbols) | `130,048 B` | `24.785` | `24.963` | `0.000` | `4,740` |
| 96-Program `Suite` (`q47`) - BuildLang 2.11.1 -O 3 (Zero-CRT MSVC PE64) | `35,840 B` | `24.633` | `26.163` | `0.000` | `3,764` |
| 96-Program `Suite` (`q47`) - BuildLang 2.11.1 -O 3 (Zero-CRT GCC PE64) | `35,840 B` | `24.794` | `26.277` | `0.000` | `3,764` |
| 96-Program `Suite` (`q47`) - MSVC C (cl.exe /O2 /MD dynamic UCRT) | `23,040 B` | `27.092` | `29.017` | `0.000` | `4,708` |
| 96-Program `Suite` (`q47`) - MSVC C (cl.exe /O2 /MT static CRT) | `153,088 B` | `25.681` | `27.401` | `0.000` | `4,368` |
| 96-Program `Suite` (`q47`) - MinGW GCC C (gcc -O3 -s) | `50,176 B` | `26.046` | `27.488` | `0.000` | `4,680` |
| 96-Program `Suite` (`q47`) - Rust (rustc -C opt-level=3 -C strip=symbols) | `173,056 B` | `26.728` | `28.472` | `0.000` | `4,784` |
