# Getting Started with BuildLang v2.1.0

> Canonical guide: see [docs/GETTING-STARTED.md](GETTING-STARTED.md) for the complete user and developer walkthrough, and [docs/MIGRATION-AND-TRANSPILER-GUIDE.md](MIGRATION-AND-TRANSPILER-GUIDE.md) for 12-language source porting (`port`), `debuild` binary lifting, domain playbooks, and the 15-category peer benchmark suite.

BuildLang (`v2.1.0`, `buildc`, self-hosted with `0` open language gaps, `117` certified omniverse kernels, `274+` built author ideas) unifies capability-typed systems programming, `0`-ULP deterministic math, 5-backend GPU shaders (`SPIR-V`, `WGSL`, `HLSL`, `GLSL`, `MSL`), WebAssembly, BuildDB (`qdb`), and synthesizable Ring -1 Verilog RTL in a single toolchain.

## 1. Install

```powershell
# Windows (PowerShell): prebuilt buildc, qdb, and port with fail-closed SHA-256 check
irm https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.ps1 | iex
```

```bash
# Linux and macOS: prebuilt buildc, qdb, and port with fail-closed SHA-256 check
curl -fsSL https://raw.githubusercontent.com/HarperZ9/buildlang/main/install.sh | sh

# Or build from crates.io
cargo install buildlang --locked
```

Verify your environment:

```bash
buildc --version
buildc doctor
```

## 2. First Capability-Typed Program

Every side effect is declared in the function signature (`~ Console`, `~ FileSystem`, `~ Network`, `~ Foreign`):

```build
fn main() ~ Console {
    println!("Hello from BuildLang v2.1.0!");
}
```

Run and check with an offline receipt:

```bash
buildc run examples/quickstart/hello.bld
buildc check examples/quickstart/hello.bld --profile console-only --receipt hello.receipt.json
buildc receipt verify hello.receipt.json --expect-profile console-only
```

## 3. Contracts, Linear Ownership, Certified Superopt & Multi-Target Output

```bash
# Prove requires/ensures contracts and enforce CFG linear ownership + integer UB soundness
buildc verify examples/quickstart/ledger.bld
buildc check examples/quickstart/ledger.bld --sovereign-audit --no-ub-arith --strict-ownership

# Native CPU (-O 3 --native-cpu) + certified e-graph superoptimizer proof
buildc examples/quickstart/ledger.bld -O 3 --native-cpu --emit-cert ledger.superopt.cert.json -o ledger
buildc verify-cert ledger.superopt.cert.json
buildc build-hash examples/quickstart/ledger.bld

# 5-target GPU shaders (SPIR-V, WGSL, HLSL, GLSL, Metal MSL), WebAssembly, and Verilog RTL
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target spirv --emit-gpu-cert gpu.cert.json -o kernel.spv
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target wgsl -o kernel.wgsl
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target hlsl -o kernel.hlsl
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target glsl -o kernel.glsl
buildc universe/omniverse/buildlang_unified_shader_kernel_n106.bld --target msl -o kernel.metal
buildc examples/quickstart/ledger.bld --target wasm -O 3 -o ledger.wasm
buildc examples/quickstart/ledger.bld --target verilog -O 3 -o ledger.v
```

Continue in [docs/GETTING-STARTED.md](GETTING-STARTED.md) and [docs/MIGRATION-AND-TRANSPILER-GUIDE.md](MIGRATION-AND-TRANSPILER-GUIDE.md).
