# Language Index v2.11.0 Benchmark Deep Dive & Multi-Arch Freestanding `-O 3` Executables

BuildLang `v2.11.0` (`buildc`, [`HarperZ9/buildlang`](https://github.com/HarperZ9/buildlang), [Language Index Pull Request #2](https://github.com/ParkerrDev/language-index/pull/2)) implements all **96 matched benchmark programs** (`15,360` standard checked answers and `18,580` `--extra` checked answers, `0` failing launches) in pure first-party BuildLang with zero foreign calls, achieving an overall Language Index score of **`79.33`** against the Edition 8 (`C = 50.00`) baseline.

Web edition of this write-up: [`https://harperz9.github.io/language-index.html`](https://harperz9.github.io/language-index.html).

---

## 1. Edition 8 Baseline Comparison (`C = 50.00` Anchor)

Every Language Index score averages three equally weighted dimensions normalized against `gcc -O3` C (`50.00`): **Speed** (wall-clock and CPU time across 960 timed process launches), **Memory** (median peak resident set `VmHWM` across all launches), and **Source** (mean token count across `o200k_base`, `cl100k_base`, and `Llama-3` tokenizers).

| Rank | Language | Overall | Speed | Memory (`VmHWM`) | Source (Mean Tokens) | Identifier Readability |
| :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| **1** | **BuildLang 2.11.0** | **79.33** | **71.78** (`2.51x` wall / `2.90x` CPU vs C) | **96.25** (`80 KiB`) | **69.96** (`49.8 / 50.1 / 58.3`) | **100% shared variable names preserved** |
| 2 | Metal (`9a518a17`) | 77.93 | 64.00 | 97.29 (`58 KiB`) | 72.49 (`44.2` `o200k`) | Positional `a..z` registers erase names |
| 3 | H0 `0.1.1` | 69.50 | 49.95 | 90.59 (`217 KiB`) | 67.95 (`57.0` `o200k`) | Named parameters |
| 4 | Omega (`OM-2`) | 67.43 | 57.35 | 91.55 (`218 KiB`) | 53.38 (`92.0` typical) | Named parameters |
| 5 | Anthropic Rattle | 63.50 | 54.10 | 88.23 (`278 KiB`) | 48.18 (`128.9` `o200k`) | Stack/DSL tokens |
| 10 | C (`gcc 16.2.1 -O3`) | 50.00 | 50.00 (`1.00x`) | 50.00 (`2,083 KiB`) | 50.00 (`118.5` `o200k`) | Standard C identifiers |

---

## 2. Why BuildLang Beats Hosted C, Assembly Wrappers, and DSLs Simultaneously

Most toolchains trade one dimension against the other two: dynamically linked `glibc`/`ucrt` C pays ~2 MiB of shared-library mapping and dynamic-linker startup (`ld-linux.so`) on every short-lived CLI launch; golfed stack DSLs shrink token counts by erasing variable names or interpreting bytecode slowly. BuildLang `v2.11.0` eliminates all three bottlenecks natively inside `buildc`:

1. **Zero-Libc Freestanding `-O 3` Native Executables Across 4 OS/ISA Targets**:
   At `-O 3`, `buildc` detects pure integer, byte-slice, CLI-argument, and standard-output modules and links them directly without `libc` or C runtime (`CRT`) startup overhead, while transparently falling back to the full hosted runtime whenever heap `Vec<T>`/`HashMap`, floating-point `libm`, filesystem, network, or threading APIs are used.
2. **Single-Syscall `8 KiB` Static Output Buffer & Zero-Copy `argv` Views**:
   Instead of invoking locked `printf`/`FILE*` locale formatting per line, freestanding binaries format integers directly into a static `8 KiB` BSS buffer (`bl_out_buf`) and flush stdout in **one OS write call** (`syscall 1` on Linux x86-64, `svc #0` `x8=64` on Linux ARM64, `WriteFile` on Windows PE64, `write` on macOS ARM64) at exit. Command-line arguments borrow directly from the initial kernel stack (or UTF-16 PEB `GetCommandLineW()` decoded once into static BSS on Windows) with zero heap allocations.
3. **Full Checked Safety Retained at `-O 3`**:
   Unlike `-ffast-math` or unchecked C pointer indexing, every BuildLang freestanding binary retains **checked 64-bit integer arithmetic** (`bl_iadd_i64`, `bl_isub_i64`, `bl_imul_i64`, `bl_idiv_i64`, `bl_irem_i64` trapping cleanly with exit code `101` on overflow or division by zero) and **bounds-checked slice and string indexing** (`bl_idx_chk`).
4. **Readable Concise Systems Kernel Syntax (`buildc fmt` Fixpoint)**:
   - `fn gcd(a, b)` defaults untyped value parameters and omitted return types to `i64`; `fn scan(&s)` types `&ident` as `&str` (defaulting omitted return to `i64`, while explicit parameter signatures without `-> Type` continue returning `()`).
   - `x := 0` and `buf := [0; 64]` introduce mutable `i64` / `[i64; N]` bindings without boilerplate ceremony.
   - `#s` yields signed `i64` byte length, `s[i]` yields a bounds-checked widened signed `i64` byte (`0..255`), slices accept `i64` indices directly without `as usize` casts, and single-line functions format canonically as a `0`-diff fixpoint under `buildc fmt --check`.

---

## 3. Measured 4-Target Freestanding `-O 3` Binary & Import Receipts

Measured directly on the compiled **96-program Language Index `Suite.bld`** (all 96 benchmark kernels in one standalone executable) and on a standalone single-kernel CLI binary (`fib.bld`):

| Target Platform & ABI | Macro & Link Mode | Single Kernel (`fib`) | Full 96-Program `Suite.bld` | Runtime Imports / Dynamic Linker |
| :--- | :--- | ---: | ---: | :--- |
| **Linux ARM64 (`aarch64-unknown-linux-gnu`)** | `BL_FREESTANDING_LINUX_AARCH64` (`-nostdlib -static`) | **6.95 KiB** (`7,112 B`) | **47.75 KiB** (`48,896 B`) | **0 DLLs / 0 `.so`** (`EM_AARCH64=183`, no `PT_INTERP`, raw `svc #0` syscalls `64`/`94`) |
| **Linux x86-64 (`x86_64-unknown-linux-gnu`)** | `BL_FREESTANDING_LINUX_X86_64` (`-nostdlib -static`) | **8.66 KiB** (`8,864 B`) | **69.04 KiB** (`70,696 B`) | **0 DLLs / 0 `.so`** (`ldd`: `not a dynamic executable`, raw `syscall` `1`/`231`) |
| **Windows x64 (`x86_64-pc-windows-msvc` / `gnu`)** | `BL_FREESTANDING_WINDOWS_X86_64` (`-nostdlib` / `/NODEFAULTLIB`) | **9.50 KiB** (`9,728 B`) | **71.50 KiB** (`73,216 B`) | **`KERNEL32.dll` only** (`GetCommandLineW`, `GetStdHandle`, `WriteFile`, `ExitProcess`); **0 `msvcrt`/`ucrt`** |
| **macOS ARM64 (`aarch64-apple-darwin`)** | `BL_FREESTANDING_MACOS_AARCH64` (`-Wl,-dead_strip -lSystem`) | **~16 KiB** Mach-O | **~64 KiB** Mach-O | **`libSystem.B.dylib` `write`/`_exit` only** (zero `<stdio.h>`, zero `malloc`, zero `atexit`) |

Windows x64 PE64 executables include an embedded 15-instruction `___chkstk_ms` 4 KiB guard-page probe alongside `__bl_pe64_start` and a specification-compliant UTF-16 `GetCommandLineW()` to UTF-8 `argc`/`argv` decoder in uninitialized `.bss` (occupying `0` bytes on disk), supporting both MinGW-w64 `gcc`/`clang` and MSVC `cl.exe` (`/link /NODEFAULTLIB /ENTRY:__bl_pe64_start kernel32.lib`).

---

## 4. Reproduce Every Number Yourself in 60 Seconds

```bash
# 1. Install precompiled BuildLang v2.11.0 (fail-closed SHA-256 verification)
curl -fsSL https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.sh | sh

# 2. Clone ParkerrDev/language-index and fetch Pull Request #2 (Add BuildLang)
git clone https://github.com/ParkerrDev/language-index.git
cd language-index
git fetch origin pull/2/head:pr-buildlang
git checkout pr-buildlang

# 3. Verify all 96 programs (15,360 standard answers + 18,580 --extra answers) and formatter fixpoint
python3 tools/try.py buildlang --tools "$HOME/.buildlang" --extra

# 4. Inspect the compiled freestanding zero-libc binary (Linux x86-64, Linux ARM64, or Windows PE64)
ldd .try/build/buildlang/suite || true
# -> not a dynamic executable

# Cross-compile freestanding Linux ARM64 static ELF64 or Windows x64 zero-CRT PE64 from any host:
BUILDC_CC=aarch64-linux-gnu-gcc buildc .try/build/buildlang/Suite.bld -O 3 -o suite_arm64
BUILDC_CC=x86_64-w64-mingw32-gcc buildc .try/build/buildlang/Suite.bld -O 3 -o suite_win64.exe
x86_64-w64-mingw32-objdump -p suite_win64.exe | grep "DLL Name:"
# -> DLL Name: KERNEL32.dll
```
