// ===============================================================================
// BUILDLANG COMPILER - MAIN ENTRY POINT
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! BuildLang Compiler (`buildc`)
//!
//! This is the main entry point for the BuildLang compiler command-line tool.

mod adopt_cli;
mod analyze_cli;
mod bench_cli;
mod bql_cli;
mod doctor_cli;
#[cfg(feature = "gpu")]
mod gpu;
mod print_engine_cli;
mod w102_frontier_cli;
mod w103_silicon_vmm_cli;
mod w104_vstack_pocket_rea_cli;
mod w105_tensorlean_nacra_world_cli;
// GPU cross-check receipt (Layer C): emit + verify. Verification is pure JSON +
// SHA-256, so it is ALWAYS compiled (even without the `gpu` feature) so
// `receipt verify` works on a gpu receipt in the default build.
mod build_hash_cli;
mod check_dir_cli;
mod eject_cli;
mod eject_graph;
mod gpu_receipt;
mod lsp_dispatch;
mod mcp;
mod memory_layout;
mod migrate_cli;
mod mir_representation;
mod model_receipt;
mod module_graph;
mod pch_cache;
mod pkg_check;
mod pkg_cli;
mod prove_cli;
mod rosetta_ast;
mod scientific_runtime;
mod staticlib;
mod stdlib_embed;
mod symbol_graph;
mod tool_receipt;
mod tv_cli;
mod use_merge;
mod verify_cli;

use clap::{Parser as ClapParser, Subcommand};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use buildlang::ast::{self, ItemKind, Module, Visibility};
use buildlang::codegen::{CodeGenerator, HlslShaderModel, StdioMode, Target};
use buildlang::diagnostics::check::{
    codegen_error_as_type_error, has_gpu_entry_point, spec_errors,
};
use buildlang::diagnostics::{codes as diag_codes, Diagnostic};
use buildlang::lexer::{Lexer, SourceFile, Span};
use buildlang::parser::{ParseError, Parser};
use buildlang::types::{
    capability_effect_names, FunctionEffectSummary, TypeChecker, TypeContext, TypeError,
    TypeErrorWithSpan,
};
use lsp_dispatch::{verify_lsp_dispatch_receipt, LspDispatchReceipt, LSP_DISPATCH_RECEIPT};
use memory_layout::{verify_memory_layout_receipt, MemoryLayoutReceipt, MEMORY_LAYOUT_RECEIPT};
#[allow(unused_imports)]
use mir_representation::{
    verify_mir_representation_receipt, MirRepresentationReceipt, MIR_REPRESENTATION_RECEIPT,
};
use model_receipt::{verify_model_boundary_receipt, MODEL_RECEIPT_SCHEMA};
use module_graph::{verify_module_graph_receipt, ModuleGraphReceipt, MODULE_GRAPH_RECEIPT};
use scientific_runtime::{
    build_receipt_chain, receipt_chain_seal_hex, ReceiptChainManifest, ScientificCorpusManifest,
    RECEIPT_CHAIN_SCHEMA, RECEIPT_CORPUS_SCHEMA,
};
use scientific_runtime::{
    build_scientific_runtime_receipt, build_self_test_cases, column_count_matches_invariant,
    compute_mc_executed, crucible_measurement_from_report, evaluate_scientific_runtime_receipt,
    is_scientific_runtime_schema, parse_numeric_series, verify_scientific_runtime_receipt,
    RederivedFacts, RerunObservation, ScientificBudget, ScientificCrossBackend, ScientificDigest,
    ScientificEffectPolicy, ScientificMonteCarlo, ScientificReceiptInputs,
    ScientificRuntimeReceipt, ScientificToolchain, SecondaryObservation, BOUNDED_INVARIANT,
    CONSERVATION_INVARIANT, CONSERVED_BAND_INVARIANT, CROSS_BACKEND_INVARIANT,
    CRUCIBLE_MEASUREMENT_EXPORT_SCHEMA, ENERGY_IDENTITY_INVARIANT, ENERGY_MONOTONE_INVARIANT,
    MC_EXECUTED_ESTIMATOR_PROPORTION, NON_NEGATIVE_INVARIANT, RELATION_INVARIANT,
    SCIENTIFIC_RUNTIME_SCHEMA,
};
use symbol_graph::{verify_symbol_graph_receipt, SymbolGraphReceipt, SYMBOL_GRAPH_RECEIPT};
use tool_receipt::{verify_tool_call_receipt, TOOL_RECEIPT_SCHEMA};

fn parse_codegen_target(target: &str) -> Result<Target, String> {
    match target {
        "c" => Ok(Target::C),
        "llvm" | "llvm-ir" | "ll" => Ok(Target::LlvmIr),
        "x86-64" | "x86_64" | "x64" => Ok(Target::X86_64),
        "x86_64-native" | "x86-64-native" | "native" => Ok(if cfg!(windows) {
            Target::X86_64Pe
        } else {
            Target::X86_64Elf
        }),
        "x86_64-windows" | "x86-64-windows" => Ok(Target::X86_64Pe),
        "x86_64-linux" | "x86-64-linux" => Ok(Target::X86_64Elf),
        "arm64" | "aarch64" => Ok(Target::Arm64),
        "riscv64" | "riscv" | "rv64" => Ok(Target::Riscv64),
        "wasm" | "wasm32" | "wat" => Ok(Target::Wasm),
        "spirv" | "spir-v" | "spv" => Ok(Target::SpirV),
        "hlsl" | "dx" | "directx" => Ok(Target::Hlsl),
        "glsl" | "opengl" | "gl" => Ok(Target::Glsl),
        "msl" | "metal" => Ok(Target::Msl),
        "wgsl" | "webgpu" => Ok(Target::Wgsl),
        "verilog" | "rtl" | "v" => Ok(Target::Verilog),
        "rust" | "rs" => Ok(Target::Rust),
        other => Err(format!(
            "Unknown target '{}'. Supported: c, llvm, wasm, spirv, hlsl, glsl, msl, wgsl, verilog, rust, x86-64, x86_64-native, x86_64-windows, x86_64-linux, arm64, riscv64",
            other
        )),
    }
}

fn target_from_extension(ext: &str) -> Option<Target> {
    match ext {
        "c" => Some(Target::C),
        "ll" => Some(Target::LlvmIr),
        "wasm" | "wat" => Some(Target::Wasm),
        "spv" => Some(Target::SpirV),
        "s" | "asm" => Some(Target::X86_64),
        "hlsl" | "fx" => Some(Target::Hlsl),
        "glsl" => Some(Target::Glsl),
        "metal" => Some(Target::Msl),
        "wgsl" => Some(Target::Wgsl),
        "v" => Some(Target::Verilog),
        "rs" => Some(Target::Rust),
        _ => None,
    }
}

fn reject_unsupported_stdio_mode(stdio_mode: StdioMode, target: Target) -> Result<(), i32> {
    if !stdio_mode.is_native() && target != Target::C {
        eprintln!(
            "Error: --stdio-mode {stdio_mode} is supported only by the C backend; target `{target}` does not use the C runtime"
        );
        return Err(1);
    }
    Ok(())
}

/// BuildLang Compiler
#[derive(ClapParser)]
#[command(name = "buildc")]
#[command(author = "Zain Dana Harper")]
#[command(version)]
#[command(about = "The BuildLang compiler - a multi-paradigm systems programming language")]
#[command(long_about = None)]
struct Cli {
    /// The command to run
    #[command(subcommand)]
    command: Option<Commands>,

    /// Input file to compile
    #[arg(value_name = "FILE")]
    input: Option<PathBuf>,

    /// Output file
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Enable verbose output
    #[arg(short, long)]
    verbose: bool,

    /// Emit debug information
    #[arg(short = 'g', long)]
    debug: bool,

    /// Optimization level (0-3)
    #[arg(short = 'O', long, default_value = "0")]
    opt_level: u8,

    /// Code generation target (c, llvm, wasm, spirv, rust, x86-64, arm64)
    #[arg(long)]
    target: Option<String>,

    /// Shader targets (spirv, hlsl, glsl): emit only this entry point, for a
    /// file with several `#[compute]` (or vertex/fragment) functions
    #[arg(long, value_name = "NAME")]
    entry: Option<String>,

    /// HLSL Shader Model profile (`5.0`, `5.1`, `6.0` .. `6.10`) for `--target hlsl`
    #[arg(long = "shader-model", value_name = "SM", default_value = "6.6")]
    shader_model: String,

    /// Generated-program stdio behavior: native, portable-lf. portable-lf is C-backend only.
    #[arg(long, default_value_t = StdioMode::Native)]
    stdio_mode: StdioMode,

    /// Run the V5 certified e-graph superoptimizer over MIR before backend codegen
    #[arg(long)]
    superopt: bool,

    /// Write the sealed `buildlang.superopt-cert/v1` proof certificate to PATH ('-' = stdout).
    /// Implies `--superopt`.
    #[arg(long, value_name = "PATH")]
    emit_cert: Option<PathBuf>,

    /// Write the sealed `buildlang.gpu-tv-cert/v1` GPU polyhedral + subgroup translation
    /// validation certificate to PATH ('-' = stdout). Implies `--superopt`.
    #[arg(long, value_name = "PATH")]
    emit_gpu_cert: Option<PathBuf>,

    /// Subgroup reduction determinism mode for GPU translation validation:
    /// `strict-bit-exact` (default) or `bounded-ulp`
    #[arg(long, default_value = "strict-bit-exact", value_parser = ["strict-bit-exact", "bounded-ulp"])]
    subgroup_mode: String,

    /// Tune generated native code for the host CPU (`-march=native` / `-mcpu=native`)
    /// while preserving DETMATH (`-ffp-contract=off -fno-fast-math`) 0-ULP determinism
    #[arg(long)]
    native_cpu: bool,

    /// Enforce Pillar 6 compile-time CFG ownership, escape, borrow-aliasing, and strict-linear verification
    #[arg(long)]
    strict_ownership: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Tokenize a file and print the tokens
    Lex {
        /// Input file
        file: PathBuf,

        /// Print token details
        #[arg(short, long)]
        verbose: bool,
    },

    /// Parse a file and print the AST
    Parse {
        /// Input file
        file: PathBuf,

        /// Print AST in JSON format
        #[arg(long)]
        json: bool,
    },

    /// Type-check a file, or a package directory (Build.toml plus src/*.bld) as one unit
    Check {
        /// Input file, or a package directory
        file: PathBuf,

        /// Write a machine-readable check receipt to a path, or '-' for stdout
        #[arg(long, value_name = "PATH")]
        receipt: Option<PathBuf>,

        /// Evaluate a machine-readable check policy profile
        #[arg(long, value_name = "PATH", conflicts_with = "profile")]
        policy: Option<PathBuf>,

        /// Evaluate a built-in check policy profile
        #[arg(long, value_name = "NAME", conflicts_with = "policy")]
        profile: Option<String>,

        /// Require the selected built-in profile to match a SHA-256 digest
        #[arg(long, value_name = "HEX")]
        expect_profile_digest: Option<String>,

        /// Diagnostic output: `human` text on stderr, or one `json` report on
        /// stdout (schema buildlang.diagnostics/v1)
        #[arg(long, value_name = "FORMAT", default_value = "human", value_parser = ["human", "json"])]
        error_format: String,

        /// Run the unified 4-pillar MIR sovereign audit (capability/effect, bounded-stack/WCET, constant-time crypto, strict determinism)
        #[arg(long = "sovereign-audit")]
        sovereign_audit: bool,

        /// Emit a canonical 4-pillar sovereign audit manifest JSON to stdout (schema buildlang.sovereign-audit/v1)
        #[arg(long = "sovereign-manifest-json")]
        sovereign_manifest_json: bool,

        /// Deny comma-separated MIR capability effects (console,clock,fs,net,exec,unsafe)
        #[arg(long = "deny-effect", value_name = "EFFECTS")]
        deny_effect: Option<String>,

        /// Emit a canonical MIR capability/effect manifest JSON to stdout (schema buildlang.effect-manifest/v1)
        #[arg(long = "effect-manifest-json")]
        effect_manifest_json: bool,

        /// Enforce a compile-time transitive stack-frame budget in bytes (fails closed on overflow or recursion)
        #[arg(long = "max-stack-bytes", value_name = "BYTES")]
        max_stack_bytes: Option<u64>,

        /// Emit a canonical MIR bounded-stack/WCET manifest JSON to stdout (schema buildlang.wcet-manifest/v1)
        #[arg(long = "wcet-manifest-json")]
        wcet_manifest_json: bool,

        /// Enforce compile-time constant-time cryptography taint verification
        #[arg(long = "constant-time")]
        constant_time: bool,

        /// Emit a canonical MIR constant-time taint manifest JSON to stdout (schema buildlang.ct-manifest/v1)
        #[arg(long = "ct-manifest-json")]
        ct_manifest_json: bool,

        /// Enforce compile-time bit-exact determinism and reproducibility verification
        #[arg(long = "strict-determinism")]
        strict_determinism: bool,

        /// Emit a canonical MIR determinism manifest JSON to stdout (schema buildlang.det-manifest/v1)
        #[arg(long = "det-manifest-json")]
        det_manifest_json: bool,

        /// Enforce compile-time integer UB arithmetic soundness (rejects unchecked div-by-zero, out-of-bounds shifts, and unguarded narrowing/overflow)
        #[arg(long = "no-ub-arith")]
        no_ub_arith: bool,

        /// Emit a canonical MIR integer soundness manifest JSON to stdout (schema buildlang.arith-audit/v1)
        #[arg(long = "arith-manifest-json")]
        arith_manifest_json: bool,

        /// Enforce Pillar 6 compile-time CFG ownership, escape, borrow-aliasing, and strict-linear verification
        #[arg(long = "strict-ownership")]
        strict_ownership: bool,

        /// Emit a canonical MIR ownership safety manifest JSON to stdout (schema buildlang.ownership-audit/v1)
        #[arg(long = "ownership-manifest-json")]
        ownership_manifest_json: bool,
    },

    /// Check every .bld file under a directory in parallel
    #[command(name = "check-dir")]
    CheckDir {
        /// Root directory containing .bld files to check
        dir: PathBuf,

        /// Number of parallel worker threads (defaults to available parallelism)
        #[arg(short = 'j', long, value_name = "N")]
        jobs: Option<usize>,

        /// Emit a deterministic machine-readable JSON summary to stdout
        #[arg(long)]
        json: bool,

        /// Compare failures against an expected-failure list (CHECK-FAILS.txt format)
        #[arg(long, value_name = "FILE")]
        fail_list: Option<PathBuf>,
    },

    /// Unified single-pass petabyte-scale streaming migration, binary memory/crypto audit, homology analysis, and editable BuildLang adoption
    Adopt {
        /// Target file or directory (all 46 languages, shaders, scripts, or PE/ELF/Mach-O/WASM/DEX/LLVM binaries)
        target: PathBuf,

        /// Output editable BuildLang workspace directory (originals remain untouched)
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// Immediately compile adopted_program.bld into a superoptimized native executable
        #[arg(long)]
        compile: bool,

        /// Execute the compiled adopted binary to verify R/W/X/E runtime parity (implies --compile)
        #[arg(long)]
        run: bool,

        /// Emit machine-readable buildlang.adopt-report/v2 JSON summary to stdout
        #[arg(long)]
        json: bool,

        /// Maximum files to scan (0 = unbounded petabyte-scale traversal)
        #[arg(long, default_value_t = 0)]
        max_files: usize,

        /// Worker threads (0 = auto all hardware cores)
        #[arg(long, default_value_t = 0)]
        threads: usize,

        /// Maximum lifted parity functions embedded into adopted_program.bld (0 = unbounded)
        #[arg(long, default_value_t = 4096)]
        max_lifted: usize,

        /// Resume idempotently from existing adopt_checkpoint.tsv in output workspace
        #[arg(long)]
        resume: bool,
    },

    /// Export BuildLang sources and tabular datasets into standalone zero-lock-in ISO C11, Rust, Go, Python, TypeScript, WIT, OpenAPI 3.1, and ANSI SQL bundles
    Eject {
        /// Input file or directory containing .bld modules and/or .tsv/.csv datasets
        input: PathBuf,

        /// Output bundle directory (defaults to <input>/eject_bundle or <file>.eject_bundle)
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// Comma-separated target languages to emit (c,rust,go,python,ts,zig,odin,lua)
        #[arg(long, default_value = "c,rust,go,python,ts", value_name = "LANGS")]
        targets: String,

        /// Compile and execute native C11 and Rust differential parity harnesses before sealing eject_receipt.json
        #[arg(long)]
        verify_compile: bool,

        /// Emit machine-readable buildlang.eject-receipt/v1 JSON receipt to stdout
        #[arg(long)]
        json: bool,
    },

    /// Virtual Hardware GPU Simulator with Symbolic Folding (predict warp occupancy, roofline latency & tile schedules without a GPU)
    VgpuSim {
        /// Optional BuildLang `.bld` kernel/shader file to inspect for static loops and ALU ops
        file: Option<PathBuf>,

        /// Hardware architecture profile (rtx4090, rtx3090, h100, b200, mi300x, rx7900xtx, m4max, all)
        #[arg(long, default_value = "rtx4090")]
        arch: String,

        /// Matrix / workload M dimension
        #[arg(long, default_value_t = 4096)]
        m: u64,

        /// Matrix / workload N dimension
        #[arg(long, default_value_t = 4096)]
        n: u64,

        /// Matrix / workload K dimension
        #[arg(long, default_value_t = 4096)]
        k: u64,

        /// Numeric precision (fp32, fp16, bf16, fp8, int8, q8_0, nvfp4)
        #[arg(long, default_value = "fp16")]
        dtype: String,

        /// Optional output canonical BDF0 receipt path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Emit machine-readable buildlang.vgpu-sim/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Print a zero-allocation, shape-specialized BuildLang inference engine per model using Grab-Drop-Glue taped categories
    PrintEngine {
        /// Model preset (qwen3-0.6b, qwen3-35b, qwen4-35b-a3b, jfc3p-titan, llama3-8b, recurloop-1.3b, custom)
        #[arg(long, default_value = "qwen3-35b")]
        preset: String,

        /// Output directory for printed `.bld` engine and `engine_blueprint.bdf`
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// Target hardware profile for virtual GPU forecast (rtx4090, rtx3090, v100_2x, h100, b200, mi300x, rx7900xtx, m4max)
        #[arg(long, default_value = "rtx4090")]
        arch: String,

        /// Quantization format (nvfp4, q8_0, int8, fp8, fp16)
        #[arg(long, default_value = "nvfp4")]
        quant: String,

        /// Override layer count
        #[arg(long)]
        layers: Option<u64>,

        /// Override hidden dimension
        #[arg(long)]
        dim: Option<u64>,

        /// Override attention head count
        #[arg(long)]
        heads: Option<u64>,

        /// Override KV head count (GQA)
        #[arg(long)]
        kv_heads: Option<u64>,

        /// Override FFN intermediate dimension
        #[arg(long)]
        ffn: Option<u64>,

        /// Override vocabulary size
        #[arg(long)]
        vocab: Option<u64>,

        /// Static KV-cache ring context length
        #[arg(long, default_value_t = 4096)]
        seq_len: u64,

        /// Emit ForgeMegakernel (`arXiv:2609.12379`) single-kernel fused decode with 10 milestones + mid-state oracle
        #[arg(long)]
        megakernel: bool,

        /// Multi-Token Prediction (MTP) speculative draft depth (0..=4; auto-enabled at 3 for `qwen4-35b-a3b`)
        #[arg(long, default_value_t = 0)]
        mtp_depth: u64,

        /// Middle-layer loop adapter count (loops N middle layers twice; auto-enabled at 8 for `deepseek-v4.1-flash`)
        #[arg(long, default_value_t = 0)]
        loop_adapter: u64,

        /// Enable LoopCD (`arXiv:2610.02185`) contrastive decoding rescue for 1.75-bit / ultra-low-bit quantization
        #[arg(long)]
        loop_cd: bool,

        /// Immediately compile the printed `.bld` inference engine into a native superoptimized binary
        #[arg(long)]
        compile: bool,

        /// Compile and execute the printed inference engine to verify deterministic output and tape invariants
        #[arg(long)]
        run: bool,

        /// Emit machine-readable buildlang.printed-engine/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Bitvector overflow/bounds elision + counterexample witness, Zero-Knowledge R1CS emission, ISA fault-injection hardening (RISC-V/x86/ARM64), and finite-precision translation validation
    CertifyIsa {
        /// Source file to certify (.bld or Rosetta-supported source)
        file: PathBuf,

        /// Optional reference spec `.bld` for finite-precision differential translation validation (closing Lemma's R-vs-IEEE gap)
        #[arg(long, value_name = "REF_BLD")]
        tv_against: Option<PathBuf>,

        /// Emit deterministic Zero-Knowledge R1CS/AIR arithmetic circuit JSON (Goldilocks field)
        #[arg(long, value_name = "FILE")]
        emit_zk: Option<PathBuf>,

        /// Optional canonical BDF0 receipt output path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Target hardware ISA for fault-injection/glitch audit (riscv64, x86_64, arm64)
        #[arg(long, default_value = "riscv64")]
        target_isa: String,

        /// Enable dual-rail redundant CFI + constant-time cmov/select ISA hardening
        #[arg(long)]
        isa_harden: bool,

        /// Emit machine-readable buildlang.certify-isa/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// I/O-budget-aware compositional parameter-space algebra & model merging (`arXiv:2612.04074` MergePipe + `arXiv:2611.17314` additive analogies)
    MergePipe {
        /// Compositional merge algebra mode (`analogy`, `ties`, `negate`)
        #[arg(long, default_value = "analogy")]
        mode: String,

        /// Number of expert parameter checkpoints in catalog
        #[arg(long, default_value_t = 4)]
        experts: usize,

        /// Number of transformer layers in catalog
        #[arg(long, default_value_t = 32)]
        layers: usize,

        /// Parameter block dimension
        #[arg(long, default_value_t = 4096)]
        block_dim: usize,

        /// I/O budget ratio in (0.05..=1.0], e.g. 0.25 for 75%+ read reduction
        #[arg(long, default_value_t = 0.25)]
        io_budget: f64,

        /// Optional canonical BDF0 replayable lineage manifest output path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Emit machine-readable buildlang.merge-pipe/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Headless pure-native 3D B-Rep CAD pipe engine with semantic selectors, Euler-Poincare manifold check, pure-CPU zero-GPU software preview (< 0.1 ms), and OBJ/STL/SVG/BLD export
    Forma {
        /// Declarative Forma-Pipe expression (e.g. `box(10,10,4) | bevel(top_rim, 0.5) | shell(0.4) | cut(cyl(2,5), center)`)
        #[arg(
            long,
            default_value = "box(10,10,4) | bevel(top_rim, 0.5) | shell(0.4) | cut(cyl(2,5), center)"
        )]
        pipe: String,

        /// Output directory for `.glb`, `.obj`, `.stl`, `.svg`, `.bld`, and `forma_manifest.bdf`
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// Pascal AECO disjoint multi-opening wall batch count (0..=64; guarantees 0 T-junctions)
        #[arg(long, default_value_t = 0)]
        building_openings: usize,

        /// Enable batched solid roof recipe (eliminates coplanar grazing thin-shell CSG area regressions)
        #[arg(long)]
        roof_solid_batch: bool,

        /// Compile the emitted `.bld` Playground geometry kernel
        #[arg(long)]
        compile: bool,

        /// Compile and execute the emitted `.bld` Playground geometry kernel
        #[arg(long)]
        run: bool,

        /// Emit machine-readable buildlang.forma-brep/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Immutable append-only agent event log with query-time derived views (zero lossy dreaming) and white-box activation-probe behavioral cross-check auditing
    EventLog {
        /// Path to the immutable JSONL event log
        #[arg(long, value_name = "FILE")]
        log: PathBuf,

        /// Optional query-time filter terms (epistemic-foraging salience ranking)
        #[arg(long)]
        query: Option<String>,

        /// Optional new immutable event payload to append to the hash chain
        #[arg(long)]
        append: Option<String>,

        /// Optional white-box activation probe score in [0.0, 1.0] (treated as untrusted readout)
        #[arg(long)]
        probe_score: Option<f64>,

        /// Optional observed behavioral verdict (`nominal`, `fail`, `rejected`) to cross-check against probe
        #[arg(long)]
        observed_verdict: Option<String>,

        /// Optional SIM (arXiv:2611.18856) root-cause tag for continual harness evolution commits
        #[arg(long)]
        sim_root_cause: Option<String>,

        /// Optional target model generation tag for SIM scaffolding-debt tracking (e.g. `gemini-4-argon`)
        #[arg(long)]
        sim_model_gen: Option<String>,

        /// Observed trigger count of this harness rule on the target model (0 = candidate for debt pruning)
        #[arg(long)]
        sim_triggers: Option<u64>,

        /// Automatically prune stale defensive scaffolding rules whose trigger count fell to 0 on newer models
        #[arg(long)]
        sim_prune: bool,

        /// Optional canonical BDF0 derived-view snapshot output path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Emit machine-readable buildlang.event-log-view/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// GPU Virtual Memory Management (`cuMemAddressReserve/Create/Map`) fragmentation solver proving zero OOM and exact page conservation
    VmmPlan {
        /// Comma-separated physical VRAM layout in GB (`o`=occupied, `f`=free), e.g. `6o,2f,6o,2f,6o,2f`
        #[arg(long, default_value = "6o,2f,6o,2f,6o,2f")]
        layout: String,

        /// Requested contiguous virtual tensor size in GB
        #[arg(long, default_value_t = 4.0)]
        request_gb: f64,

        /// Physical VMM allocation granularity in MiB
        #[arg(long, default_value_t = 2)]
        page_mb: u64,

        /// Optional canonical BDF0 page-table plan output path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Emit machine-readable buildlang.vmm-plan/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Direct raw ARM64/RV64GC Zicond machine-word emitter, deterministic Ozaki FP64-via-INT8 verifier, mmRISC-3-class OoO SystemVerilog RTL, and Unkernel WASM host-shim isolation certifier
    SiliconForge {
        /// Output directory for SystemVerilog RTL and `silicon_forge_cert.bdf`
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// Number of INT8 mantissa slices for Ozaki FP64 emulation (4..=10)
        #[arg(long, default_value_t = 8)]
        ozaki_slices: usize,

        /// Out-of-order issue width for RV64GC Zicond core RTL (2..=8)
        #[arg(long, default_value_t = 6)]
        ooo_issue_width: usize,

        /// Guest Unkernel WASM Linux RAM budget in MiB
        #[arg(long, default_value_t = 64)]
        wasm_guest_ram_mb: u64,

        /// Emit machine-readable buildlang.silicon-forge/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Mechanical anti-cheat formal verification gate (`hao-ai-lab/vstack`) + bounded BFS RL-infra state-machine verifier (5 THUDM/Slime bug classes)
    VstackGate {
        /// Optional baseline spec/source file for anti-cheat regression comparison
        #[arg(long, value_name = "FILE")]
        baseline: Option<PathBuf>,

        /// Optional candidate patch file audited for weakened invariants, dropped timeout branches, or `assume`/`sorry` cheats
        #[arg(long, value_name = "FILE")]
        candidate: Option<PathBuf>,

        /// Async RL-infra state-machine mode (`verified` or `buggy` planted failing control)
        #[arg(long, default_value = "verified")]
        rl_mode: String,

        /// Optional canonical BDF0 certificate output path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Exit non-zero if any anti-cheat finding or RL-infra invariant violation occurs
        #[arg(long)]
        strict: bool,

        /// Emit machine-readable buildlang.vstack-gate/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Cooperative fuel-metered WASM micro-sandbox fork/rewind tree & SIG-175 fail-closed escape prover (`undrgrnd-labs/pocket`)
    PocketSwarm {
        /// Host RAM budget in GB for density modeling (e.g. 16.0 for Raspberry Pi 5)
        #[arg(long, default_value_t = 16.0)]
        host_ram_gb: f64,

        /// Target concurrent micro-sandbox agents
        #[arg(long, default_value_t = 15000)]
        target_agents: usize,

        /// Deterministic instruction fuel budget per cooperative slice
        #[arg(long, default_value_t = 1024)]
        fuel_limit: u64,

        /// Optional canonical BDF0 manifest output path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Emit machine-readable buildlang.pocket-swarm/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// First-class compile-time `Scope` hygiene expander (`#scope_caller`, `#scope_parent`, `#expand`, strict declaration-before-use)
    ScopeExpand {
        /// Input source file containing `#scope_caller` / `#scope_parent` / `#expand` macros
        input: PathBuf,

        /// Output expanded BuildLang `.bld` file path
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Optional canonical BDF0 resolution certificate path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Compile the expanded `.bld` output into a native executable
        #[arg(long)]
        compile: bool,

        /// Compile and execute the expanded `.bld` output
        #[arg(long)]
        run: bool,

        /// Emit machine-readable buildlang.scope-expand/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Zero-dependency native BuildLang reverse-engineering suite (PE/ELF/Mach-O/WASM/APK/DEX/CLR dissector, ReloX dual-base rebaser, RF/IQ demodulator, symbolic path check & `harrington-tri-channel/1` clean-room `.bld` oracle)
    ReaForge {
        /// Optional real binary/firmware/APK/WASM/EXE target on disk to dissect natively with zero external tools
        #[arg(long, value_name = "FILE")]
        input: Option<PathBuf>,

        /// Output directory for `rea_cleanroom_decoder.bld` and `rea_forge_cert.bdf`
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// First base address for ReloX dual-dump differential scan
        #[arg(long, default_value_t = 0x140000000)]
        base_a: u64,

        /// Second base address for ReloX dual-dump differential scan
        #[arg(long, default_value_t = 0x180000000)]
        base_b: u64,

        /// RF carrier frequency in MHz for baseband IQ OOK demodulator
        #[arg(long, default_value_t = 433.92)]
        carrier_mhz: f64,

        /// Compile the clean-room `.bld` oracle into a native executable
        #[arg(long)]
        compile: bool,

        /// Compile and execute the clean-room `.bld` oracle
        #[arg(long)]
        run: bool,

        /// Emit machine-readable buildlang.rea-forge/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Zero-dependency GPU kernel formal verifier (`TensorLean` arXiv:2612.05654 surpass: happens-before data-race, warp-uniform barrier divergence, OOB bounds, inductive FP error & zero-sorry Lean 4 emitter)
    PtxProve {
        /// Input GPU kernel file (PTX, HLSL, or BuildLang GPU kernel)
        #[arg(long, value_name = "FILE")]
        kernel: PathBuf,

        /// Optional output path for zero-sorry, zero-axiom Lean 4 proof module (`lean --trust=0` compatible)
        #[arg(long, value_name = "FILE")]
        emit_lean: Option<PathBuf>,

        /// Optional canonical BDF0 proof certificate output path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Exit non-zero if any GPU data race, barrier divergence, or OOB bug is detected
        #[arg(long)]
        strict: bool,

        /// Emit machine-readable buildlang.ptx-prove/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Zero-dependency fenced-lease RL rollout control plane (`mendotaAI/nacra` surpass: kill-9 fenced epochs, infra/model/reward-hack isolation, credential firewall & >16.4x structural delta compression)
    NacraLedger {
        /// Number of simulated RL rollout trials (16..=4096)
        #[arg(long, default_value_t = 128)]
        trials: usize,

        /// Output directory for `nacra_rollouts.bin` and `clean_rl_trajectories.jsonl`
        #[arg(short, long, value_name = "DIR")]
        out_dir: Option<PathBuf>,

        /// Optional canonical BDF0 ledger certificate output path
        #[arg(long, value_name = "FILE")]
        out_bdf: Option<PathBuf>,

        /// Emit machine-readable buildlang.nacra-ledger/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Zero-dependency procedural physics-first 3D asset & scene compiler (`Hyper3D`/`Meshy`/`Tripo` surpass + `@aurimasgasiulis` O(1) infinite-resolution Bezier curve textures on 3D surfaces)
    WorldForge {
        /// Scene/asset preset (`oak-tree` or `street-scene`)
        #[arg(long, default_value = "oak-tree")]
        preset: String,

        /// Hard triangle budget ceiling (default 10000 for game-ready oak tree)
        #[arg(long, default_value_t = 10000)]
        max_tris: usize,

        /// Embed O(1) random-access quadratic Bezier curve-on-3D-surface UV descriptor (>1000x VRAM savings vs 4K bitmap)
        #[arg(long)]
        curve_svg_tex: bool,

        /// Output directory for `.glb`, `.obj`, `preview_iso.svg`, `world_scene.bld`, and `world_forge_cert.bdf`
        #[arg(short, long, value_name = "DIR")]
        output: Option<PathBuf>,

        /// Compile the emitted Playground `.bld` scene kernel into a native executable
        #[arg(long)]
        compile: bool,

        /// Compile and execute the emitted Playground `.bld` scene kernel
        #[arg(long)]
        run: bool,

        /// Emit machine-readable buildlang.world-forge/v1 JSON
        #[arg(long)]
        json: bool,
    },

    /// Migrate a polyglot codebase, COBOL/mainframe asset, binary IP, or exabyte dataset to any target language
    Migrate {
        /// Input directory, source file, COBOL/Fortran module, binary IP, or streaming dataset
        input: PathBuf,

        /// Target language to emit (46 supported: bld, lua, luau, odin, rust, c, cpp, zig, go, js, ts, python, julia, mojo, nim, bend, csharp, java, kotlin, swift, dart, ruby, php, elixir, gleam, haskell, ocaml, scala, clojure, r, d, vlang, crystal, fortran, cobol, ada, solidity, move, wgsl, hlsl, glsl, msl, cuda, sql, wat, verilog)
        #[arg(long, default_value = "bld", value_name = "LANG")]
        to: String,

        /// Output source file (or executable base path when --compile is passed)
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,

        /// Immediately compile the migrated output into an optimized native executable
        #[arg(long)]
        compile: bool,

        /// Number of parallel migration worker threads (defaults to available CPU cores)
        #[arg(short = 'j', long, value_name = "N")]
        jobs: Option<usize>,

        /// Bounded streaming ring-buffer chunk size in MiB (O(1) RAM for TB/PB/EB streams)
        #[arg(long, default_value_t = 8)]
        chunk_mb: usize,

        /// Emit machine-readable buildlang.migrate-checkpoint/v2 JSON summary to stdout
        #[arg(long)]
        json: bool,
    },

    /// Static asymptotic complexity, loop-allocation, AoS->SoA, GPU-offload & capability analyzer across 46 languages
    Analyze {
        /// File or directory to analyze (.bld, .lua, .odin, .rs, .c, .cpp, .py, .go, .zig, .ts, .cbl, etc.)
        path: PathBuf,

        /// Emit machine-readable buildlang.analyze-report/v1 JSON to stdout
        #[arg(long)]
        json: bool,
    },

    /// Zero-Z3 6-engine formal verification suite (Octagon Abstract Interp, k-Induction + Ranking Termination, Temporal CTL, 4-Way Equivalence, Constant-Time & auto Lean 4 proof emission)
    Prove {
        /// File or directory to formally prove (.bld, .lua, .odin, .rs, .c, .cpp, .py, .go, .zig, .ts, .cbl, etc.)
        path: PathBuf,

        /// Synthesize a standalone zero-sorry, zero-axiom Lean 4 proof module (`lean --trust=0` ready)
        #[arg(long, value_name = "FILE")]
        emit_lean: Option<PathBuf>,

        /// Write a sealed `buildlang.formal-proof-cert/v1` cryptographic proof certificate
        #[arg(long, value_name = "FILE")]
        emit_cert: Option<PathBuf>,

        /// Emit machine-readable `buildlang.formal-proof-cert/v1` JSON to stdout
        #[arg(long)]
        json: bool,
    },

    /// Explain a diagnostic code such as BL0301, or list every code
    Explain {
        /// The code to explain; omit it to list every code
        code: Option<String>,
    },

    /// Build a project
    Build {
        /// Project directory
        #[arg(default_value = ".")]
        path: PathBuf,

        /// Build in release mode
        #[arg(long)]
        release: bool,

        /// Emit type: 'c' for C source only, 'header' for a C export header,
        /// 'staticlib' for a static library plus header (no `fn main`),
        /// 'exe' for executable (default)
        #[arg(long, default_value = "exe")]
        emit: String,

        /// Keep the intermediate .c file after compilation
        #[arg(long)]
        keep_c: bool,

        /// Code generation target: c, llvm, x86-64, arm64, wasm, spirv, hlsl, glsl, rust
        #[arg(long, default_value = "c")]
        target: String,

        /// HLSL Shader Model profile (`5.0`, `5.1`, `6.0` .. `6.10`) for `--target hlsl`
        #[arg(long = "shader-model", value_name = "SM", default_value = "6.6")]
        shader_model: String,

        /// Generated-program stdio behavior: native, portable-lf. portable-lf is C-backend only.
        #[arg(long, default_value_t = StdioMode::Native)]
        stdio_mode: StdioMode,

        /// Run the V5 certified e-graph superoptimizer over MIR before backend codegen
        #[arg(long)]
        superopt: bool,

        /// Write the sealed `buildlang.superopt-cert/v1` proof certificate to PATH ('-' = stdout).
        /// Implies `--superopt`.
        #[arg(long, value_name = "PATH")]
        emit_cert: Option<PathBuf>,

        /// Write the sealed `buildlang.gpu-tv-cert/v1` GPU polyhedral + subgroup translation
        /// validation certificate to PATH ('-' = stdout). Implies `--superopt`.
        #[arg(long, value_name = "PATH")]
        emit_gpu_cert: Option<PathBuf>,

        /// Subgroup reduction determinism mode for GPU translation validation:
        /// `strict-bit-exact` (default) or `bounded-ulp`
        #[arg(long, default_value = "strict-bit-exact", value_parser = ["strict-bit-exact", "bounded-ulp"])]
        subgroup_mode: String,

        /// Enforce Pillar 6 compile-time CFG ownership, escape, borrow-aliasing, and strict-linear verification before emitting output
        #[arg(long = "strict-ownership")]
        strict_ownership: bool,
    },

    /// Run a file directly
    Run {
        /// Input file
        file: PathBuf,

        /// Generated-program stdio behavior: native, portable-lf. portable-lf is C-backend only.
        #[arg(long, default_value_t = StdioMode::Native)]
        stdio_mode: StdioMode,

        /// Emit a sealed scientific-runtime receipt to PATH ('-' = stdout).
        /// When set, buildc captures the program's numeric stdout as a
        /// measurement series, checks the invariant, and writes the receipt.
        /// Without this flag, native-mode `run` behavior is byte-identical to before.
        #[arg(long, value_name = "PATH")]
        emit_receipt: Option<PathBuf>,

        /// Invariant to check over the captured series (v0: only
        /// `energy-monotone`). Ignored unless `--emit-receipt` is set.
        #[arg(long, default_value = "energy-monotone")]
        invariant: String,

        /// Measurement metric name recorded in the receipt.
        #[arg(long, default_value = "series")]
        metric: String,

        /// Physical unit of the measured series (e.g. `J`, `m/s`, `kg*m/s^2`,
        /// `1` for dimensionless). Parsed and CANONICALIZED through the
        /// dimensional-analysis core: a malformed or unknown unit is a hard
        /// error, and the receipt records the checked canonical form (so
        /// `m*s^-1` and `m/s` seal identically). Ignored unless
        /// `--emit-receipt` is set.
        #[arg(long, value_name = "UNIT")]
        units: Option<String>,

        /// Columns per row of the captured series (row-major). `1` (default)
        /// for the single-scalar invariants; `>= 2` for `--invariant relation`,
        /// whose verifier compares the columns of each row.
        #[arg(long, default_value = "1")]
        columns: usize,

        /// Free-text problem label recorded in the receipt (e.g.
        /// "1d-heat-equation-energy").
        #[arg(long)]
        problem: Option<String>,

        /// Declare the numerical method (recorded as author-DECLARED; buildc
        /// cannot derive scheme semantics from source).
        #[arg(long, value_name = "DESCRIPTION")]
        method: Option<String>,

        /// Declare this run a negative fixture: an invariant FAIL is EXPECTED
        /// and yields receipt_status FAIL_EXPECTED instead of FAIL_UNEXPECTED.
        #[arg(long)]
        negative_fixture: bool,

        /// Seed for the program's `random_f64()` stream (the Random
        /// capability). buildc sets BUILD_RANDOM_SEED for the program and,
        /// with `--emit-receipt`, seals the seed so `receipt verify` re-runs
        /// the exact stream. A Random-using program REQUIRES this (an
        /// unseeded draw aborts); a program with no Random capability
        /// refuses it (nothing would consume it).
        #[arg(long, value_name = "N")]
        seed: Option<u64>,

        /// Declare the run a Monte Carlo estimate: the estimator's id (e.g.
        /// `mean`). All three `--mc-*` flags declare together or not at all;
        /// a partial declaration is refused (the claim is the interval,
        /// never the point). Sealed into the receipt's `monte_carlo` block.
        #[arg(long, value_name = "ID")]
        mc_estimator: Option<String>,

        /// The MC declaration's sample count n (the denominator). Non-zero.
        #[arg(long, value_name = "N")]
        mc_samples: Option<u64>,

        /// The MC declaration's interval method (e.g. `normal-approx-95`).
        #[arg(long, value_name = "METHOD")]
        mc_interval: Option<String>,

        /// Declare the Monte Carlo run EXECUTED: the verifier re-derives the
        /// interval from raw sufficient-statistic columns the kernel prints
        /// (successes/trials counters beside the invariant scalar) instead of
        /// trusting the declaration. Requires all three --mc-* flags together;
        /// forces --columns to 3 (an unset default is silently upgraded, any
        /// other explicit value is refused, the --cross-backend idiom).
        #[arg(long)]
        mc_executed: bool,

        /// Declare the run a budgeted search: the step ceiling. Both
        /// --budget-* flags declare together or not at all. A budgeted
        /// receipt carries BEST_FOUND_WITHIN_BUDGET and refuses free text
        /// claiming optimality.
        #[arg(long, value_name = "LIMIT")]
        budget_steps: Option<u64>,

        /// The declared steps consumed (at most the ceiling).
        #[arg(long, value_name = "N")]
        budget_consumed: Option<u64>,

        /// The declared wall-clock ceiling in seconds: a member of the
        /// budget declaration, not a freestanding knob. Requires the
        /// --budget-steps/--budget-consumed pair and a positive, finite
        /// value. The `wall_exceeded` flag is DERIVED at emit from this
        /// ceiling against the SEALED measured wall time.
        #[arg(long, value_name = "LIMIT")]
        budget_wall_seconds: Option<f64>,

        /// Run the kernel through a SECOND backend as well and seal a
        /// 2-column cross-backend receipt (the C anchor and the secondary
        /// lane's outputs, checked for agreement). v0 supports `rust` (the
        /// repo's validation lane) only. Requires `--invariant cross-backend`
        /// (and vice versa). Refused with `--gpu`, with `--seed`, with
        /// `--mc-*` (Monte Carlo needs Random, which this refuses anyway),
        /// and on a `Random`-observing kernel (the Rust lane has no seeded
        /// PRNG builtin, so the streams could not agree).
        #[arg(long, value_name = "TARGET")]
        cross_backend: Option<String>,

        /// Execute a `#[compute]` kernel on the physical GPU (Vulkan) and
        /// cross-check the readback against the CPU-C scalar loop within
        /// tolerance. Requires a build with `--features gpu` and a Vulkan device.
        #[arg(long)]
        gpu: bool,

        /// Compile the generated C with optimisation (`-O2`, or `/O2` with
        /// MSVC) instead of debug info. Refused with `--emit-receipt`, whose
        /// verifier rebuilds the program the default way.
        #[arg(long)]
        release: bool,

        /// Run the V5 certified e-graph superoptimizer over MIR before C codegen
        #[arg(long)]
        superopt: bool,

        /// Write the sealed `buildlang.superopt-cert/v1` proof certificate to PATH ('-' = stdout).
        /// Implies `--superopt`.
        #[arg(long, value_name = "PATH")]
        emit_cert: Option<PathBuf>,

        /// Arguments to pass to the program
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },

    /// Benchmark a BuildLang program in release mode with determinism verification
    Bench {
        /// BuildLang source file (.bld) to benchmark
        file: PathBuf,

        /// Number of timed runs (default: 10)
        #[arg(long, default_value_t = 10)]
        runs: usize,

        /// Number of untimed warmup runs (default: 2)
        #[arg(long, default_value_t = 2)]
        warmup: usize,

        /// Run the certified e-graph superoptimizer over MIR before C codegen
        #[arg(long)]
        superopt: bool,

        /// Emit machine-readable buildlang.bench/v1 JSON to stdout
        #[arg(long)]
        json: bool,
    },

    /// Start a REPL session
    Repl,

    /// Start the Language Server Protocol server
    Lsp,

    /// Serve the compiler as Model Context Protocol tools over stdio (check, explain)
    Mcp,

    /// Watch shader files and recompile on change
    Watch {
        /// Directory or file to watch
        #[arg(default_value = ".")]
        path: PathBuf,

        /// Target format: 'spirv' (default), 'c'
        #[arg(long, default_value = "spirv")]
        target: String,
    },

    /// Format BuildLang source files
    Fmt {
        /// Input file to format
        file: PathBuf,

        /// Check formatting without modifying (exit 1 if changes needed)
        #[arg(long)]
        check: bool,

        /// Write formatted output back to the file
        #[arg(short, long)]
        write: bool,
    },

    /// Package manager
    Pkg {
        #[command(subcommand)]
        command: pkg_cli::PkgCommands,
    },

    /// Semantic corpus verification and receipt checks
    Corpus {
        #[command(subcommand)]
        command: CorpusCommands,
    },

    /// Built-in check policy profiles for CI and release gates
    Policy {
        #[command(subcommand)]
        command: PolicyCommands,
    },

    /// Verify saved accountability receipts against current source inputs
    Receipt {
        #[command(subcommand)]
        command: ReceiptCommands,
    },

    /// Run tests - compile .bld programs and verify output against .expected files
    Test {
        /// Directory containing test programs [default: tests/programs]
        #[arg(default_value = "tests/programs")]
        directory: PathBuf,

        /// Only run tests matching this substring
        #[arg(short, long)]
        filter: Option<String>,

        /// Show output for passing tests
        #[arg(long)]
        verbose: bool,

        /// Don't stop on first failure
        #[arg(long)]
        no_fail_fast: bool,
    },

    /// Lint a BuildLang source file, or a package directory as one unit
    Lint {
        /// Input file to lint, or a package directory
        file: PathBuf,
    },

    /// Diagnose local compiler, toolchain, backend, and package readiness
    Doctor {
        /// Emit machine-readable buildlang.doctor/v1 JSON to stdout
        #[arg(long)]
        json: bool,
    },

    /// Verify the laws and contracts in a file: proved, refuted or unknown
    Verify {
        /// Input file
        file: PathBuf,

        /// Print the `buildlang-verify/v1` JSON report
        #[arg(long)]
        json: bool,
    },

    /// Translation validation: compile to C, certify each function, check the certificates
    Tv {
        /// Input file
        file: PathBuf,

        /// Keep the C file and the certificate in this directory
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,

        /// Print the `buildlang-tv-report/v1` JSON report
        #[arg(long)]
        json: bool,
    },

    /// Hash the emitted C over several fresh compiler runs; exit 1 if any run differs
    BuildHash {
        /// Input file
        file: PathBuf,

        /// Number of separate compiler runs to compare (at least 2)
        #[arg(long, default_value_t = 3)]
        runs: usize,

        /// Print the `buildlang-build-hash/v1` JSON record
        #[arg(long)]
        json: bool,
    },

    /// Check saved translation-validation certificates (the independent checker alone)
    TvCheck {
        /// The BuildLang source
        source: PathBuf,
        /// The C the backend emitted for it
        c: PathBuf,
        /// The certificate
        cert: PathBuf,

        /// Print the `buildlang-tv-report/v1` JSON report
        #[arg(long)]
        json: bool,
    },

    /// Mid-level IR (MIR) interlingua: emit and load the versioned JSON form
    Mir {
        #[command(subcommand)]
        command: MirCommands,
    },

    /// BuildDB/BuildQL: a compiled program as tables (qdb format), queries over
    /// them, and checked transforms
    Bql {
        #[command(subcommand)]
        command: bql_cli::BqlCommands,
    },

    /// Build Data Format (BDF): convert between the canonical JSON projection
    /// and the canonical binary form, or validate a file
    Bdf {
        #[command(subcommand)]
        command: BdfCommands,
    },

    /// Independently verify a `buildlang.superopt-cert/v1` or `buildlang.gpu-tv-cert/v1`
    /// certificate JSON file (fail-closed)
    VerifyCert {
        /// Path to the certificate JSON file
        file: PathBuf,

        /// Optional emitted GPU shader file to pin against `shader_sha256`
        #[arg(long, value_name = "FILE")]
        shader: Option<PathBuf>,
    },

    /// Print version information
    Version,
}

#[derive(Subcommand)]
enum BdfCommands {
    /// Encode a canonical-JSON BDF value into the canonical binary form
    Encode {
        /// Input JSON file (the BDF JSON projection)
        input: PathBuf,

        /// Output binary file (defaults to stdout as raw bytes)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },

    /// Decode a canonical-binary BDF value into the canonical JSON projection
    Decode {
        /// Input binary file written by `buildc bdf encode`
        input: PathBuf,

        /// Output JSON file (defaults to stdout)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },

    /// Validate a BDF file (binary `.bdf` or JSON) and print its digest/summary
    Validate {
        /// Input file (auto-detected: binary if it starts with the BDF magic)
        file: PathBuf,
    },

    /// Bridge a `project-telos.flagship-action/v1` JSON envelope into a
    /// canonical-binary BDF message (lossless)
    FromFlagshipAction {
        /// Input flagship-action/v1 JSON file
        input: PathBuf,

        /// Output binary `.bdf` message file (defaults to stdout as raw bytes)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },

    /// Reconstruct a `project-telos.flagship-action/v1` JSON envelope from a
    /// canonical-binary BDF message (lossless)
    ToFlagshipAction {
        /// Input binary `.bdf` message written by `from-flagship-action`
        input: PathBuf,

        /// Output JSON file (defaults to stdout)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum MirCommands {
    /// Lower a program to MIR and write the versioned `buildlang.mir/v0` JSON
    Emit {
        /// Input BuildLang source file
        file: PathBuf,

        /// Output JSON file (defaults to stdout)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },

    /// Load a `buildlang.mir/v0` JSON file and print its digest and summary
    Load {
        /// Input MIR JSON file written by `buildc mir emit`
        file: PathBuf,
    },
}

#[derive(Subcommand)]
enum CorpusCommands {
    /// Verify manifest, receipts, and C backend stdout against the semantic corpus
    Verify {
        /// Semantic corpus root directory
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Rewrite the C execution receipt after C stdout verification passes
        #[arg(long)]
        write: bool,
    },
    /// Re-run the semantic corpus through the Rust backend and refresh its receipt
    RefreshRustReceipt {
        /// Semantic corpus root directory
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum PolicyCommands {
    /// List built-in check policy profiles
    List {
        /// Emit the built-in policy catalog as machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Print a built-in check policy profile as JSON
    Print {
        /// Built-in profile name
        name: String,
        /// Write the profile to a file instead of stdout
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Scaffold an exact strict policy from a check receipt
    Scaffold {
        /// Check receipt JSON written by `buildc check --receipt`
        receipt: PathBuf,
        /// Write the scaffolded policy to a file instead of stdout
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ReceiptCommands {
    /// Verify a buildc check receipt against current source inputs
    Verify {
        /// Check receipt JSON written by `buildc check --receipt`
        receipt: PathBuf,
        /// Source file to verify instead of the source path embedded in the receipt
        #[arg(long, value_name = "PATH")]
        source: Option<PathBuf>,
        /// Require the receipt to have been checked under a built-in policy profile
        #[arg(long, value_name = "NAME")]
        expect_profile: Option<String>,
        /// Require the receipt policy source digest to match a SHA-256 digest
        #[arg(long, value_name = "HEX")]
        expect_policy_digest: Option<String>,
        /// Emit a machine-readable verification report
        #[arg(long)]
        json: bool,
        /// Instead of verifying, prove the verifier can FAIL: tamper each sealed
        /// field of this (scientific-runtime) receipt and assert each tamper is
        /// rejected with its expected failure_class
        #[arg(long)]
        self_test: bool,
    },
    /// Build or verify a receipt chain: an ordered, tamper-evident bundle of
    /// scientific-runtime receipts carrying one re-checkable provenance thread
    Chain {
        #[command(subcommand)]
        command: ChainCommands,
    },
    /// Verify a receipt corpus: emit and re-verify every declared example kernel
    /// and assert each classifies (PASS / FAIL_EXPECTED) exactly as declared
    Corpus {
        /// Corpus manifest JSON (schema `buildlang-scientific-receipt-corpus/v0`)
        manifest: PathBuf,
    },
    /// Export a scientific-runtime receipt as a Crucible-ingestible measurement
    /// (the Telos bridge). The receipt is RE-VERIFIED first and the measurement's
    /// deviation is derived from the fresh re-run, never copied from stored
    /// values; the replay command is sealed in a `recheck` descriptor so the
    /// measurement is witnessed, not asserted.
    Export {
        /// Scientific-runtime receipt JSON written by `buildc run --emit-receipt`
        receipt: PathBuf,
        /// Output path for the measurement JSON (`-` = stdout)
        #[arg(short, long, value_name = "PATH", default_value = "-")]
        output: PathBuf,
        /// Crucible claim id to bind the measurement to (the thesis side owns
        /// claim identity; without it the ingester must bind before assessment)
        #[arg(long, value_name = "ID", default_value = "")]
        claim_id: String,
        /// sha256 of the bound claim's canonical form (same binding note)
        #[arg(long, value_name = "HEX", default_value = "")]
        claim_sha256: String,
        /// The bound claim PREDICTS the invariant failure (valid only for a
        /// negative-fixture receipt): deviation becomes claim-relative, so a
        /// fixture failing as predicted measures 0 and an unexpected pass
        /// measures 1. Without this, Crucible's pure margin math would read
        /// every expected failure as DRIFT (there is no thesis-side reframe).
        #[arg(long)]
        claim_expects_failure: bool,
    },
}

#[derive(Subcommand)]
enum ChainCommands {
    /// Build a chain manifest over an ordered list of scientific-runtime receipts
    Build {
        /// Member receipt files, in chain order (two or more)
        #[arg(required = true, num_args = 1..)]
        receipts: Vec<PathBuf>,
        /// Output path for the chain manifest JSON (`-` = stdout)
        #[arg(short, long, value_name = "PATH", default_value = "-")]
        output: PathBuf,
    },
    /// Verify a chain manifest: re-check the chain seal, pin each member to its
    /// recorded seal, and re-verify each member receipt
    Verify {
        /// Chain manifest JSON written by `buildc receipt chain build`
        manifest: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    buildlang::types::set_stdlib_dir_finder(find_stdlib_path);

    // Type checking and the other AST-recursive passes recurse on the native
    // stack in proportion to a program's nesting and size. A large but finite
    // program -- deep expression trees, or a long function reachable from an
    // entry point, which triggers a second whole-program effect pass -- can
    // exceed the default 8 MB main-thread stack and abort the process. The
    // engine must fail closed with a diagnostic and never abort, so run the
    // whole command on a worker thread with a large stack. This is the same
    // technique rustc uses for the same recursion. A stack this large clears
    // every realistic program; a truly pathological input would still need a
    // recursion-depth guard in the checker to turn a would-be overflow into a
    // diagnostic, which this does not add.
    let result = std::thread::Builder::new()
        .name("buildc".into())
        .stack_size(256 * 1024 * 1024)
        .spawn(move || run_cli(cli))
        .expect("failed to spawn compiler worker thread")
        .join()
        .unwrap_or_else(|_| {
            eprintln!("error: internal compiler error (worker thread panicked)");
            Err(70)
        });

    match result {
        Ok(()) => ExitCode::SUCCESS,
        // A code outside 0..=255 comes from a program `buildc run` started
        // that terminated abnormally (on Windows an NTSTATUS such as
        // 0xC0000005). `ExitCode::from(code as u8)` turned that into an
        // ordinary-looking 5 (issue #84); pass the full code through.
        Err(code) if !(0..=255).contains(&code) => {
            eprintln!(
                "error: the program terminated abnormally (exit code {code}, 0x{:08X})",
                code as u32
            );
            std::process::exit(code)
        }
        Err(code) => ExitCode::from(code as u8),
    }
}

/// Dispatch a parsed CLI invocation to its command handler.
///
/// Split out of `main` so it can run on a large-stack worker thread; see the
/// comment there for why.
fn run_cli(cli: Cli) -> Result<(), i32> {
    match cli.command {
        Some(Commands::Lex { file, verbose }) => cmd_lex(&file, verbose),
        Some(Commands::Parse { file, json }) => cmd_parse(&file, json),
        Some(Commands::Check {
            file,
            receipt,
            policy,
            profile,
            expect_profile_digest,
            error_format,
            sovereign_audit,
            sovereign_manifest_json,
            deny_effect,
            effect_manifest_json,
            max_stack_bytes,
            wcet_manifest_json,
            constant_time,
            ct_manifest_json,
            strict_determinism,
            det_manifest_json,
            no_ub_arith,
            arith_manifest_json,
            strict_ownership,
            ownership_manifest_json,
        }) => cmd_check(
            &file,
            receipt.as_deref(),
            policy.as_deref(),
            profile.as_deref(),
            expect_profile_digest.as_deref(),
            error_format == "json",
            &CheckMirAuditFlags {
                sovereign_audit,
                sovereign_manifest_json,
                deny_effect,
                effect_manifest_json,
                max_stack_bytes,
                wcet_manifest_json,
                constant_time,
                ct_manifest_json,
                strict_determinism,
                det_manifest_json,
                no_ub_arith,
                arith_manifest_json,
                strict_ownership,
                ownership_manifest_json,
            },
        ),
        Some(Commands::CheckDir {
            dir,
            jobs,
            json,
            fail_list,
        }) => check_dir_cli::cmd_check_dir(&dir, jobs, json, fail_list.as_deref()),
        Some(Commands::Adopt {
            target,
            output,
            compile,
            run,
            json,
            max_files,
            threads,
            max_lifted,
            resume,
        }) => {
            let opts = adopt_cli::AdoptOptions {
                max_files,
                threads,
                resume,
                max_lifted,
            };
            let (bld_src, _report) =
                adopt_cli::run_adopt_command(&target, output.as_deref(), json, &opts)?;
            if compile || run {
                let exe_out = bld_src.with_extension("exe");
                cmd_compile(
                    &bld_src,
                    Some(&exe_out),
                    3,
                    false,
                    None,
                    None,
                    "6.6",
                    StdioMode::Native,
                    false,
                    None,
                    None,
                    true,
                    true,
                    false,
                )?;
                if run {
                    let status = std::process::Command::new(&exe_out).status().map_err(|e| {
                        eprintln!("error: failed to run '{}': {e}", exe_out.display());
                        1
                    })?;
                    if !status.success() {
                        return Err(status.code().unwrap_or(1));
                    }
                }
            }
            Ok(())
        }
        Some(Commands::Eject {
            input,
            output,
            targets,
            verify_compile,
            json,
        }) => {
            let _ = eject_cli::run_eject_command(
                &input,
                output.as_deref(),
                &targets,
                verify_compile,
                json,
            )?;
            Ok(())
        }
        Some(Commands::VgpuSim {
            file,
            arch,
            m,
            n,
            k,
            dtype,
            out_bdf,
            json,
        }) => {
            let opts = print_engine_cli::VgpuSimOptions {
                source_bld: file,
                arch,
                m,
                n,
                k,
                dtype,
                out_bdf,
                json,
            };
            print_engine_cli::run_vgpu_sim_command(&opts)?;
            Ok(())
        }
        Some(Commands::PrintEngine {
            preset,
            output,
            arch,
            quant,
            layers,
            dim,
            heads,
            kv_heads,
            ffn,
            vocab,
            seq_len,
            megakernel,
            mtp_depth,
            loop_adapter,
            loop_cd,
            compile,
            run,
            json,
        }) => {
            let opts = print_engine_cli::PrintEngineOptions {
                preset,
                output_dir: output,
                arch,
                quant,
                layers,
                dim,
                heads,
                kv_heads,
                ffn,
                vocab,
                seq_len,
                megakernel,
                mtp_depth,
                loop_adapter,
                loop_cd,
                json,
            };
            let (bld_src, _report) = print_engine_cli::run_print_engine_command(&opts)?;
            if compile || run {
                let exe_out = bld_src.with_extension("exe");
                cmd_compile(
                    &bld_src,
                    Some(&exe_out),
                    3,
                    false,
                    None,
                    None,
                    "6.6",
                    StdioMode::Native,
                    false,
                    None,
                    None,
                    true,
                    true,
                    false,
                )?;
                if run {
                    let status = std::process::Command::new(&exe_out).status().map_err(|e| {
                        eprintln!("error: failed to run '{}': {e}", exe_out.display());
                        1
                    })?;
                    if !status.success() {
                        return Err(status.code().unwrap_or(1));
                    }
                }
            }
            Ok(())
        }
        Some(Commands::CertifyIsa {
            file,
            tv_against,
            emit_zk,
            out_bdf,
            target_isa,
            isa_harden,
            json,
        }) => {
            let opts = w102_frontier_cli::CertifyIsaOptions {
                file,
                tv_against,
                emit_zk,
                out_bdf,
                target_isa,
                isa_harden,
                json,
            };
            w102_frontier_cli::run_certify_isa_command(&opts)?;
            Ok(())
        }
        Some(Commands::MergePipe {
            mode,
            experts,
            layers,
            block_dim,
            io_budget,
            out_bdf,
            json,
        }) => {
            let opts = w102_frontier_cli::MergePipeOptions {
                mode,
                experts,
                layers,
                block_dim,
                io_budget,
                out_bdf,
                json,
            };
            w102_frontier_cli::run_merge_pipe_command(&opts)?;
            Ok(())
        }
        Some(Commands::Forma {
            pipe,
            output,
            building_openings,
            roof_solid_batch,
            compile,
            run,
            json,
        }) => {
            let opts = w102_frontier_cli::FormaOptions {
                pipe,
                output_dir: output,
                building_openings,
                roof_solid_batch,
                json,
            };
            let (bld_src, _report) = w102_frontier_cli::run_forma_command(&opts)?;
            if compile || run {
                let exe_out = bld_src.with_extension("exe");
                cmd_compile(
                    &bld_src,
                    Some(&exe_out),
                    3,
                    false,
                    None,
                    None,
                    "6.6",
                    StdioMode::Native,
                    false,
                    None,
                    None,
                    true,
                    true,
                    false,
                )?;
                if run {
                    let status = std::process::Command::new(&exe_out).status().map_err(|e| {
                        eprintln!("error: failed to run '{}': {e}", exe_out.display());
                        1
                    })?;
                    if !status.success() {
                        return Err(status.code().unwrap_or(1));
                    }
                }
            }
            Ok(())
        }
        Some(Commands::EventLog {
            log,
            query,
            append,
            probe_score,
            observed_verdict,
            sim_root_cause,
            sim_model_gen,
            sim_triggers,
            sim_prune,
            out_bdf,
            json,
        }) => {
            let opts = w102_frontier_cli::EventLogOptions {
                log_path: log,
                query,
                append_event: append,
                probe_score,
                observed_verdict,
                sim_root_cause,
                sim_model_gen,
                sim_triggers,
                sim_prune,
                out_bdf,
                json,
            };
            w102_frontier_cli::run_event_log_command(&opts)?;
            Ok(())
        }
        Some(Commands::VmmPlan {
            layout,
            request_gb,
            page_mb,
            out_bdf,
            json,
        }) => {
            let opts = w103_silicon_vmm_cli::VmmPlanOptions {
                layout,
                request_gb,
                page_mb,
                out_bdf,
                json,
            };
            w103_silicon_vmm_cli::run_vmm_plan_command(&opts)?;
            Ok(())
        }
        Some(Commands::SiliconForge {
            output,
            ozaki_slices,
            ooo_issue_width,
            wasm_guest_ram_mb,
            json,
        }) => {
            let opts = w103_silicon_vmm_cli::SiliconForgeOptions {
                output_dir: output,
                ozaki_slices,
                ooo_issue_width,
                wasm_guest_ram_mb,
                json,
            };
            w103_silicon_vmm_cli::run_silicon_forge_command(&opts)?;
            Ok(())
        }
        Some(Commands::VstackGate {
            baseline,
            candidate,
            rl_mode,
            out_bdf,
            strict,
            json,
        }) => {
            let opts = w104_vstack_pocket_rea_cli::VstackGateOptions {
                baseline,
                candidate,
                rl_mode,
                out_bdf,
                strict,
                json,
            };
            w104_vstack_pocket_rea_cli::run_vstack_gate_command(&opts)?;
            Ok(())
        }
        Some(Commands::PocketSwarm {
            host_ram_gb,
            target_agents,
            fuel_limit,
            out_bdf,
            json,
        }) => {
            let opts = w104_vstack_pocket_rea_cli::PocketSwarmOptions {
                host_ram_gb,
                target_agents,
                fuel_limit,
                out_bdf,
                json,
            };
            w104_vstack_pocket_rea_cli::run_pocket_swarm_command(&opts)?;
            Ok(())
        }
        Some(Commands::ScopeExpand {
            input,
            output,
            out_bdf,
            compile,
            run,
            json,
        }) => {
            let opts = w104_vstack_pocket_rea_cli::ScopeExpandOptions {
                input,
                output_bld: output,
                out_bdf,
                json,
            };
            let (maybe_bld, _report) = w104_vstack_pocket_rea_cli::run_scope_expand_command(&opts)?;
            if compile || run {
                if let Some(bld_src) = maybe_bld {
                    let exe_out = bld_src.with_extension("exe");
                    cmd_compile(
                        &bld_src,
                        Some(&exe_out),
                        3,
                        false,
                        None,
                        None,
                        "6.6",
                        StdioMode::Native,
                        false,
                        None,
                        None,
                        true,
                        true,
                        false,
                    )?;
                    if run {
                        let status =
                            std::process::Command::new(&exe_out).status().map_err(|e| {
                                eprintln!("error: failed to run '{}': {e}", exe_out.display());
                                1
                            })?;
                        if !status.success() {
                            return Err(status.code().unwrap_or(1));
                        }
                    }
                }
            }
            Ok(())
        }
        Some(Commands::ReaForge {
            input,
            output,
            base_a,
            base_b,
            carrier_mhz,
            compile,
            run,
            json,
        }) => {
            let opts = w104_vstack_pocket_rea_cli::ReaForgeOptions {
                input,
                output_dir: output,
                base_a,
                base_b,
                carrier_mhz,
                json,
            };
            let (bld_src, _report) = w104_vstack_pocket_rea_cli::run_rea_forge_command(&opts)?;
            if compile || run {
                let exe_out = bld_src.with_extension("exe");
                cmd_compile(
                    &bld_src,
                    Some(&exe_out),
                    3,
                    false,
                    None,
                    None,
                    "6.6",
                    StdioMode::Native,
                    false,
                    None,
                    None,
                    true,
                    true,
                    false,
                )?;
                if run {
                    let status = std::process::Command::new(&exe_out).status().map_err(|e| {
                        eprintln!("error: failed to run '{}': {e}", exe_out.display());
                        1
                    })?;
                    if !status.success() {
                        return Err(status.code().unwrap_or(1));
                    }
                }
            }
            Ok(())
        }
        Some(Commands::PtxProve {
            kernel,
            emit_lean,
            out_bdf,
            strict,
            json,
        }) => {
            let opts = w105_tensorlean_nacra_world_cli::PtxProveOptions {
                kernel,
                emit_lean,
                out_bdf,
                strict,
                json,
            };
            w105_tensorlean_nacra_world_cli::run_ptx_prove_command(&opts)?;
            Ok(())
        }
        Some(Commands::NacraLedger {
            trials,
            out_dir,
            out_bdf,
            json,
        }) => {
            let opts = w105_tensorlean_nacra_world_cli::NacraLedgerOptions {
                trials,
                out_dir,
                out_bdf,
                json,
            };
            w105_tensorlean_nacra_world_cli::run_nacra_ledger_command(&opts)?;
            Ok(())
        }
        Some(Commands::WorldForge {
            preset,
            max_tris,
            curve_svg_tex,
            output,
            compile,
            run,
            json,
        }) => {
            let opts = w105_tensorlean_nacra_world_cli::WorldForgeOptions {
                preset,
                max_tris,
                curve_svg_tex,
                output_dir: output,
                json,
            };
            let (bld_src, _report) =
                w105_tensorlean_nacra_world_cli::run_world_forge_command(&opts)?;
            if compile || run {
                let exe_out = bld_src.with_extension("exe");
                cmd_compile(
                    &bld_src,
                    Some(&exe_out),
                    3,
                    false,
                    None,
                    None,
                    "6.6",
                    StdioMode::Native,
                    false,
                    None,
                    None,
                    true,
                    true,
                    false,
                )?;
                if run {
                    let status = std::process::Command::new(&exe_out).status().map_err(|e| {
                        eprintln!("error: failed to run '{}': {e}", exe_out.display());
                        1
                    })?;
                    if !status.success() {
                        return Err(status.code().unwrap_or(1));
                    }
                }
            }
            Ok(())
        }
        Some(Commands::Migrate {
            input,
            to,
            output,
            compile,
            jobs,
            chunk_mb,
            json,
        }) => {
            let (out_src, target_lang) = migrate_cli::run_migrate_command(
                &input,
                output.as_deref(),
                &to,
                jobs,
                chunk_mb,
                json,
            )?;
            if compile {
                if target_lang == migrate_cli::EmitLang::BuildLang {
                    let exe_out = out_src.with_extension("exe");
                    cmd_compile(
                        &out_src,
                        Some(&exe_out),
                        3,
                        false,
                        None,
                        None,
                        "6.6",
                        StdioMode::Native,
                        false,
                        None,
                        None,
                        true,
                        true,
                        false,
                    )?;
                } else {
                    migrate_cli::compile_external_target(target_lang, &out_src)?;
                }
            }
            Ok(())
        }
        Some(Commands::Analyze { path, json }) => analyze_cli::cmd_analyze(&path, json),
        Some(Commands::Prove {
            path,
            emit_lean,
            emit_cert,
            json,
        }) => prove_cli::cmd_prove(&path, emit_lean.as_deref(), emit_cert.as_deref(), json),
        Some(Commands::Explain { code }) => cmd_explain(code.as_deref()),
        Some(Commands::Build {
            path,
            release,
            emit,
            keep_c,
            target,
            shader_model,
            stdio_mode,
            superopt,
            emit_cert,
            emit_gpu_cert,
            subgroup_mode,
            strict_ownership,
        }) => cmd_build(
            &path,
            release,
            &emit,
            keep_c,
            &target,
            &shader_model,
            stdio_mode,
            superopt || emit_cert.is_some() || emit_gpu_cert.is_some(),
            emit_cert.as_deref(),
            emit_gpu_cert.as_deref(),
            subgroup_mode == "strict-bit-exact",
            strict_ownership,
        ),
        Some(Commands::Run {
            file,
            stdio_mode,
            emit_receipt,
            invariant,
            metric,
            units,
            columns,
            problem,
            method,
            negative_fixture,
            seed,
            mc_estimator,
            mc_samples,
            mc_interval,
            mc_executed,
            budget_steps,
            budget_consumed,
            budget_wall_seconds,
            cross_backend,
            gpu,
            release,
            superopt,
            emit_cert,
            args,
        }) => {
            if release && (gpu || emit_receipt.is_some()) {
                eprintln!(
                    "Error: --release is not supported with --gpu or --emit-receipt (a receipt's verifier rebuilds the program without optimisation)"
                );
                Err(1)
            } else if gpu {
                if seed.is_some() {
                    eprintln!(
                        "--seed is not supported with --gpu (the GPU cross-check has no Random capability)"
                    );
                    Err(1)
                } else if mc_estimator.is_some()
                    || mc_samples.is_some()
                    || mc_interval.is_some()
                    || mc_executed
                {
                    eprintln!(
                        "--mc-* flags are not supported with --gpu (the GPU cross-check has no Random capability)"
                    );
                    Err(1)
                } else if budget_steps.is_some()
                    || budget_consumed.is_some()
                    || budget_wall_seconds.is_some()
                {
                    eprintln!(
                        "--budget-* flags are not supported with --gpu (the GPU cross-check produces no budget block)"
                    );
                    Err(1)
                } else if cross_backend.is_some() {
                    eprintln!(
                        "--cross-backend is not supported with --gpu (the GPU cross-check is a separate secondary lane)"
                    );
                    Err(1)
                } else if !stdio_mode.is_native() {
                    eprintln!(
                        "Error: --stdio-mode {stdio_mode} is supported only by the C backend; --gpu uses the GPU lane"
                    );
                    Err(1)
                } else {
                    cmd_run_gpu(&file, emit_receipt.as_deref())
                }
            } else {
                cmd_run(
                    &file,
                    stdio_mode,
                    &args,
                    emit_receipt.as_deref(),
                    &invariant,
                    &metric,
                    units.as_deref(),
                    columns,
                    problem.as_deref(),
                    method.as_deref(),
                    negative_fixture,
                    seed,
                    mc_estimator.as_deref(),
                    mc_samples,
                    mc_interval.as_deref(),
                    mc_executed,
                    budget_steps,
                    budget_consumed,
                    budget_wall_seconds,
                    cross_backend.as_deref(),
                    release,
                    superopt || emit_cert.is_some(),
                    emit_cert.as_deref(),
                )
            }
        }
        Some(Commands::Bench {
            file,
            runs,
            warmup,
            superopt,
            json,
        }) => bench_cli::cmd_bench(&file, runs, warmup, superopt, json),
        Some(Commands::Repl) => cmd_repl(),
        Some(Commands::Lsp) => cmd_lsp(),
        Some(Commands::Mcp) => mcp::serve(&mcp_check_path),
        Some(Commands::Watch { path, target }) => cmd_watch(&path, &target),
        Some(Commands::Fmt { file, check, write }) => cmd_fmt(&file, check, write),
        Some(Commands::Pkg { command }) => pkg_cli::cmd_pkg(command),
        Some(Commands::Corpus { command }) => cmd_corpus(command),
        Some(Commands::Policy { command }) => cmd_policy(command),
        Some(Commands::Receipt { command }) => cmd_receipt(command),
        Some(Commands::Lint { file }) => cmd_lint(&file),
        Some(Commands::Doctor { json }) => doctor_cli::cmd_doctor(json),
        Some(Commands::Verify { file, json }) => verify_cli::cmd_verify(&file, json),
        Some(Commands::Tv { file, out, json }) => tv_cli::cmd_tv(&file, out.as_deref(), json),
        Some(Commands::BuildHash { file, runs, json }) => {
            build_hash_cli::cmd_build_hash(&file, runs, json)
        }
        Some(Commands::TvCheck {
            source,
            c,
            cert,
            json,
        }) => tv_cli::cmd_tv_check(&source, &c, &cert, json),
        Some(Commands::Mir { command }) => cmd_mir(command),
        Some(Commands::Bdf { command }) => cmd_bdf(command),
        Some(Commands::Bql { command }) => bql_cli::cmd_bql(command),
        Some(Commands::Test {
            directory,
            filter,
            verbose,
            no_fail_fast,
        }) => cmd_test(&directory, filter.as_deref(), verbose, no_fail_fast),
        Some(Commands::VerifyCert { file, shader }) => cmd_verify_cert(&file, shader.as_deref()),
        Some(Commands::Version) => {
            print_version();
            Ok(())
        }
        None => {
            if let Some(input) = cli.input {
                cmd_compile(
                    &input,
                    cli.output.as_deref(),
                    cli.opt_level,
                    cli.debug,
                    cli.target.as_deref(),
                    cli.entry.as_deref(),
                    &cli.shader_model,
                    cli.stdio_mode,
                    cli.superopt || cli.emit_cert.is_some() || cli.emit_gpu_cert.is_some(),
                    cli.emit_cert.as_deref(),
                    cli.emit_gpu_cert.as_deref(),
                    cli.subgroup_mode == "strict-bit-exact",
                    cli.native_cpu,
                    cli.strict_ownership,
                )
            } else {
                eprintln!("No input file specified. Use --help for usage information.");
                Err(1)
            }
        }
    }
}

fn print_version() {
    println!("BuildLang Compiler (buildc) {}", buildlang::VERSION);
    println!(
        "Language version: {}.{}.{}",
        buildlang::LANGUAGE_VERSION.0,
        buildlang::LANGUAGE_VERSION.1,
        buildlang::LANGUAGE_VERSION.2
    );
    println!("{}", buildlang::COPYRIGHT);
}

fn write_superopt_cert(
    cert: &buildlang::codegen::SuperoptCertificate,
    path: &Path,
) -> Result<(), i32> {
    let json = serde_json::to_string_pretty(cert).map_err(|e| {
        eprintln!("Failed to serialize superopt certificate: {}", e);
        1
    })?;
    if path.as_os_str() == "-" {
        println!("{}", json);
    } else {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    eprintln!("Failed to create directory for '{}': {}", path.display(), e);
                    1
                })?;
            }
        }
        std::fs::write(path, format!("{json}\n")).map_err(|e| {
            eprintln!(
                "Failed to write superopt certificate '{}': {}",
                path.display(),
                e
            );
            1
        })?;
    }
    Ok(())
}

fn write_gpu_tv_cert(cert: &buildlang::codegen::GpuTvCertificate, path: &Path) -> Result<(), i32> {
    let json = serde_json::to_string_pretty(cert).map_err(|e| {
        eprintln!("Failed to serialize GPU TV certificate: {}", e);
        1
    })?;
    if path.as_os_str() == "-" {
        println!("{}", json);
    } else {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    eprintln!("Failed to create directory for '{}': {}", path.display(), e);
                    1
                })?;
            }
        }
        std::fs::write(path, format!("{json}\n")).map_err(|e| {
            eprintln!(
                "Failed to write GPU TV certificate '{}': {}",
                path.display(),
                e
            );
            1
        })?;
    }
    Ok(())
}

fn cmd_verify_cert(file: &Path, shader: Option<&Path>) -> Result<(), i32> {
    let raw = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("Error reading certificate '{}': {}", file.display(), e);
        1
    })?;
    let val: serde_json::Value = serde_json::from_str(&raw).map_err(|e| {
        eprintln!("Invalid certificate JSON '{}': {}", file.display(), e);
        1
    })?;
    let schema = val.get("schema").and_then(|s| s.as_str()).unwrap_or("");
    if schema == prove_cli::FORMAL_PROOF_CERT_SCHEMA {
        let cert = prove_cli::verify_formal_proof_certificate(&raw).map_err(|e| {
            eprintln!("FORMAL_PROOF_CERT VERIFY FAILED: {}", e);
            1
        })?;
        println!(
            "OK: {} verified (verdict={}, files={}, proved_fns={}, invariants={}, sha256={})",
            cert.schema,
            cert.verdict,
            cert.scanned_files,
            cert.proved_functions,
            cert.synthesized_invariants.len(),
            cert.cert_sha256
        );
        return Ok(());
    }
    if schema == buildlang::codegen::GPU_TV_CERT_SCHEMA {
        let cert: buildlang::codegen::GpuTvCertificate =
            serde_json::from_str(&raw).map_err(|e| {
                eprintln!(
                    "Invalid GPU TV certificate JSON '{}': {}",
                    file.display(),
                    e
                );
                1
            })?;
        let shader_bytes = match shader {
            Some(p) => Some(std::fs::read(p).map_err(|e| {
                eprintln!("Error reading shader '{}': {}", p.display(), e);
                1
            })?),
            None => None,
        };
        buildlang::codegen::gpu_polyhedral::verify_gpu_tv_certificate(
            &cert,
            shader_bytes.as_deref(),
        )
        .map_err(|e| {
            eprintln!("GPU_TV_CERT VERIFY FAILED: {}", e);
            1
        })?;
        println!(
            "OK: {} verified (target={}, intrinsic={}, schedules={}, rewrites={}, sha256={})",
            cert.schema,
            cert.target,
            cert.subgroup_intrinsic,
            cert.polyhedral_schedules.len(),
            cert.superopt_cert.rewrites_applied,
            cert.cert_sha256
        );
        return Ok(());
    }
    let cert: buildlang::codegen::SuperoptCertificate =
        serde_json::from_str(&raw).map_err(|e| {
            eprintln!(
                "Invalid superopt certificate JSON '{}': {}",
                file.display(),
                e
            );
            1
        })?;
    buildlang::codegen::superopt::verify_certificate(&cert).map_err(|e| {
        eprintln!("SUPEROPT_CERT VERIFY FAILED: {}", e);
        1
    })?;
    println!(
        "OK: {} verified (target={}, rewrites={}, cost={}->{}, sha256={})",
        cert.schema,
        cert.target,
        cert.rewrites_applied,
        cert.total_cost_before,
        cert.total_cost_after,
        cert.cert_sha256
    );
    Ok(())
}

fn command_version(command: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(command)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let text = if output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr)
    } else {
        String::from_utf8_lossy(&output.stdout)
    };
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

fn print_gpu_probe() {
    println!("GPU path:");

    let spirv_val = find_spirv_val();
    match &spirv_val {
        Some(tool) => println!("  spirv-val    found    {} (Layer A emission gate)", tool),
        None => println!("  spirv-val    missing  install Vulkan SDK for the Layer A gate"),
    }

    let _ = &spirv_val;

    #[cfg(feature = "gpu")]
    {
        match crate::gpu::vulkan_host::probe_device() {
            Some(name) => println!("  gpu      ready    Vulkan compute device: {}", name),
            None => println!(
                "  gpu      absent   `gpu` feature built, but no Vulkan compute device enumerated"
            ),
        }
    }
    #[cfg(not(feature = "gpu"))]
    {
        // vulkaninfo presence is a cheap, dependency-free device signal.
        let vulkaninfo = command_version("vulkaninfo", &["--summary"])
            .or_else(|| command_version("vulkaninfo", &[]));
        match vulkaninfo {
            Some(_) => println!(
                "  gpu      off      Vulkan present, but device dispatch needs `--features gpu` (Layer B)"
            ),
            None => println!(
                "  gpu      off      device dispatch (Layer B) needs `--features gpu` + a Vulkan device"
            ),
        }
    }
}

fn print_substrate_evidence(corpus_root: Option<&Path>) {
    println!();
    println!("Substrate evidence:");
    for row in substrate_evidence_rows(corpus_root) {
        println!("{row}");
    }
}

/// How far each `--target` goes: the flag you type, the rank, and what the
/// backend emits. `buildc doctor` prints this table, the README lists the same
/// nine flags, and docs/art/backend-maturity.svg draws it. Tests hold all three
/// to this one array, so a re-ranked backend cannot leave a stale rank behind
/// on a surface nobody remembered to edit.
const BACKEND_MATURITY: [(&str, &str, &str); 9] = [
    ("c", "primary", "executable C99 path used by buildc run"),
    ("hlsl", "supported", "shader source output"),
    ("glsl", "supported", "shader source output"),
    (
        "rust",
        "experimental",
        "source output with semantic-corpus subset checks",
    ),
    (
        "llvm",
        "experimental",
        "LLVM IR; executable path depends on clang",
    ),
    (
        "wasm",
        "experimental",
        "WASM binary or WAT text; runs in a browser or Node with env.print_* imports",
    ),
    (
        "spirv",
        "experimental",
        "SPIR-V output; validate with spirv-val",
    ),
    (
        "x86-64",
        "experimental",
        "assembly/object output; linker integration is partial",
    ),
    (
        "arm64",
        "experimental",
        "assembly/object output; linker integration is partial",
    ),
];

#[derive(serde::Deserialize)]
struct SemanticCorpusManifest {
    schema: String,
    programs: Vec<SemanticCorpusProgram>,
}

#[derive(Clone, Debug, serde::Serialize)]
struct CheckReceiptSourceDigest {
    algorithm: &'static str,
    hex: String,
}

#[derive(Clone, Debug, serde::Serialize)]
struct CheckReceiptInputDigest {
    role: String,
    source: String,
    digest: CheckReceiptSourceDigest,
}

#[derive(Default)]
struct InputDigestLedger {
    records: BTreeMap<String, CheckReceiptInputDigest>,
    normalize_text: bool,
}

impl InputDigestLedger {
    fn text_normalized() -> Self {
        Self {
            records: BTreeMap::new(),
            normalize_text: true,
        }
    }

    fn record(&mut self, role: &str, path: &Path, bytes: &[u8]) {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let source = canonical.to_string_lossy().to_string();
        let hex = if self.normalize_text {
            source_text_digest_hex(bytes)
        } else {
            source_digest_hex(bytes)
        };
        self.records
            .entry(source.clone())
            .or_insert_with(|| CheckReceiptInputDigest {
                role: role.to_string(),
                source,
                digest: CheckReceiptSourceDigest {
                    algorithm: "sha256",
                    hex,
                },
            });
    }

    fn into_sorted_records(self) -> Vec<CheckReceiptInputDigest> {
        let mut records = self.records.into_values().collect::<Vec<_>>();
        records.sort_by(|left, right| {
            (left.role.as_str(), left.source.as_str())
                .cmp(&(right.role.as_str(), right.source.as_str()))
        });
        records
    }
}

#[derive(serde::Serialize)]
struct CheckReceipt {
    schema: &'static str,
    compiler: &'static str,
    compiler_version: &'static str,
    language_version: String,
    source: String,
    source_digest: CheckReceiptSourceDigest,
    input_graph_digest: CheckReceiptSourceDigest,
    input_digests: Vec<CheckReceiptInputDigest>,
    status: &'static str,
    items: usize,
    tokens: usize,
    declared_effects: BTreeMap<String, Vec<String>>,
    observed_capabilities: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    propagated_effects: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    diagnostics: Vec<CheckReceiptDiagnostic>,
    /// Every `#[measured]` constant: value as written, unit, source and
    /// uncertainty. Omitted when there are none, so receipts of programs
    /// without measured constants are byte-identical to before.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    measured_constants: Vec<buildlang::types::measured::MeasuredConstant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy: Option<CheckReceiptPolicy>,
}

#[derive(serde::Serialize)]
struct CheckReceiptDiagnostic {
    stage: &'static str,
    kind: String,
    message: String,
    /// The file the diagnostic is in, when the check ran over a package
    /// directory. Omitted for a single-file check, where `source` names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    /// 1-based line of the diagnostic's start, when the stage resolved it.
    /// Omitted (not `null`) when absent, so a v1 consumer that never read the
    /// field keeps parsing unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
    /// 1-based column of the diagnostic's start. Omitted when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    col: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    help: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
struct CheckPolicyProfile {
    schema: String,
    #[serde(default)]
    allowed_effects: Vec<String>,
    #[serde(default)]
    denied_effects: Vec<String>,
    #[serde(default)]
    direct_effect_allowlist: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    direct_capability_source_allowlist: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    propagated_effect_allowlist: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    propagated_effect_source_allowlist: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    require_source_digest: bool,
    #[serde(default)]
    require_input_graph_digest: bool,
    #[serde(default)]
    require_effect_allowlist: bool,
    #[serde(default)]
    require_provenance_allowlists: bool,
    #[serde(default)]
    require_source_allowlists: bool,
    #[serde(default)]
    require_allowlist_coverage: bool,
}

#[derive(Clone, Debug)]
struct LoadedCheckPolicy {
    source: String,
    source_digest: CheckReceiptSourceDigest,
    builtin_profile: Option<String>,
    builtin_profile_digest: Option<CheckReceiptSourceDigest>,
    profile: CheckPolicyProfile,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct CheckPolicyEvidence {
    function: String,
    effect: String,
    surface: &'static str,
    source: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
struct CheckPolicyViolation {
    kind: &'static str,
    effect: String,
    function: String,
    surface: &'static str,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    source: String,
    message: String,
}

impl Ord for CheckPolicyViolation {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (
            self.function.as_str(),
            self.effect.as_str(),
            self.surface,
            self.source.as_str(),
            self.kind,
            self.message.as_str(),
        )
            .cmp(&(
                other.function.as_str(),
                other.effect.as_str(),
                other.surface,
                other.source.as_str(),
                other.kind,
                other.message.as_str(),
            ))
    }
}

impl PartialOrd for CheckPolicyViolation {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug)]
struct CheckPolicyDecision {
    schema: String,
    source: String,
    source_digest: CheckReceiptSourceDigest,
    builtin_profile: Option<String>,
    builtin_profile_digest: Option<CheckReceiptSourceDigest>,
    violations: Vec<CheckPolicyViolation>,
}

#[derive(serde::Serialize)]
struct CheckReceiptPolicy {
    schema: String,
    source: String,
    source_digest: CheckReceiptSourceDigest,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile_digest: Option<CheckReceiptSourceDigest>,
    status: &'static str,
    violations: Vec<CheckPolicyViolation>,
}

#[derive(serde::Serialize)]
struct ReceiptVerificationReport {
    schema: &'static str,
    receipt: String,
    source: String,
    status: &'static str,
    checks: Vec<ReceiptVerificationCheck>,
}

#[derive(serde::Serialize)]
struct ReceiptVerificationCheck {
    name: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

/// A parse diagnostic with its source location resolved once, at check time,
/// while the `SourceFile` is still live. `CheckOutcome` outlives that borrow,
/// so a raw `ParseError` (which only carries a byte `Span`) could not be
/// turned into `line:col` later. Resolving here lets both the human renderer
/// and the receipt report a location, matching the `error[path:line:col]`
/// shape that `build`/`run` already print via `report_parse_errors`.
struct ParseDiagnostic {
    /// The kind message alone (`ParseError::message`), with no path, location,
    /// help, or notes folded in. Help and notes ride their own fields so the
    /// receipt entry matches the shape of a type diagnostic.
    message: String,
    /// The file the error is in, when the check ran over a package directory
    /// (`line` is then a line of that file). `None` for a single-file check.
    file: Option<String>,
    /// 1-based line of the error's start.
    line: usize,
    /// 1-based column of the error's start.
    col: usize,
    /// The full source line, kept for the caret underline. `None` when the
    /// span points past the last line (recovered EOF errors).
    snippet: Option<String>,
    /// Caret length under the start column (at least 1), clamped to the
    /// snippet at render time.
    underline: usize,
    help: Option<String>,
    notes: Vec<String>,
}

struct CheckOutcome {
    source: String,
    compiler_version: &'static str,
    language_version: String,
    source_digest: CheckReceiptSourceDigest,
    input_graph_digest: CheckReceiptSourceDigest,
    input_digests: Vec<CheckReceiptInputDigest>,
    items: usize,
    tokens: usize,
    parse_errors: Vec<ParseDiagnostic>,
    type_errors: Vec<TypeErrorWithSpan>,
    /// 1-based `(line, col)` for each `type_errors` entry, resolved while the
    /// `SourceFile` was live (a type error carries only a byte `Span`, and
    /// `CheckOutcome` outlives that borrow). Index-aligned with `type_errors`;
    /// `None` where the error's span is a synthetic-node dummy (no location).
    type_error_locations: Vec<Option<(usize, usize)>>,
    /// For a package check: the file each `type_errors` entry is in, with
    /// `type_error_locations` holding a line of that file. Empty for a
    /// single-file check.
    type_error_files: Vec<Option<String>>,
    function_summaries: Vec<FunctionEffectSummary>,
    /// Structured form of every parse and type error, parse errors first, in
    /// the same order as `parse_errors` then `type_errors`. Carries the stable
    /// code and every help line; `--error-format=json` prints these.
    diagnostics: Vec<Diagnostic>,
    /// The `#[measured]` constants of the root file, for the check receipt.
    measured_constants: Vec<buildlang::types::measured::MeasuredConstant>,
    /// Lowered MIR module for compile-time formal verification audits.
    mir_module: Option<buildlang::codegen::MirModule>,
}

/// Optional compile-time MIR formal verification flags passed to `buildc check`.
struct CheckMirAuditFlags {
    sovereign_audit: bool,
    sovereign_manifest_json: bool,
    deny_effect: Option<String>,
    effect_manifest_json: bool,
    max_stack_bytes: Option<u64>,
    wcet_manifest_json: bool,
    constant_time: bool,
    ct_manifest_json: bool,
    strict_determinism: bool,
    det_manifest_json: bool,
    no_ub_arith: bool,
    arith_manifest_json: bool,
    strict_ownership: bool,
    ownership_manifest_json: bool,
}

#[derive(serde::Deserialize)]
struct SemanticCorpusProgram {
    id: String,
    path: String,
    #[serde(default)]
    surfaces: Vec<String>,
    expected_stdout: String,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
struct CorpusExecutionReceipt {
    receipt_id: String,
    created_at: String,
    compiler: String,
    backend: String,
    evidence_class: String,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    execution_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verification_command: Option<String>,
    result: CorpusExecutionResult,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    declared_effects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    observed_capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capability_gate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capability_gate_test: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    manifest_execution_test: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    receipt_consistency_test: Option<String>,
    #[serde(default)]
    validator_chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
    programs: Vec<CorpusExecutionProgram>,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
struct CorpusExecutionResult {
    passed: usize,
    failed: usize,
    ignored: usize,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
struct CorpusExecutionProgram {
    id: String,
    path: String,
    expected_stdout: String,
}

const C_RECEIPT_COMMAND: &str = "buildc run <semantic-corpus-program> --stdio-mode portable-lf";
const C_RECEIPT_VERIFICATION_COMMAND: &str =
    "buildc corpus verify --write; per-program command: buildc run <program> --stdio-mode portable-lf";
const RUST_RECEIPT_COMMAND: &str = "buildc corpus refresh-rust-receipt --root <semantic-corpus>";

#[derive(serde::Deserialize)]
struct SubstrateReceipt {
    schema: String,
    receipt_id: String,
    created_at: String,
    compiler: String,
    language: String,
    source_set: SubstrateSourceSet,
    semantic_surface: SubstrateSemanticSurface,
    execution_surface: BTreeMap<String, SubstrateExecutionTarget>,
    memory_surface: SubstrateMemorySurface,
    representation_surface: SubstrateRepresentationSurface,
    module_surface: SubstrateModuleSurface,
    symbol_surface: SubstrateSymbolSurface,
    lsp_surface: SubstrateLspSurface,
    evidence_surface: SubstrateEvidenceSurface,
}

#[derive(serde::Deserialize)]
struct SubstrateSourceSet {
    kind: String,
    manifest: String,
    program_count: usize,
}

#[derive(serde::Deserialize)]
struct SubstrateSemanticSurface {
    check_receipt_schema: String,
    requires_source_digest: bool,
    requires_input_graph_digest: bool,
    #[serde(default)]
    effect_surfaces: Vec<String>,
}

#[derive(serde::Deserialize)]
struct SubstrateExecutionTarget {
    target: String,
    maturity: String,
    evidence_class: String,
    #[serde(default)]
    receipt: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    unsupported_mir_policy: Option<String>,
}

#[derive(serde::Deserialize)]
struct SubstrateMemorySurface {
    ownership_model: String,
    #[serde(default)]
    verified_surfaces: Vec<String>,
    #[serde(default)]
    known_gaps: Vec<String>,
    memory_receipt: String,
}

#[derive(serde::Deserialize)]
struct SubstrateRepresentationSurface {
    ir: String,
    fallback_policy: String,
    backend_maturity_descriptor: String,
    representation_receipt: String,
}

#[derive(serde::Deserialize)]
struct SubstrateModuleSurface {
    resolver: String,
    digest_anchor: String,
    module_receipt: String,
    #[serde(default)]
    known_gaps: Vec<String>,
}

#[derive(serde::Deserialize)]
struct SubstrateSymbolSurface {
    source: String,
    representation: String,
    effect_anchor: String,
    symbol_receipt: String,
    #[serde(default)]
    known_gaps: Vec<String>,
}

#[derive(serde::Deserialize)]
struct SubstrateLspSurface {
    protocol: String,
    dispatch: String,
    request_parser: String,
    lsp_receipt: String,
    #[serde(default)]
    known_gaps: Vec<String>,
}

#[derive(serde::Deserialize)]
struct SubstrateEvidenceSurface {
    #[serde(default)]
    commands: Vec<String>,
}

struct BuiltinPolicyTemplate {
    name: &'static str,
    summary: &'static str,
}

const BUILTIN_POLICY_TEMPLATES: &[BuiltinPolicyTemplate] = &[
    BuiltinPolicyTemplate {
        name: "pure",
        summary: "deny all built-in ambient capability effects",
    },
    BuiltinPolicyTemplate {
        name: "console-only",
        summary: "allow Console only; deny other ambient capability effects",
    },
    BuiltinPolicyTemplate {
        name: "offline",
        summary: "allow local file/env/clock/console work; deny network/process/FFI/GPU",
    },
    BuiltinPolicyTemplate {
        name: "ci-review",
        summary: "require digests and deny Network, Process, Foreign, and Gpu",
    },
    BuiltinPolicyTemplate {
        name: "strict-accountability",
        summary: "require digests, exact allowlists, and deny Network/Process/FFI/GPU",
    },
];

fn builtin_policy_profile(name: &str) -> Option<serde_json::Value> {
    match name {
        "pure" => Some(serde_json::json!({
            "schema": "buildlang-check-policy/v1",
            "denied_effects": [
                "FileSystem",
                "Network",
                "Process",
                "Environment",
                "Clock",
                "Console",
                "Foreign",
                "Gpu"
            ],
            "require_source_digest": true,
            "require_input_graph_digest": true
        })),
        "console-only" => Some(serde_json::json!({
            "schema": "buildlang-check-policy/v1",
            "allowed_effects": ["Console"],
            "denied_effects": [
                "FileSystem",
                "Network",
                "Process",
                "Environment",
                "Clock",
                "Foreign",
                "Gpu"
            ],
            "require_source_digest": true,
            "require_input_graph_digest": true
        })),
        "offline" => Some(serde_json::json!({
            "schema": "buildlang-check-policy/v1",
            "allowed_effects": [
                "FileSystem",
                "Environment",
                "Clock",
                "Console"
            ],
            "denied_effects": [
                "Network",
                "Process",
                "Foreign",
                "Gpu"
            ],
            "require_source_digest": true,
            "require_input_graph_digest": true
        })),
        "ci-review" => Some(serde_json::json!({
            "schema": "buildlang-check-policy/v1",
            "denied_effects": [
                "Network",
                "Process",
                "Foreign",
                "Gpu"
            ],
            "require_source_digest": true,
            "require_input_graph_digest": true
        })),
        "strict-accountability" => Some(serde_json::json!({
            "schema": "buildlang-check-policy/v1",
            "denied_effects": [
                "Network",
                "Process",
                "Foreign",
                "Gpu"
            ],
            "require_source_digest": true,
            "require_input_graph_digest": true,
            "require_effect_allowlist": true,
            "require_provenance_allowlists": true,
            "require_source_allowlists": true,
            "require_allowlist_coverage": true
        })),
        _ => None,
    }
}

fn builtin_policy_names() -> String {
    BUILTIN_POLICY_TEMPLATES
        .iter()
        .map(|template| template.name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn builtin_policy_json(name: &str) -> Option<String> {
    let profile = builtin_policy_profile(name)?;
    let mut json = serde_json::to_string_pretty(&profile).expect("built-in policy profile is JSON");
    json.push('\n');
    Some(json)
}

fn builtin_policy_digest(name: &str) -> Option<CheckReceiptSourceDigest> {
    let json = builtin_policy_json(name)?;
    Some(CheckReceiptSourceDigest {
        algorithm: "sha256",
        hex: source_digest_hex(json.as_bytes()),
    })
}

fn normalize_digest_pin(pin: &str) -> &str {
    pin.strip_prefix("sha256:")
        .or_else(|| pin.strip_prefix("SHA256:"))
        .unwrap_or(pin)
}

fn builtin_policy_catalog_json() -> String {
    let profiles = BUILTIN_POLICY_TEMPLATES
        .iter()
        .map(|template| {
            let digest =
                builtin_policy_digest(template.name).expect("built-in policy has a digest");
            serde_json::json!({
                "name": template.name,
                "summary": template.summary,
                "policy_schema": "buildlang-check-policy/v1",
                "digest": digest
            })
        })
        .collect::<Vec<_>>();
    let mut json = serde_json::to_string_pretty(&serde_json::json!({
        "schema": "buildlang-policy-catalog/v1",
        "profiles": profiles
    }))
    .expect("built-in policy catalog is JSON");
    json.push('\n');
    json
}

fn receipt_effect_sources_by_effect(
    receipt: &serde_json::Value,
    field: &'static str,
) -> Result<BTreeMap<String, BTreeMap<String, Vec<String>>>, i32> {
    let functions = receipt
        .get(field)
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            eprintln!("Error: receipt is missing object field `{field}`");
            1
        })?;
    let mut effects = BTreeMap::<String, BTreeMap<String, Vec<String>>>::new();
    for (function, effect_value) in functions {
        let effect_map = effect_value.as_object().ok_or_else(|| {
            eprintln!("Error: receipt field `{field}.{function}` must be an object");
            1
        })?;
        for (effect, sources_value) in effect_map {
            let sources = sources_value.as_array().ok_or_else(|| {
                eprintln!("Error: receipt field `{field}.{function}.{effect}` must be an array");
                1
            })?;
            let mut sorted_sources = BTreeSet::new();
            for source in sources {
                let source = source.as_str().ok_or_else(|| {
                    eprintln!(
                        "Error: receipt field `{field}.{function}.{effect}` must contain only strings"
                    );
                    1
                })?;
                sorted_sources.insert(source.to_string());
            }
            if !sorted_sources.is_empty() {
                effects
                    .entry(effect.clone())
                    .or_default()
                    .insert(function.clone(), sorted_sources.into_iter().collect());
            }
        }
    }
    Ok(effects)
}

fn receipt_declared_effects(receipt: &serde_json::Value) -> Result<BTreeSet<String>, i32> {
    let functions = receipt
        .get("declared_effects")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            eprintln!("Error: receipt is missing object field `declared_effects`");
            1
        })?;
    let mut effects = BTreeSet::new();
    for (function, effect_value) in functions {
        let declared = effect_value.as_array().ok_or_else(|| {
            eprintln!("Error: receipt field `declared_effects.{function}` must be an array");
            1
        })?;
        for effect in declared {
            let effect = effect.as_str().ok_or_else(|| {
                eprintln!(
                    "Error: receipt field `declared_effects.{function}` must contain only strings"
                );
                1
            })?;
            effects.insert(effect.to_string());
        }
    }
    Ok(effects)
}

fn effect_function_allowlist(
    sources_by_effect: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
) -> BTreeMap<String, Vec<String>> {
    sources_by_effect
        .iter()
        .map(|(effect, functions)| {
            (
                effect.clone(),
                functions.keys().cloned().collect::<Vec<String>>(),
            )
        })
        .collect()
}

fn scaffold_policy_from_receipt(receipt: &serde_json::Value) -> Result<CheckPolicyProfile, i32> {
    let schema = receipt_field_str(receipt, "/schema", "schema")?;
    if schema != "buildlang-check-receipt/v1" {
        eprintln!("Error: unsupported check receipt schema `{}`", schema);
        return Err(1);
    }

    let direct_sources = receipt_effect_sources_by_effect(receipt, "observed_capabilities")?;
    let propagated_sources = receipt_effect_sources_by_effect(receipt, "propagated_effects")?;
    let mut allowed_effects = receipt_declared_effects(receipt)?;
    allowed_effects.extend(direct_sources.keys().cloned());
    allowed_effects.extend(propagated_sources.keys().cloned());

    Ok(CheckPolicyProfile {
        schema: "buildlang-check-policy/v1".to_string(),
        allowed_effects: allowed_effects.into_iter().collect(),
        denied_effects: Vec::new(),
        direct_effect_allowlist: effect_function_allowlist(&direct_sources),
        direct_capability_source_allowlist: direct_sources,
        propagated_effect_allowlist: effect_function_allowlist(&propagated_sources),
        propagated_effect_source_allowlist: propagated_sources,
        require_source_digest: true,
        require_input_graph_digest: true,
        require_effect_allowlist: true,
        require_provenance_allowlists: true,
        require_source_allowlists: true,
        require_allowlist_coverage: true,
    })
}

fn write_policy_json(output: Option<&Path>, profile: &CheckPolicyProfile) -> Result<(), i32> {
    if let Some(path) = output {
        write_json(path, profile)
    } else {
        let json = serde_json::to_string_pretty(profile).map_err(|err| {
            eprintln!("Error serializing scaffolded policy: {}", err);
            1
        })?;
        println!("{json}");
        Ok(())
    }
}

fn cmd_policy(command: PolicyCommands) -> Result<(), i32> {
    match command {
        PolicyCommands::List { json } => {
            if json {
                print!("{}", builtin_policy_catalog_json());
            } else {
                println!("Built-in check policy profiles:");
                for template in BUILTIN_POLICY_TEMPLATES {
                    println!("  {:<14} {}", template.name, template.summary);
                }
            }
            Ok(())
        }
        PolicyCommands::Print { name, output } => {
            let json = builtin_policy_json(&name).ok_or_else(|| {
                eprintln!(
                    "Unknown built-in policy profile '{}'. Available: {}",
                    name,
                    builtin_policy_names()
                );
                1
            })?;
            if let Some(path) = output {
                std::fs::write(&path, json).map_err(|err| {
                    eprintln!("Error writing policy profile '{}': {}", path.display(), err);
                    1
                })?;
            } else {
                print!("{json}");
            }
            Ok(())
        }
        PolicyCommands::Scaffold { receipt, output } => {
            let receipt: serde_json::Value = read_json(&receipt)?;
            let profile = scaffold_policy_from_receipt(&receipt)?;
            write_policy_json(output.as_deref(), &profile)
        }
    }
}

fn receipt_field_str<'a>(
    receipt: &'a serde_json::Value,
    pointer: &str,
    label: &str,
) -> Result<&'a str, i32> {
    receipt
        .pointer(pointer)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            eprintln!("Error: receipt is missing string field `{}`", label);
            1
        })
}

fn receipt_digest_hex<'a>(
    receipt: &'a serde_json::Value,
    pointer: &str,
    label: &str,
) -> Result<&'a str, i32> {
    let algorithm = receipt_field_str(receipt, &format!("{pointer}/algorithm"), label)?;
    if algorithm != "sha256" {
        eprintln!(
            "Error: receipt field `{}` uses unsupported digest algorithm `{}`",
            label, algorithm
        );
        return Err(1);
    }
    let hex = receipt_field_str(receipt, &format!("{pointer}/hex"), label)?;
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        eprintln!(
            "Error: receipt field `{}` is not a sha256 hex digest",
            label
        );
        return Err(1);
    }
    Ok(hex)
}

fn verify_receipt_digest(
    receipt: &serde_json::Value,
    pointer: &str,
    label: &str,
    actual: &CheckReceiptSourceDigest,
) -> Result<(), i32> {
    let expected_hex = receipt_digest_hex(receipt, pointer, label)?;
    if actual.algorithm != "sha256" || !actual.hex.eq_ignore_ascii_case(expected_hex) {
        eprintln!(
            "Error: {} mismatch: expected sha256:{}, actual sha256:{}",
            label, expected_hex, actual.hex
        );
        return Err(1);
    }
    Ok(())
}

fn current_policy_source_digest(policy_source: &str) -> Result<CheckReceiptSourceDigest, i32> {
    if let Some(profile) = policy_source.strip_prefix("builtin:") {
        return builtin_policy_digest(profile).ok_or_else(|| {
            eprintln!("Error: unknown built-in policy profile `{}`", profile);
            1
        });
    }

    let path = Path::new(policy_source);
    let bytes = std::fs::read(path).map_err(|err| {
        eprintln!("Error reading policy '{}': {}", path.display(), err);
        1
    })?;
    Ok(CheckReceiptSourceDigest {
        algorithm: "sha256",
        hex: source_digest_hex(&bytes),
    })
}

fn cmd_receipt(command: ReceiptCommands) -> Result<(), i32> {
    match command {
        ReceiptCommands::Verify {
            receipt,
            source,
            expect_profile,
            expect_policy_digest,
            json,
            self_test,
        } => {
            if self_test {
                cmd_receipt_verify_self_test(&receipt)
            } else {
                cmd_receipt_verify(
                    &receipt,
                    source.as_deref(),
                    expect_profile.as_deref(),
                    expect_policy_digest.as_deref(),
                    json,
                )
            }
        }
        ReceiptCommands::Export {
            receipt,
            output,
            claim_id,
            claim_sha256,
            claim_expects_failure,
        } => cmd_receipt_export(
            &receipt,
            &output,
            &claim_id,
            &claim_sha256,
            claim_expects_failure,
        ),
        ReceiptCommands::Chain { command } => match command {
            ChainCommands::Build { receipts, output } => {
                cmd_receipt_chain_build(&receipts, &output)
            }
            ChainCommands::Verify { manifest } => cmd_receipt_chain_verify(&manifest),
        },
        ReceiptCommands::Corpus { manifest } => cmd_receipt_corpus(&manifest),
    }
}

/// `receipt verify --self-test`: prove the verifier can FAIL. Take a valid
/// scientific-runtime receipt, tamper each of several sealed fields, and assert
/// that each tamper is rejected by the real `receipt verify` path with its
/// expected `failure_class`. A verifier that cannot distinguish these tampers
/// would report a class it did not actually derive, so this closes the same
/// can-it-FAIL gap on the verifier that the negative-fixture kernels close on
/// the invariants. All tamper cases are rejected before any program re-run, so
/// this needs no toolchain.
fn cmd_receipt_verify_self_test(receipt_path: &Path) -> Result<(), i32> {
    let receipt: serde_json::Value = read_json(receipt_path).map_err(|code| {
        eprintln!("Error: could not read receipt for self-test");
        code
    })?;
    let cases = build_self_test_cases(&receipt).map_err(|err| {
        eprintln!("Error: {err}");
        1
    })?;

    let exe = std::env::current_exe().map_err(|err| {
        eprintln!("Error: cannot locate the buildc binary for self-test: {err}");
        1
    })?;
    let tmp_dir = std::env::temp_dir().join(format!("buildc_selftest_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).map_err(|err| {
        eprintln!("Error: cannot create self-test scratch dir: {err}");
        1
    })?;

    let total = cases.len();
    let mut failures = 0usize;
    for (i, case) in cases.iter().enumerate() {
        let path = tmp_dir.join(format!("case_{i}.json"));
        let bytes = serde_json::to_vec_pretty(&case.tampered).expect("serialize tamper case");
        if std::fs::write(&path, &bytes).is_err() {
            eprintln!("  FAIL {} (could not write case file)", case.label);
            failures += 1;
            continue;
        }
        let output = match std::process::Command::new(&exe)
            .args(["receipt", "verify"])
            .arg(&path)
            .arg("--json")
            .output()
        {
            Ok(output) => output,
            Err(err) => {
                eprintln!(
                    "  FAIL {} (verify subprocess failed to run: {err})",
                    case.label
                );
                failures += 1;
                continue;
            }
        };
        // A tamper MUST be rejected (non-zero exit) with the expected class.
        let rejected = !output.status.success();
        let actual_class = serde_json::from_slice::<serde_json::Value>(&output.stdout)
            .ok()
            .and_then(|value| {
                value
                    .get("failure_class")
                    .and_then(|c| c.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "(none)".to_string());
        if rejected && actual_class == case.expected_class {
            println!("  ok   {} => {}", case.label, actual_class);
        } else {
            eprintln!(
                "  FAIL {} => expected {} (rejected), got {} (rejected={})",
                case.label, case.expected_class, actual_class, rejected
            );
            failures += 1;
        }
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);

    if failures == 0 {
        println!("self-test: {total}/{total} tampers rejected with the expected failure_class");
        Ok(())
    } else {
        eprintln!(
            "self-test: {}/{} tampers did NOT produce the expected failure_class",
            failures, total
        );
        Err(1)
    }
}

/// Report a stable chain `failure_class` on stderr and return the exit code, so
/// tests and CI can pin the specific break instead of accepting "chain failed".
fn chain_failure(code: &str, exit: i32) -> i32 {
    eprintln!("failure_class: {code}");
    exit
}

/// `receipt chain build`: assemble an ordered chain manifest over member
/// scientific-runtime receipts. Each member's seal is pinned into the chain and
/// the chain seal binds their order and membership.
fn cmd_receipt_chain_build(receipts: &[PathBuf], output: &Path) -> Result<(), i32> {
    if receipts.len() < 2 {
        eprintln!("Error: a receipt chain needs at least two member receipts");
        return Err(1);
    }
    let mut members: Vec<(String, String, String)> = Vec::new();
    for path in receipts {
        let receipt: serde_json::Value = read_json(path).map_err(|code| {
            eprintln!("Error: could not read receipt '{}'", path.display());
            code
        })?;
        let schema = receipt.get("schema").and_then(|v| v.as_str()).unwrap_or("");
        // Allowlist widened for model boundary receipts (design section 6):
        // a model receipt can be a chain member beside scientific-runtime
        // receipts, demonstrating propose (model) / dispose (oracle) as a
        // single chained bundle. `source` extraction below needs no change:
        // both schemas carry a top-level `source` label. Chain VERIFY needs
        // zero changes beyond this: pinned seals and subprocess
        // re-verification (`buildc receipt verify <member>`) already compose
        // through the schema-agnostic dispatch this widening exercises.
        if !is_scientific_runtime_schema(&schema)
            && schema != MODEL_RECEIPT_SCHEMA
            && schema != TOOL_RECEIPT_SCHEMA
        {
            eprintln!(
                "Error: '{}' is not a chainable receipt (schema `{}`; expected `{}`, `{}`, or `{}`)",
                path.display(),
                schema,
                SCIENTIFIC_RUNTIME_SCHEMA,
                MODEL_RECEIPT_SCHEMA,
                TOOL_RECEIPT_SCHEMA
            );
            return Err(1);
        }
        let seal = receipt
            .pointer("/seal/hex")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if seal.is_empty() {
            eprintln!("Error: receipt '{}' has no seal", path.display());
            return Err(1);
        }
        let source = receipt.get("source").and_then(|v| v.as_str()).unwrap_or("");
        members.push((
            path.to_string_lossy().to_string(),
            source.to_string(),
            seal.to_string(),
        ));
    }

    let manifest = build_receipt_chain(&members);
    let text = serde_json::to_string_pretty(&manifest).map_err(|err| {
        eprintln!("Error serializing chain manifest: {err}");
        1
    })?;
    if output == Path::new("-") {
        println!("{text}");
    } else {
        let tmp = output.with_extension("tmp");
        std::fs::write(&tmp, format!("{text}\n")).map_err(|err| {
            eprintln!("Error writing chain manifest '{}': {err}", tmp.display());
            let _ = std::fs::remove_file(&tmp);
            1
        })?;
        std::fs::rename(&tmp, output).map_err(|err| {
            eprintln!(
                "Error finalizing chain manifest '{}': {err}",
                output.display()
            );
            1
        })?;
    }
    Ok(())
}

/// `receipt chain verify`: re-check the chain seal (order and membership), pin
/// each member to its recorded seal, and re-verify each member receipt through
/// the real `receipt verify` path. Any break in the ordered bundle fails with a
/// stable chain `failure_class`.
fn cmd_receipt_chain_verify(manifest_path: &Path) -> Result<(), i32> {
    let manifest: ReceiptChainManifest =
        read_json(manifest_path).map_err(|_| chain_failure("CHAIN_MALFORMED", 1))?;
    if manifest.schema != RECEIPT_CHAIN_SCHEMA {
        eprintln!("Error: unsupported chain schema `{}`", manifest.schema);
        return Err(chain_failure("CHAIN_SCHEMA_UNSUPPORTED", 1));
    }
    if manifest.links.len() < 2 {
        eprintln!("Error: a receipt chain needs at least two links");
        return Err(chain_failure("CHAIN_MALFORMED", 1));
    }

    // 1. Chain integrity: the chain seal must bind the exact ordered member seals.
    let recomputed = receipt_chain_seal_hex(&manifest.links);
    if !recomputed.eq_ignore_ascii_case(&manifest.chain_seal.hex) {
        eprintln!(
            "Error: chain seal mismatch: manifest {}, recomputed {}",
            manifest.chain_seal.hex, recomputed
        );
        return Err(chain_failure("CHAIN_SEAL_MISMATCH", 1));
    }

    // 2. Each member: pinned seal, then full re-verification of the receipt.
    let exe = std::env::current_exe().map_err(|err| {
        eprintln!("Error: cannot locate the buildc binary: {err}");
        1
    })?;
    for link in &manifest.links {
        let receipt_path = Path::new(&link.receipt);
        let receipt: serde_json::Value = match read_json(receipt_path) {
            Ok(value) => value,
            Err(_) => {
                eprintln!(
                    "Error: chain member '{}' is missing or unreadable",
                    link.receipt
                );
                return Err(chain_failure("CHAIN_LINK_MISSING", 1));
            }
        };
        let seal = receipt
            .pointer("/seal/hex")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !seal.eq_ignore_ascii_case(&link.receipt_seal) {
            eprintln!(
                "Error: chain member '{}' seal {} does not match its pinned seal {}",
                link.receipt, seal, link.receipt_seal
            );
            return Err(chain_failure("CHAIN_LINK_TAMPERED", 1));
        }
        let output = match std::process::Command::new(&exe)
            .args(["receipt", "verify"])
            .arg(receipt_path)
            .output()
        {
            Ok(output) => output,
            Err(err) => {
                eprintln!(
                    "Error: could not re-verify chain member '{}': {err}",
                    link.receipt
                );
                return Err(chain_failure("CHAIN_LINK_UNVERIFIED", 1));
            }
        };
        if !output.status.success() {
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
            eprintln!("Error: chain member '{}' did not re-verify", link.receipt);
            return Err(chain_failure(
                "CHAIN_LINK_UNVERIFIED",
                output.status.code().unwrap_or(1),
            ));
        }
    }

    println!(
        "chain verified: {} members, sealed in order and each receipt re-verified",
        manifest.links.len()
    );
    Ok(())
}

/// `receipt corpus`: emit and re-verify every declared example kernel and assert
/// each classifies exactly as the manifest declares. This is the runnable
/// accountability gate for the whole example suite: a kernel whose verdict
/// silently changes, or a receipt that stops re-deriving, fails the corpus.
fn cmd_receipt_corpus(manifest_path: &Path) -> Result<(), i32> {
    let manifest: ScientificCorpusManifest = read_json(manifest_path).map_err(|code| {
        eprintln!(
            "Error: could not read corpus manifest '{}'",
            manifest_path.display()
        );
        code
    })?;
    if manifest.schema != RECEIPT_CORPUS_SCHEMA {
        eprintln!("Error: unsupported corpus schema `{}`", manifest.schema);
        return Err(1);
    }
    if manifest.members.is_empty() {
        eprintln!("Error: corpus manifest has no members");
        return Err(1);
    }

    let exe = std::env::current_exe().map_err(|err| {
        eprintln!("Error: cannot locate the buildc binary: {err}");
        1
    })?;
    let tmp_dir = std::env::temp_dir().join(format!("buildc_corpus_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).map_err(|err| {
        eprintln!("Error: cannot create corpus scratch dir: {err}");
        1
    })?;

    let total = manifest.members.len();
    let mut failures = 0usize;
    for (i, member) in manifest.members.iter().enumerate() {
        let receipt = tmp_dir.join(format!("member_{i}.json"));

        // Emit the member's receipt under its declared invariant and flags.
        let mut emit = std::process::Command::new(&exe);
        emit.arg("run")
            .arg(&member.source)
            .args(["--emit-receipt"])
            .arg(&receipt)
            .args(["--invariant", &member.invariant]);
        if member.columns > 1 {
            emit.args(["--columns", &member.columns.to_string()]);
        }
        if member.negative_fixture {
            emit.arg("--negative-fixture");
        }
        if let Some(seed) = member.seed {
            emit.args(["--seed", &seed.to_string()]);
        }
        if let Some(estimator) = &member.mc_estimator {
            emit.args(["--mc-estimator", estimator]);
        }
        if let Some(samples) = member.mc_samples {
            emit.args(["--mc-samples", &samples.to_string()]);
        }
        if let Some(interval) = &member.mc_interval {
            emit.args(["--mc-interval", interval]);
        }
        if member.mc_executed {
            emit.arg("--mc-executed");
        }
        if let Some(steps) = member.budget_steps {
            emit.args(["--budget-steps", &steps.to_string()]);
        }
        if let Some(consumed) = member.budget_consumed {
            emit.args(["--budget-consumed", &consumed.to_string()]);
        }
        if let Some(target) = &member.cross_backend {
            emit.args(["--cross-backend", target]);
        }
        let emit_out = match emit.output() {
            Ok(out) => out,
            Err(err) => {
                eprintln!("  FAIL {} (emit failed to run: {err})", member.source);
                failures += 1;
                continue;
            }
        };
        if !emit_out.status.success() {
            eprintln!(
                "  FAIL {} (emit failed)\n{}",
                member.source,
                String::from_utf8_lossy(&emit_out.stderr)
            );
            failures += 1;
            continue;
        }

        // The emitted receipt must classify exactly as declared.
        let status = std::fs::read(&receipt)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|value| {
                value
                    .get("receipt_status")
                    .and_then(|s| s.as_str())
                    .map(str::to_string)
            });
        let status = match status {
            Some(status) => status,
            None => {
                eprintln!(
                    "  FAIL {} (could not read emitted receipt_status)",
                    member.source
                );
                failures += 1;
                continue;
            }
        };
        if status != member.expected_status {
            eprintln!(
                "  FAIL {} => declared {}, emitted {}",
                member.source, member.expected_status, status
            );
            failures += 1;
            continue;
        }

        // The receipt must also re-derive clean through the real verify path.
        let verify_out = match std::process::Command::new(&exe)
            .args(["receipt", "verify"])
            .arg(&receipt)
            .output()
        {
            Ok(out) => out,
            Err(err) => {
                eprintln!("  FAIL {} (verify failed to run: {err})", member.source);
                failures += 1;
                continue;
            }
        };
        if !verify_out.status.success() {
            eprintln!(
                "  FAIL {} (receipt did not re-verify)\n{}",
                member.source,
                String::from_utf8_lossy(&verify_out.stderr)
            );
            failures += 1;
            continue;
        }

        println!(
            "  ok   {} [{}] => {}",
            member.source, member.invariant, status
        );
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);

    if failures == 0 {
        println!("corpus: {total}/{total} members classified and re-verified as declared");
        Ok(())
    } else {
        eprintln!(
            "corpus: {}/{} members did NOT match their declared classification",
            failures, total
        );
        Err(1)
    }
}

/// The Telos/Crucible bridge: export a scientific-runtime receipt as one
/// Crucible-ingestible measurement row inside a versioned envelope.
///
/// The receipt is RE-VERIFIED first through the exact evaluation path
/// `receipt verify` uses; a receipt that does not reproduce exports NOTHING
/// (exit 1/4 propagate). The measurement's deviation comes from the fresh
/// re-run, and the sealed `recheck` descriptor carries the full replay
/// command, so the exported row is witnessed rather than asserted.
fn cmd_receipt_export(
    receipt_path: &Path,
    output: &Path,
    claim_id: &str,
    claim_sha256: &str,
    claim_expects_failure: bool,
) -> Result<(), i32> {
    // Read ONCE and both hash and parse the same buffer: the hash sealed into
    // recheck.receipt_sha256 must attest exactly the bytes that were verified
    // and exported (re-reading the file would open a hash-vs-parse TOCTOU).
    let receipt_bytes = std::fs::read(receipt_path).map_err(|err| {
        eprintln!(
            "Error reading receipt '{}': {}",
            receipt_path.display(),
            err
        );
        receipt_load_failure(false, "MALFORMED", 1)
    })?;
    let receipt_file_sha256 = source_digest_hex(&receipt_bytes);
    let receipt_text = std::str::from_utf8(&receipt_bytes).map_err(|err| {
        eprintln!(
            "Error: receipt '{}' is not UTF-8: {}",
            receipt_path.display(),
            err
        );
        receipt_load_failure(false, "MALFORMED", 1)
    })?;
    assert_no_duplicate_json_keys(receipt_text).map_err(|err| {
        eprintln!(
            "Error parsing receipt '{}': {}",
            receipt_path.display(),
            err
        );
        receipt_load_failure(false, "MALFORMED", 1)
    })?;
    let receipt: serde_json::Value = serde_json::from_str(receipt_text).map_err(|err| {
        eprintln!(
            "Error parsing receipt '{}': {}",
            receipt_path.display(),
            err
        );
        receipt_load_failure(false, "MALFORMED", 1)
    })?;
    let schema = receipt_field_str(&receipt, "/schema", "schema")
        .map_err(|code| receipt_load_failure(false, "SCHEMA_UNSUPPORTED", code))?;
    if !is_scientific_runtime_schema(&schema) {
        eprintln!(
            "Error: receipt export supports `{}` only (got `{}`); the check-receipt and corpus surfaces are documented follow-ons",
            SCIENTIFIC_RUNTIME_SCHEMA, schema
        );
        return Err(receipt_load_failure(false, "SCHEMA_UNSUPPORTED", 1));
    }

    // Re-verify through the same evaluation path `receipt verify` uses.
    let probed_toolchain = probe_c_toolchain(false);
    let report = evaluate_scientific_runtime_receipt(
        &receipt,
        None,
        false,
        env!("CARGO_PKG_VERSION"),
        &language_version_string(),
        probed_toolchain.as_ref(),
        |source_path| {
            let outcome = run_check(source_path)?;
            Ok(RederivedFacts {
                source_digest: ScientificDigest::from(&outcome.source_digest),
                input_graph_digest: ScientificDigest::from(&outcome.input_graph_digest),
                effect_policy: derive_effect_policy(&outcome),
            })
        },
        |source_path, args, seed, secondary_target, stdio_mode| {
            rerun_scientific_receipt(
                source_path,
                args,
                seed,
                secondary_target,
                stdio_mode,
                probed_toolchain.as_ref(),
            )
        },
    )?;

    // The expected-failure binding is claim semantics, so it is valid only
    // when the receipt actually IS a declared negative fixture; applying it
    // to an ordinary receipt would let a plain failure masquerade as a
    // predicted one.
    if claim_expects_failure && !report.negative_fixture {
        eprintln!(
            "Error: --claim-expects-failure requires a negative-fixture receipt (this receipt was not emitted with --negative-fixture)"
        );
        return Err(1);
    }

    let measured_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let measurement = crucible_measurement_from_report(
        &report,
        claim_id,
        claim_sha256,
        claim_expects_failure,
        &receipt_path.to_string_lossy(),
        &receipt_file_sha256,
        measured_at,
    );

    let mut envelope = serde_json::json!({
        "schema": CRUCIBLE_MEASUREMENT_EXPORT_SCHEMA,
        "generated_by": format!("buildc {}", env!("CARGO_PKG_VERSION")),
        "faithful": true,
        "invariant_held": report.invariant_held,
        "measurements": [measurement],
    });
    if claim_id.is_empty() || claim_sha256.is_empty() {
        envelope["binding_note"] = serde_json::Value::String(
            "claim_id/claim_sha256 are empty: bind this measurement to a thesis claim before assessment (Crucible UNVERIFIABLEs an unbound measurement, fail-closed)".to_string(),
        );
    }
    let text = serde_json::to_string_pretty(&envelope).map_err(|err| {
        eprintln!("Error serializing measurement export: {}", err);
        1
    })?;
    if output == Path::new("-") {
        println!("{}", text);
    } else {
        // Atomic write: a failed export must never destroy or truncate a
        // previously good measurement at the same path. Write a sibling temp
        // file, then rename over the target (atomic on the same volume).
        let tmp = output.with_extension("tmp");
        std::fs::write(&tmp, format!("{}\n", text)).map_err(|err| {
            eprintln!(
                "Error writing measurement export '{}': {}",
                tmp.display(),
                err
            );
            let _ = std::fs::remove_file(&tmp);
            1
        })?;
        std::fs::rename(&tmp, output).map_err(|err| {
            eprintln!(
                "Error finalizing measurement export '{}': {}",
                output.display(),
                err
            );
            let _ = std::fs::remove_file(&tmp);
            1
        })?;
        eprintln!(
            "exported: 1 witnessed measurement ({}, violation_count={}) -> {}",
            report.receipt_status,
            report.violation_count,
            output.display()
        );
    }
    Ok(())
}

fn digest_label(digest: &CheckReceiptSourceDigest) -> String {
    format!("{}:{}", digest.algorithm, digest.hex)
}

fn push_receipt_verification_check(
    checks: &mut Vec<ReceiptVerificationCheck>,
    name: &str,
    expected: Option<String>,
    actual: Option<String>,
    profile: Option<String>,
    message: Option<String>,
) {
    checks.push(ReceiptVerificationCheck {
        name: name.to_string(),
        status: if message.is_none() {
            "passed"
        } else {
            "failed"
        },
        expected,
        actual,
        profile,
        message,
    });
}

fn receipt_builtin_profile(receipt: &serde_json::Value) -> Option<&str> {
    if let Some(profile) = receipt
        .pointer("/policy/profile")
        .and_then(serde_json::Value::as_str)
    {
        return Some(profile);
    }
    receipt
        .pointer("/policy/source")
        .and_then(serde_json::Value::as_str)
        .and_then(|source| source.strip_prefix("builtin:"))
}

fn builtin_profile_label(profile: Option<&str>) -> Option<String> {
    profile.map(|profile| format!("builtin:{profile}"))
}

fn receipt_policy_digest_hex(receipt: &serde_json::Value) -> Option<&str> {
    receipt
        .pointer("/policy/source_digest/hex")
        .and_then(serde_json::Value::as_str)
}

fn receipt_policy_digest_is_sha256(receipt: &serde_json::Value) -> bool {
    receipt
        .pointer("/policy/source_digest/algorithm")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|algorithm| algorithm.eq_ignore_ascii_case("sha256"))
}

fn receipt_policy_digest_matches(receipt: &serde_json::Value, expected_hex: &str) -> bool {
    receipt_policy_digest_is_sha256(receipt)
        && receipt_policy_digest_hex(receipt)
            .is_some_and(|actual| actual.eq_ignore_ascii_case(expected_hex))
}

fn receipt_policy_digest_label(receipt: &serde_json::Value) -> Option<String> {
    let digest = receipt.pointer("/policy/source_digest")?;
    let algorithm = digest.get("algorithm")?.as_str()?;
    let hex = digest.get("hex")?.as_str()?;
    Some(format!("{algorithm}:{hex}"))
}

fn verify_receipt_expected_policy_digest(
    receipt: &serde_json::Value,
    expected_policy_digest: Option<&str>,
) -> Result<(), i32> {
    let Some(expected_policy_digest) = expected_policy_digest else {
        return Ok(());
    };
    let expected_hex = normalize_digest_pin(expected_policy_digest);
    if !receipt_policy_digest_matches(receipt, expected_hex) {
        let actual = receipt_policy_digest_label(receipt).unwrap_or_else(|| "none".to_string());
        eprintln!(
            "Error: receipt policy digest mismatch: expected sha256:{}, actual {}",
            expected_hex, actual
        );
        return Err(1);
    }

    Ok(())
}

fn push_receipt_expected_policy_digest_check(
    checks: &mut Vec<ReceiptVerificationCheck>,
    receipt: &serde_json::Value,
    expected_policy_digest: Option<&str>,
) {
    let Some(expected_policy_digest) = expected_policy_digest else {
        return;
    };
    let expected_hex = normalize_digest_pin(expected_policy_digest);
    let mismatch = !receipt_policy_digest_matches(receipt, expected_hex);
    push_receipt_verification_check(
        checks,
        "expected_policy_digest",
        Some(format!("sha256:{expected_hex}")),
        receipt_policy_digest_label(receipt),
        None,
        mismatch.then(|| "receipt policy digest mismatch".to_string()),
    );
}

fn verify_receipt_expected_profile(
    receipt: &serde_json::Value,
    expected_profile: Option<&str>,
) -> Result<(), i32> {
    let Some(expected_profile) = expected_profile else {
        return Ok(());
    };
    if builtin_policy_profile(expected_profile).is_none() {
        eprintln!(
            "Error: unknown built-in policy profile `{}`",
            expected_profile
        );
        return Err(1);
    }

    let actual_profile = receipt_builtin_profile(receipt);
    if actual_profile != Some(expected_profile) {
        let actual = builtin_profile_label(actual_profile).unwrap_or_else(|| "none".to_string());
        eprintln!(
            "Error: receipt built-in profile mismatch: expected builtin:{}, actual {}",
            expected_profile, actual
        );
        return Err(1);
    }

    Ok(())
}

fn push_receipt_expected_profile_check(
    checks: &mut Vec<ReceiptVerificationCheck>,
    receipt: &serde_json::Value,
    expected_profile: Option<&str>,
) -> Result<(), i32> {
    let Some(expected_profile) = expected_profile else {
        return Ok(());
    };
    if builtin_policy_profile(expected_profile).is_none() {
        eprintln!(
            "Error: unknown built-in policy profile `{}`",
            expected_profile
        );
        return Err(1);
    }

    let actual_profile = receipt_builtin_profile(receipt);
    let mismatch = actual_profile != Some(expected_profile);
    push_receipt_verification_check(
        checks,
        "expected_profile",
        Some(format!("builtin:{expected_profile}")),
        builtin_profile_label(actual_profile),
        Some(expected_profile.to_string()),
        mismatch.then(|| "receipt built-in profile mismatch".to_string()),
    );
    Ok(())
}

fn compact_receipt_value(value: Option<&serde_json::Value>) -> Option<String> {
    value.map(|value| {
        serde_json::to_string(value).unwrap_or_else(|err| format!("<unserializable: {err}>"))
    })
}

fn receipt_replay_fields(
    receipt: &serde_json::Value,
    current_receipt: &serde_json::Value,
) -> Vec<(&'static str, &'static str)> {
    let mut fields = vec![
        ("/status", "status"),
        ("/items", "items"),
        ("/tokens", "tokens"),
        ("/declared_effects", "declared_effects"),
        ("/observed_capabilities", "observed_capabilities"),
        ("/propagated_effects", "propagated_effects"),
        ("/diagnostics", "diagnostics"),
    ];
    // Present only when the program has `#[measured]` constants; a receipt
    // edited to change a value's source or uncertainty no longer verifies.
    if receipt.pointer("/measured_constants").is_some()
        || current_receipt.pointer("/measured_constants").is_some()
    {
        fields.push(("/measured_constants", "measured_constants"));
    }
    if receipt.pointer("/policy").is_some() || current_receipt.pointer("/policy").is_some() {
        fields.push(("/policy/status", "policy_status"));
        fields.push(("/policy/violations", "policy_violations"));
    }
    fields
}

fn load_receipt_policy(receipt: &serde_json::Value) -> Result<Option<LoadedCheckPolicy>, i32> {
    if let Some(profile) = receipt
        .pointer("/policy/profile")
        .and_then(serde_json::Value::as_str)
    {
        return load_builtin_check_policy(profile).map(Some);
    }

    let Some(policy_source) = receipt
        .pointer("/policy/source")
        .and_then(serde_json::Value::as_str)
    else {
        return Ok(None);
    };

    if let Some(profile) = policy_source.strip_prefix("builtin:") {
        load_builtin_check_policy(profile).map(Some)
    } else {
        load_check_policy(Path::new(policy_source)).map(Some)
    }
}

fn current_replayed_receipt_value(
    receipt: &serde_json::Value,
    current: &CheckOutcome,
) -> Result<serde_json::Value, i32> {
    let loaded_policy = load_receipt_policy(receipt)?;
    let policy_decision = loaded_policy
        .as_ref()
        .map(|policy| evaluate_check_policy(policy, current));
    let current_receipt = build_check_receipt(current, policy_decision.as_ref());
    serde_json::to_value(current_receipt).map_err(|err| {
        eprintln!("Error rebuilding receipt for verification: {}", err);
        1
    })
}

fn verify_receipt_replay_fields(
    receipt: &serde_json::Value,
    current_receipt: &serde_json::Value,
) -> Result<(), i32> {
    for (pointer, name) in receipt_replay_fields(receipt, current_receipt) {
        if receipt.pointer(pointer) != current_receipt.pointer(pointer) {
            eprintln!("Error: receipt {} mismatch", name);
            return Err(1);
        }
    }
    Ok(())
}

fn push_receipt_replay_checks(
    checks: &mut Vec<ReceiptVerificationCheck>,
    receipt: &serde_json::Value,
    current_receipt: &serde_json::Value,
) {
    for (pointer, name) in receipt_replay_fields(receipt, current_receipt) {
        let expected = compact_receipt_value(receipt.pointer(pointer));
        let actual = compact_receipt_value(current_receipt.pointer(pointer));
        let mismatch = receipt.pointer(pointer) != current_receipt.pointer(pointer);
        push_receipt_verification_check(
            checks,
            name,
            expected,
            actual,
            None,
            mismatch.then(|| format!("receipt {} mismatch", name)),
        );
    }
}

/// Dispatch a scientific-runtime receipt to its verifier, supplying the local
/// toolchain probe plus the two re-derivation callbacks the module needs.
/// `run_check` re-derives the source + input-graph digests through the exact
/// check pipeline that produced them, and `compile_and_capture_run` re-runs the
/// program so the invariant is re-checked (not trusted). Shared by the human
/// and `--json` verify paths.
fn verify_scientific_receipt_dispatch(
    receipt: &serde_json::Value,
    source_override: Option<&Path>,
    json: bool,
) -> Result<(), i32> {
    // Probe once; None routes to TOOL_UNAVAILABLE (exit 4) inside the module,
    // BEFORE any re-run is attempted.
    let probed_toolchain = probe_c_toolchain(false);
    verify_scientific_runtime_receipt(
        receipt,
        source_override,
        json,
        env!("CARGO_PKG_VERSION"),
        &language_version_string(),
        probed_toolchain.as_ref(),
        |source_path| {
            let outcome = run_check(source_path)?;
            Ok(RederivedFacts {
                source_digest: ScientificDigest::from(&outcome.source_digest),
                input_graph_digest: ScientificDigest::from(&outcome.input_graph_digest),
                effect_policy: derive_effect_policy(&outcome),
            })
        },
        |source_path, args, seed, secondary_target, stdio_mode| {
            rerun_scientific_receipt(
                source_path,
                args,
                seed,
                secondary_target,
                stdio_mode,
                probed_toolchain.as_ref(),
            )
        },
    )
}

/// Verify a GPU cross-check receipt (Layer C). Delegates to the always-compiled
/// `gpu_receipt` module: recompute the seal over the body and re-check the
/// gpu-cpu agreement invariant against the recorded series.
fn gpu_receipt_verify(receipt_path: &Path) -> Result<(), String> {
    gpu_receipt::verify_gpu_receipt(receipt_path)
}

fn cmd_receipt_verify(
    receipt_path: &Path,
    source_override: Option<&Path>,
    expected_profile: Option<&str>,
    expected_policy_digest: Option<&str>,
    json: bool,
) -> Result<(), i32> {
    if json {
        return cmd_receipt_verify_json(
            receipt_path,
            source_override,
            expected_profile,
            expected_policy_digest,
        );
    }

    let receipt: serde_json::Value =
        read_json(receipt_path).map_err(|code| receipt_load_failure(false, "MALFORMED", code))?;

    // GPU cross-check receipts (Layer C) nest their schema under `/body/schema`
    // and carry a top-level seal. Verification is pure JSON + SHA-256 (no
    // Vulkan), so it works in the default build. Detect and route before the
    // flat-schema lookup below.
    if receipt.pointer("/body/schema").and_then(|v| v.as_str()) == Some("buildlang.gpu-receipt/v0")
    {
        return match gpu_receipt_verify(receipt_path) {
            Ok(()) => {
                println!("gpu receipt: VERIFIED (seal intact, gpu-cpu agreement re-checked PASS)");
                Ok(())
            }
            Err(msg) => {
                eprintln!("gpu receipt: FAILED\n  {msg}");
                Err(1)
            }
        };
    }

    let schema = receipt_field_str(&receipt, "/schema", "schema")
        .map_err(|code| receipt_load_failure(false, "SCHEMA_UNSUPPORTED", code))?;
    if is_scientific_runtime_schema(&schema) {
        return verify_scientific_receipt_dispatch(&receipt, source_override, false);
    }
    if schema == MODEL_RECEIPT_SCHEMA {
        return verify_model_boundary_receipt(&receipt, false);
    }
    if schema == TOOL_RECEIPT_SCHEMA {
        return verify_tool_call_receipt(&receipt, false);
    }
    if schema != "buildlang-check-receipt/v1" {
        eprintln!("Error: unsupported check receipt schema `{}`", schema);
        return Err(1);
    }
    let compiler = receipt_field_str(&receipt, "/compiler", "compiler")?;
    if compiler != "buildc" {
        eprintln!(
            "Error: receipt compiler mismatch: expected buildc, got {}",
            compiler
        );
        return Err(1);
    }
    let compiler_version = receipt_field_str(&receipt, "/compiler_version", "compiler_version")?;
    if compiler_version != env!("CARGO_PKG_VERSION") {
        eprintln!(
            "Error: compiler version mismatch: expected {}, actual {}",
            compiler_version,
            env!("CARGO_PKG_VERSION")
        );
        return Err(1);
    }
    let language_version = receipt_field_str(&receipt, "/language_version", "language_version")?;
    let current_language_version = language_version_string();
    if language_version != current_language_version {
        eprintln!(
            "Error: language version mismatch: expected {}, actual {}",
            language_version, current_language_version
        );
        return Err(1);
    }
    verify_receipt_expected_profile(&receipt, expected_profile)?;
    verify_receipt_expected_policy_digest(&receipt, expected_policy_digest)?;

    let source_path = if let Some(source_override) = source_override {
        source_override.to_path_buf()
    } else {
        PathBuf::from(receipt_field_str(&receipt, "/source", "source")?)
    };
    let current = run_check(&source_path)?;
    verify_receipt_digest(
        &receipt,
        "/source_digest",
        "source digest",
        &current.source_digest,
    )?;
    verify_receipt_digest(
        &receipt,
        "/input_graph_digest",
        "input graph digest",
        &current.input_graph_digest,
    )?;

    if let Some(policy_source) = receipt
        .pointer("/policy/source")
        .and_then(serde_json::Value::as_str)
    {
        let expected_hex =
            receipt_digest_hex(&receipt, "/policy/source_digest", "policy source digest")?;
        let actual = current_policy_source_digest(policy_source)?;
        if !actual.hex.eq_ignore_ascii_case(expected_hex) {
            eprintln!(
                "Error: policy source digest mismatch for '{}': expected sha256:{}, actual sha256:{}",
                policy_source, expected_hex, actual.hex
            );
            return Err(1);
        }
    }

    if let Some(profile) = receipt
        .pointer("/policy/profile")
        .and_then(serde_json::Value::as_str)
    {
        let expected_hex =
            receipt_digest_hex(&receipt, "/policy/profile_digest", "policy profile digest")?;
        let actual = builtin_policy_digest(profile).ok_or_else(|| {
            eprintln!("Error: unknown built-in policy profile `{}`", profile);
            1
        })?;
        if !actual.hex.eq_ignore_ascii_case(expected_hex) {
            eprintln!(
                "Error: built-in policy profile digest mismatch for '{}': expected sha256:{}, actual sha256:{}",
                profile, expected_hex, actual.hex
            );
            return Err(1);
        }
    }

    let current_receipt = current_replayed_receipt_value(&receipt, &current)?;
    verify_receipt_replay_fields(&receipt, &current_receipt)?;

    println!("Receipt verified: {}", receipt_path.display());
    Ok(())
}

/// Classify a LOAD-stage receipt-verify failure (unreadable file, invalid or
/// duplicate-key JSON, missing `/schema`) with a machine-readable class. Fires
/// before schema dispatch, so the report is schema-agnostic: no schema tag is
/// claimed for a document whose schema could not be established. Verdict-stage
/// classes live in `scientific_runtime::verify_failure_class`.
fn receipt_load_failure(json: bool, failure_class: &str, code: i32) -> i32 {
    eprintln!("failure_class: {failure_class}");
    if json {
        let report = serde_json::json!({
            "status": "failed",
            "failure_class": failure_class,
        });
        if let Ok(text) = serde_json::to_string_pretty(&report) {
            println!("{text}");
        }
    }
    code
}

fn cmd_receipt_verify_json(
    receipt_path: &Path,
    source_override: Option<&Path>,
    expected_profile: Option<&str>,
    expected_policy_digest: Option<&str>,
) -> Result<(), i32> {
    let receipt: serde_json::Value =
        read_json(receipt_path).map_err(|code| receipt_load_failure(true, "MALFORMED", code))?;

    // Route the scientific-runtime schema to its own re-run verifier BEFORE the
    // check-receipt schema guard, so the existing check-receipt path stays
    // byte-identical.
    if is_scientific_runtime_schema(
        &receipt_field_str(&receipt, "/schema", "schema")
            .map_err(|code| receipt_load_failure(true, "SCHEMA_UNSUPPORTED", code))?,
    ) {
        return verify_scientific_receipt_dispatch(&receipt, source_override, true);
    }

    // Model boundary receipts (design:
    // docs/superpowers/specs/2026-07-29-model-boundary-receipts-design.md):
    // offline schema/seal/field-contract verification only, no re-run. Routed
    // the same way as the scientific-runtime arm above, before the
    // check-receipt schema guard.
    if receipt_field_str(&receipt, "/schema", "schema")
        .map_err(|code| receipt_load_failure(true, "SCHEMA_UNSUPPORTED", code))?
        == MODEL_RECEIPT_SCHEMA
    {
        return verify_model_boundary_receipt(&receipt, true);
    }

    // Tool-call receipts: offline schema/seal/field-contract verification only,
    // no re-run. Same dispatch pattern, before the check-receipt schema guard.
    if receipt_field_str(&receipt, "/schema", "schema")
        .map_err(|code| receipt_load_failure(true, "SCHEMA_UNSUPPORTED", code))?
        == TOOL_RECEIPT_SCHEMA
    {
        return verify_tool_call_receipt(&receipt, true);
    }

    let mut checks = Vec::new();

    let schema = receipt_field_str(&receipt, "/schema", "schema")?;
    let expected_schema = "buildlang-check-receipt/v1".to_string();
    push_receipt_verification_check(
        &mut checks,
        "schema",
        Some(expected_schema.clone()),
        Some(schema.to_string()),
        None,
        (schema != expected_schema).then(|| "unsupported check receipt schema".to_string()),
    );

    let compiler = receipt_field_str(&receipt, "/compiler", "compiler")?;
    push_receipt_verification_check(
        &mut checks,
        "compiler",
        Some("buildc".to_string()),
        Some(compiler.to_string()),
        None,
        (compiler != "buildc").then(|| "receipt compiler mismatch".to_string()),
    );

    let compiler_version = receipt_field_str(&receipt, "/compiler_version", "compiler_version")?;
    let current_compiler_version = env!("CARGO_PKG_VERSION");
    push_receipt_verification_check(
        &mut checks,
        "compiler_version",
        Some(compiler_version.to_string()),
        Some(current_compiler_version.to_string()),
        None,
        (compiler_version != current_compiler_version)
            .then(|| "compiler version mismatch".to_string()),
    );

    let language_version = receipt_field_str(&receipt, "/language_version", "language_version")?;
    let current_language_version = language_version_string();
    push_receipt_verification_check(
        &mut checks,
        "language_version",
        Some(language_version.to_string()),
        Some(current_language_version.clone()),
        None,
        (language_version != current_language_version)
            .then(|| "language version mismatch".to_string()),
    );
    push_receipt_expected_profile_check(&mut checks, &receipt, expected_profile)?;
    push_receipt_expected_policy_digest_check(&mut checks, &receipt, expected_policy_digest);

    let source_path = if let Some(source_override) = source_override {
        source_override.to_path_buf()
    } else {
        PathBuf::from(receipt_field_str(&receipt, "/source", "source")?)
    };
    let current = run_check(&source_path)?;

    let expected_source_digest = receipt_digest_hex(&receipt, "/source_digest", "source digest")?;
    let actual_source_digest = digest_label(&current.source_digest);
    push_receipt_verification_check(
        &mut checks,
        "source_digest",
        Some(format!("sha256:{expected_source_digest}")),
        Some(actual_source_digest),
        None,
        (!current
            .source_digest
            .hex
            .eq_ignore_ascii_case(expected_source_digest))
        .then(|| "source digest mismatch".to_string()),
    );

    let expected_graph_digest =
        receipt_digest_hex(&receipt, "/input_graph_digest", "input graph digest")?;
    let actual_graph_digest = digest_label(&current.input_graph_digest);
    push_receipt_verification_check(
        &mut checks,
        "input_graph_digest",
        Some(format!("sha256:{expected_graph_digest}")),
        Some(actual_graph_digest),
        None,
        (!current
            .input_graph_digest
            .hex
            .eq_ignore_ascii_case(expected_graph_digest))
        .then(|| "input graph digest mismatch".to_string()),
    );

    if let Some(policy_source) = receipt
        .pointer("/policy/source")
        .and_then(serde_json::Value::as_str)
    {
        let expected_policy_digest =
            receipt_digest_hex(&receipt, "/policy/source_digest", "policy source digest")?;
        let actual_policy_digest = current_policy_source_digest(policy_source)?;
        push_receipt_verification_check(
            &mut checks,
            "policy_source_digest",
            Some(format!("sha256:{expected_policy_digest}")),
            Some(digest_label(&actual_policy_digest)),
            None,
            (!actual_policy_digest
                .hex
                .eq_ignore_ascii_case(expected_policy_digest))
            .then(|| "policy source digest mismatch".to_string()),
        );
    }

    if let Some(profile) = receipt
        .pointer("/policy/profile")
        .and_then(serde_json::Value::as_str)
    {
        let expected_profile_digest =
            receipt_digest_hex(&receipt, "/policy/profile_digest", "policy profile digest")?;
        let actual_profile_digest = builtin_policy_digest(profile).ok_or_else(|| {
            eprintln!("Error: unknown built-in policy profile `{}`", profile);
            1
        })?;
        push_receipt_verification_check(
            &mut checks,
            "policy_profile_digest",
            Some(format!("sha256:{expected_profile_digest}")),
            Some(digest_label(&actual_profile_digest)),
            Some(profile.to_string()),
            (!actual_profile_digest
                .hex
                .eq_ignore_ascii_case(expected_profile_digest))
            .then(|| "built-in policy profile digest mismatch".to_string()),
        );
    }

    let current_receipt = current_replayed_receipt_value(&receipt, &current)?;
    push_receipt_replay_checks(&mut checks, &receipt, &current_receipt);

    let passed = checks.iter().all(|check| check.status == "passed");
    let report = ReceiptVerificationReport {
        schema: "buildlang-receipt-verification/v1",
        receipt: receipt_path.to_string_lossy().to_string(),
        source: source_path.to_string_lossy().to_string(),
        status: if passed { "passed" } else { "failed" },
        checks,
    };
    let json = serde_json::to_string_pretty(&report).map_err(|err| {
        eprintln!(
            "Error serializing receipt verification report '{}': {}",
            receipt_path.display(),
            err
        );
        1
    })?;
    println!("{}", json);
    if passed {
        Ok(())
    } else {
        Err(1)
    }
}

fn cmd_corpus(command: CorpusCommands) -> Result<(), i32> {
    match command {
        CorpusCommands::Verify { root, write } => cmd_corpus_verify(root.as_deref(), write),
        CorpusCommands::RefreshRustReceipt { root } => {
            cmd_corpus_refresh_rust_receipt(root.as_deref())
        }
    }
}

fn resolve_semantic_corpus_root(root: Option<&Path>) -> Result<PathBuf, i32> {
    match root {
        Some(path) => {
            if !path.join("manifest.json").is_file() {
                eprintln!(
                    "semantic corpus manifest not found at {}",
                    path.join("manifest.json").display()
                );
                return Err(1);
            }
            Ok(path.to_path_buf())
        }
        None => find_semantic_corpus_root().ok_or_else(|| {
            eprintln!(
                "semantic corpus not found; run from the repository or install semantic-corpus/"
            );
            1
        }),
    }
}

fn cmd_corpus_verify(root: Option<&Path>, write: bool) -> Result<(), i32> {
    let corpus_root = resolve_semantic_corpus_root(root)?;

    let manifest_path = corpus_root.join("manifest.json");
    let manifest: SemanticCorpusManifest = read_json(&manifest_path)?;
    if manifest.schema != "buildlang-semantic-corpus/v1" {
        eprintln!(
            "semantic corpus manifest has unsupported schema '{}'",
            manifest.schema
        );
        return Err(1);
    }

    let receipts_dir = corpus_root.join("receipts");
    let c_receipt_path = receipts_dir.join("c-execution-2026-06-13.json");
    let rust_receipt_path = receipts_dir.join("rust-execution-2026-06-13.json");
    let substrate_receipt_path = receipts_dir.join("substrate-semantic-corpus-2026-06-18.json");
    let mir_receipt_path = receipts_dir.join(MIR_REPRESENTATION_RECEIPT);
    let memory_receipt_path = receipts_dir.join(MEMORY_LAYOUT_RECEIPT);
    let module_receipt_path = receipts_dir.join(MODULE_GRAPH_RECEIPT);
    let symbol_receipt_path = receipts_dir.join(SYMBOL_GRAPH_RECEIPT);
    let lsp_receipt_path = receipts_dir.join(LSP_DISPATCH_RECEIPT);

    if write {
        refresh_representation_receipts(
            &corpus_root,
            &manifest,
            &mir_receipt_path,
            &memory_receipt_path,
            &module_receipt_path,
            &symbol_receipt_path,
            &lsp_receipt_path,
        )?;
    }

    let substrate_receipt: SubstrateReceipt = read_json(&substrate_receipt_path)?;
    let mir_receipt: MirRepresentationReceipt = read_json(&mir_receipt_path)?;
    let memory_receipt: MemoryLayoutReceipt = read_json(&memory_receipt_path)?;
    let module_receipt: ModuleGraphReceipt = read_json(&module_receipt_path)?;
    let symbol_receipt: SymbolGraphReceipt = read_json(&symbol_receipt_path)?;
    let lsp_receipt: LspDispatchReceipt = read_json(&lsp_receipt_path)?;
    verify_substrate_receipt(&corpus_root, &substrate_receipt, &manifest)?;
    verify_mir_representation_receipt(&corpus_root, &mir_receipt, &manifest)?;
    verify_memory_layout_receipt(&corpus_root, &memory_receipt, &manifest)?;
    verify_module_graph_receipt(&corpus_root, &module_receipt, &manifest)?;
    verify_symbol_graph_receipt(&corpus_root, &symbol_receipt, &manifest)?;
    verify_lsp_dispatch_receipt(&corpus_root, &lsp_receipt, &manifest)?;
    // Re-derive the capability facts from program source ONCE per run; both
    // execution receipts are then verified against this fresh derivation, and
    // the manifest's per-program surfaces must agree with the derivation.
    let derived_capabilities = derive_corpus_capabilities(&corpus_root, &manifest)?;
    verify_manifest_surfaces_match_derivation(&manifest, &derived_capabilities)?;

    let c_passed = if write {
        let rust_receipt: CorpusExecutionReceipt = read_json(&rust_receipt_path)?;
        verify_receipt(
            "rust",
            &rust_receipt,
            &manifest,
            &derived_capabilities,
            manifest.programs.len() + 1,
        )?;

        let c_passed = verify_c_corpus_stdout(&corpus_root, &manifest)?;
        let c_receipt: CorpusExecutionReceipt = read_json(&c_receipt_path)?;
        let c_receipt =
            refresh_c_receipt_from_manifest(c_receipt, &manifest, &derived_capabilities, c_passed);
        // Verify the refreshed receipt IN MEMORY before persisting: a failing
        // verifier run must not mutate the artifact it just rejected. Only a
        // receipt that verifies is written, then read back and re-verified as
        // a serialization round-trip check.
        verify_receipt("c", &c_receipt, &manifest, &derived_capabilities, c_passed)?;
        write_json(&c_receipt_path, &c_receipt)?;

        let c_receipt: CorpusExecutionReceipt = read_json(&c_receipt_path)?;
        verify_receipt("c", &c_receipt, &manifest, &derived_capabilities, c_passed)?;
        c_passed
    } else {
        let c_receipt: CorpusExecutionReceipt = read_json(&c_receipt_path)?;
        let rust_receipt: CorpusExecutionReceipt = read_json(&rust_receipt_path)?;

        verify_receipt(
            "c",
            &c_receipt,
            &manifest,
            &derived_capabilities,
            manifest.programs.len(),
        )?;
        verify_receipt(
            "rust",
            &rust_receipt,
            &manifest,
            &derived_capabilities,
            manifest.programs.len() + 1,
        )?;
        verify_c_corpus_stdout(&corpus_root, &manifest)?
    };

    println!("Semantic Corpus Verify");
    println!("manifest: {} program(s)", manifest.programs.len());
    println!("c receipt: ok");
    println!("rust receipt: ok");
    println!("substrate receipt: ok");
    println!("mir representation receipt: ok");
    println!("memory layout receipt: ok");
    println!("module graph receipt: ok");
    println!("symbol graph receipt: ok");
    println!("lsp dispatch receipt: ok");
    println!("c execution: {} passed", c_passed);
    if write {
        println!("c receipt: written");
        println!("representation receipts: written");
    }
    Ok(())
}

fn cmd_corpus_refresh_rust_receipt(root: Option<&Path>) -> Result<(), i32> {
    let corpus_root = resolve_semantic_corpus_root(root)?;
    let manifest_path = corpus_root.join("manifest.json");
    let manifest: SemanticCorpusManifest = read_json(&manifest_path)?;
    if manifest.schema != "buildlang-semantic-corpus/v1" {
        eprintln!(
            "semantic corpus manifest has unsupported schema '{}'",
            manifest.schema
        );
        return Err(1);
    }
    validate_rust_receipt_manifest_contract(&corpus_root, &manifest)?;

    let derived_capabilities = derive_corpus_capabilities(&corpus_root, &manifest)?;
    verify_manifest_surfaces_match_derivation(&manifest, &derived_capabilities)?;

    let rustc = probe_rustc_toolchain().ok_or_else(|| {
        eprintln!(
            "Error: rustc not found; install the Rust toolchain or set RUSTC to refresh the Rust corpus receipt"
        );
        1
    })?;

    let passed = verify_rust_corpus_stdout(&corpus_root, &manifest, &rustc.path)?;
    let receipt_path = corpus_root
        .join("receipts")
        .join("rust-execution-2026-06-13.json");
    let receipt: CorpusExecutionReceipt = read_json(&receipt_path)?;
    let receipt = refresh_rust_receipt_from_manifest(
        receipt,
        &manifest,
        &derived_capabilities,
        passed,
        &rustc.version_line,
    );
    verify_receipt("rust", &receipt, &manifest, &derived_capabilities, passed)?;
    write_json(&receipt_path, &receipt)?;

    let receipt: CorpusExecutionReceipt = read_json(&receipt_path)?;
    verify_receipt("rust", &receipt, &manifest, &derived_capabilities, passed)?;

    println!("Semantic Corpus Rust Receipt Refresh");
    println!("manifest: {} program(s)", manifest.programs.len());
    println!("rustc: {}", rustc.version_line);
    println!("rust execution: {} passed", manifest.programs.len());
    println!("rust receipt: written");
    Ok(())
}

/// Regenerate the representation receipts (mir, memory layout, module graph,
/// symbol graph, lsp dispatch) from current corpus source and write them back to
/// disk. This is the sanctioned `--write` refresh mode: each receipt is rebuilt
/// through the same `build_*` builder the verifier uses, so the written receipt
/// is self-consistent with the current source rather than a hand-edited digest.
#[allow(clippy::too_many_arguments)]
fn refresh_representation_receipts(
    corpus_root: &Path,
    manifest: &SemanticCorpusManifest,
    mir_receipt_path: &Path,
    memory_receipt_path: &Path,
    module_receipt_path: &Path,
    symbol_receipt_path: &Path,
    lsp_receipt_path: &Path,
) -> Result<(), i32> {
    let mir_receipt = mir_representation::build_mir_representation_receipt(corpus_root, manifest)
        .map_err(report_corpus_error)?;
    write_json(mir_receipt_path, &mir_receipt)?;

    let memory_receipt = memory_layout::build_memory_layout_receipt(corpus_root, manifest)
        .map_err(report_corpus_error)?;
    write_json(memory_receipt_path, &memory_receipt)?;

    let module_receipt = module_graph::build_module_graph_receipt(corpus_root, manifest)
        .map_err(report_corpus_error)?;
    write_json(module_receipt_path, &module_receipt)?;

    let symbol_receipt = symbol_graph::build_symbol_graph_receipt(corpus_root, manifest)
        .map_err(report_corpus_error)?;
    write_json(symbol_receipt_path, &symbol_receipt)?;

    let lsp_receipt = lsp_dispatch::build_lsp_dispatch_receipt(corpus_root, manifest)
        .map_err(report_corpus_error)?;
    write_json(lsp_receipt_path, &lsp_receipt)?;

    Ok(())
}

fn report_corpus_error(message: String) -> i32 {
    eprintln!("{message}");
    1
}

fn current_unix_verified_at() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format!("unix-seconds:{seconds}")
}

fn verify_unix_verified_at(label: &str, verified_at: Option<&str>) -> Result<(), i32> {
    let Some(value) = verified_at else {
        eprintln!("{label} receipt verification metadata drift: missing verified_at");
        return Err(1);
    };
    let Some(seconds) = value.strip_prefix("unix-seconds:") else {
        eprintln!("{label} receipt verification metadata drift: malformed verified_at");
        return Err(1);
    };
    if seconds.is_empty()
        || !seconds.bytes().all(|byte| byte.is_ascii_digit())
        || seconds.parse::<u64>().is_err()
    {
        eprintln!("{label} receipt verification metadata drift: malformed verified_at");
        return Err(1);
    }
    Ok(())
}

fn find_semantic_corpus_root() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            candidates.push(ancestor.join("semantic-corpus"));
        }
    }

    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")))
            .join("semantic-corpus"),
    );

    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            for ancestor in parent.ancestors() {
                candidates.push(ancestor.join("semantic-corpus"));
            }
        }
    }

    candidates
        .into_iter()
        .find(|path| path.join("manifest.json").is_file())
}

/// Reject JSON text containing a duplicate object key anywhere in the tree.
///
/// serde_json's default map handling is last-duplicate-wins, which is a
/// seal-forgery vector for receipts: a document with two `receipt_status`
/// keys can show one value to a hasher and another to a reader depending on
/// which parse discipline each uses. Receipts (and every other JSON artifact
/// buildc verifies) must therefore be loaded through this strict probe first.
/// Non-finite literals (`NaN`, `Infinity`) are already invalid JSON to
/// serde_json's parser and need no extra handling here.
fn assert_no_duplicate_json_keys(text: &str) -> Result<(), String> {
    use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
    use std::fmt;

    struct Probe;

    impl<'de> DeserializeSeed<'de> for Probe {
        type Value = ();
        fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
        where
            D: Deserializer<'de>,
        {
            deserializer.deserialize_any(Probe)
        }
    }

    impl<'de> Visitor<'de> for Probe {
        type Value = ();

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("any JSON value without duplicate object keys")
        }

        fn visit_bool<E>(self, _: bool) -> Result<(), E> {
            Ok(())
        }
        fn visit_i64<E>(self, _: i64) -> Result<(), E> {
            Ok(())
        }
        fn visit_u64<E>(self, _: u64) -> Result<(), E> {
            Ok(())
        }
        fn visit_f64<E>(self, _: f64) -> Result<(), E> {
            Ok(())
        }
        fn visit_str<E>(self, _: &str) -> Result<(), E> {
            Ok(())
        }
        fn visit_unit<E>(self) -> Result<(), E> {
            Ok(())
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<(), A::Error>
        where
            A: SeqAccess<'de>,
        {
            while seq.next_element_seed(Probe)?.is_some() {}
            Ok(())
        }

        fn visit_map<A>(self, mut map: A) -> Result<(), A::Error>
        where
            A: MapAccess<'de>,
        {
            let mut seen: HashSet<String> = HashSet::new();
            while let Some(key) = map.next_key::<String>()? {
                if !seen.insert(key.clone()) {
                    return Err(serde::de::Error::custom(format!(
                        "duplicate object key `{key}`"
                    )));
                }
                map.next_value_seed(Probe)?;
            }
            Ok(())
        }
    }

    let mut de = serde_json::Deserializer::from_str(text);
    Probe.deserialize(&mut de).map_err(|err| err.to_string())?;
    de.end().map_err(|err| err.to_string())
}

fn read_json_quiet<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {}", path.display(), err))?;
    assert_no_duplicate_json_keys(&content)
        .map_err(|err| format!("failed to parse {}: {}", path.display(), err))?;
    serde_json::from_str(&content)
        .map_err(|err| format!("failed to parse {}: {}", path.display(), err))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, i32> {
    read_json_quiet(path).map_err(|message| {
        eprintln!("{message}");
        1
    })
}

fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), i32> {
    let json = serde_json::to_string_pretty(value).map_err(|err| {
        eprintln!("failed to serialize {}: {}", path.display(), err);
        1
    })?;
    std::fs::write(path, format!("{}\n", json)).map_err(|err| {
        eprintln!("failed to write {}: {}", path.display(), err);
        1
    })
}

fn validate_non_empty(value: &str, field: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("substrate {field} must not be empty"));
    }
    Ok(())
}

fn is_lexically_invalid_substrate_relative_path(relative: &str) -> bool {
    if relative.starts_with('\\') {
        return true;
    }

    let bytes = relative.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn validate_substrate_path(root: &Path, relative: &str, field: &str) -> Result<PathBuf, String> {
    validate_non_empty(relative, field)?;
    if is_lexically_invalid_substrate_relative_path(relative) {
        return Err(format!(
            "substrate {field} must stay within corpus root: {}",
            relative
        ));
    }
    let relative_path = Path::new(relative);
    if relative_path.is_absolute()
        || relative_path.has_root()
        || relative_path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "substrate {field} must stay within corpus root: {}",
            relative
        ));
    }
    let canonical_root = root.canonicalize().map_err(|err| {
        format!(
            "substrate {field} failed to canonicalize corpus root {}: {err}",
            root.display()
        )
    })?;
    let path = root.join(relative_path);
    if !path.is_file() {
        return Err(format!(
            "substrate {field} path not found: {}",
            path.display()
        ));
    }
    let canonical_path = path.canonicalize().map_err(|err| {
        format!(
            "substrate {field} failed to canonicalize path {}: {err}",
            path.display()
        )
    })?;
    if !canonical_path.starts_with(&canonical_root) {
        return Err(format!(
            "substrate {field} must stay within corpus root: {}",
            relative
        ));
    }
    Ok(canonical_path)
}

fn receipt_has_stdout_validator(receipt: &CorpusExecutionReceipt) -> bool {
    receipt
        .validator_chain
        .iter()
        .any(|entry| entry.eq_ignore_ascii_case("stdout assertion"))
}

/// Map a manifest `surfaces` entry to the capability it implies. This is the
/// full vocabulary (mirroring `types/capabilities.rs`), so growing the corpus
/// beyond Console programs is a manifest DATA change, not a compiler edit.
/// Surfaces with no capability implication (e.g. structural tags used by the
/// representation receipts) map to None.
fn surface_capability(surface: &str) -> Option<&'static str> {
    match surface {
        "stdout" | "stdin" | "console" => Some("Console"),
        "filesystem" => Some("FileSystem"),
        "network" => Some("Network"),
        "process" => Some("Process"),
        "environment" => Some("Environment"),
        "clock" => Some("Clock"),
        "foreign" => Some("Foreign"),
        "gpu" => Some("Gpu"),
        _ => None,
    }
}

/// The capability facts RE-DERIVED from corpus program SOURCE through the real
/// type checker. This is what makes the corpus capability gate a verifier that
/// can FAIL: the stored `declared_effects` / `observed_capabilities` /
/// `capability_gate` fields are compared against a fresh derivation, not merely
/// echoed back from the manifest (an author-supplied "passed" stamp that verify
/// only string-compares is a self-confirming loop and proves nothing).
struct DerivedCorpusCapabilities {
    /// Union of `~ Effect` declarations across every corpus program function.
    declared: Vec<String>,
    /// Union of checker-observed capability names across every corpus program.
    observed: Vec<String>,
    /// Checker-observed capability set PER PROGRAM (id, capabilities). Kept
    /// alongside the unions so the manifest cross-check can be per-program: a
    /// union-only comparison cannot see one program's surface entry deleted
    /// while another program still contributes the same capability.
    per_program: Vec<(String, BTreeSet<String>)>,
}

/// Run the actual check pipeline over every corpus program and union the
/// resulting effect/capability facts. Fails when any program no longer checks
/// cleanly (a program whose capability surface cannot be derived cannot back a
/// capability claim).
fn derive_corpus_capabilities(
    corpus_root: &Path,
    manifest: &SemanticCorpusManifest,
) -> Result<DerivedCorpusCapabilities, i32> {
    let mut declared = BTreeSet::new();
    let mut observed = BTreeSet::new();
    let mut per_program = Vec::new();
    for program in &manifest.programs {
        let path = corpus_root.join(&program.path);
        let outcome = run_check(&path)?;
        if !outcome.parse_errors.is_empty() || !outcome.type_errors.is_empty() {
            eprintln!(
                "corpus capability derivation failed: program '{}' does not check cleanly",
                program.id
            );
            return Err(1);
        }
        let mut program_observed = BTreeSet::new();
        for summary in &outcome.function_summaries {
            for effect in &summary.declared_effects {
                declared.insert(effect.clone());
            }
            for capability in summary.observed_capabilities.keys() {
                observed.insert(capability.clone());
                program_observed.insert(capability.clone());
            }
        }
        per_program.push((program.id.clone(), program_observed));
    }
    Ok(DerivedCorpusCapabilities {
        declared: declared.into_iter().collect(),
        observed: observed.into_iter().collect(),
        per_program,
    })
}

/// Cross-check the checker derivation against the manifest's declared surfaces
/// PER PROGRAM: every capability a program's source observes must be declared
/// by one of that program's manifest surfaces, and every capability-bearing
/// surface must be backed by the source actually observing that capability.
/// Runs once per corpus-verify invocation (it relates the manifest to the
/// derivation, not to any single receipt).
fn verify_manifest_surfaces_match_derivation(
    manifest: &SemanticCorpusManifest,
    derived: &DerivedCorpusCapabilities,
) -> Result<(), i32> {
    for (program, (derived_id, program_observed)) in
        manifest.programs.iter().zip(derived.per_program.iter())
    {
        debug_assert_eq!(&program.id, derived_id);
        let surface_caps: BTreeSet<String> = program
            .surfaces
            .iter()
            .filter_map(|surface| surface_capability(surface).map(str::to_string))
            .collect();
        if surface_caps != *program_observed {
            eprintln!(
                "corpus manifest surface drift for program '{}': manifest surfaces imply capabilities {:?}, checker derives {:?} (the surface->capability map lives in surface_capability(); extend it when a new capability class joins the corpus)",
                program.id, surface_caps, program_observed
            );
            return Err(1);
        }
    }
    Ok(())
}

fn apply_capability_receipt_metadata(
    receipt: &mut CorpusExecutionReceipt,
    derived: &DerivedCorpusCapabilities,
) {
    // Stamp the DERIVED facts (from the checker over program source), not a
    // manifest echo. The gate is "passed" only on this path, which is reached
    // only after `derive_corpus_capabilities` succeeded.
    receipt.declared_effects = derived.declared.clone();
    receipt.observed_capabilities = derived.observed.clone();
    receipt.capability_gate = Some("passed".to_string());
    receipt.capability_gate_test =
        Some("cargo test --manifest-path compiler/Cargo.toml capability --quiet".to_string());
}

fn refresh_c_receipt_from_manifest(
    mut receipt: CorpusExecutionReceipt,
    manifest: &SemanticCorpusManifest,
    derived: &DerivedCorpusCapabilities,
    passed: usize,
) -> CorpusExecutionReceipt {
    receipt.command = C_RECEIPT_COMMAND.to_string();
    receipt.execution_mode = Some("sequential-portable-lf".to_string());
    receipt.verified_at = Some(current_unix_verified_at());
    receipt.verification_command = Some(C_RECEIPT_VERIFICATION_COMMAND.to_string());
    receipt.result.passed = passed;
    receipt.result.failed = 0;
    receipt.result.ignored = 0;
    receipt.programs = manifest
        .programs
        .iter()
        .map(|program| CorpusExecutionProgram {
            id: program.id.clone(),
            path: format!("../{}", program.path),
            expected_stdout: program.expected_stdout.clone(),
        })
        .collect();
    receipt.notes = vec![
        format!(
            "Sequential buildc run checks matched manifest stdout for all {} programs.",
            manifest.programs.len()
        ),
        "Each program was rerun with --stdio-mode portable-lf and compared against the manifest LF stdout bytes.".to_string(),
    ];
    apply_capability_receipt_metadata(&mut receipt, derived);
    receipt
}

fn validate_rust_receipt_manifest_contract(
    corpus_root: &Path,
    manifest: &SemanticCorpusManifest,
) -> Result<(), i32> {
    let mut ids = BTreeSet::new();
    for program in &manifest.programs {
        if program.id.trim().is_empty() {
            eprintln!("semantic corpus program id must be non-empty");
            return Err(1);
        }
        if !ids.insert(program.id.as_str()) {
            eprintln!("duplicate semantic corpus program id {}", program.id);
            return Err(1);
        }
        if !program.path.starts_with("programs/") || program.path.contains("..") {
            eprintln!(
                "semantic corpus path {} should live under programs/",
                program.path
            );
            return Err(1);
        }
        if !corpus_root.join(&program.path).is_file() {
            eprintln!(
                "semantic corpus program {} should exist",
                corpus_root.join(&program.path).display()
            );
            return Err(1);
        }
        if program.expected_stdout.is_empty() || !program.expected_stdout.ends_with('\n') {
            eprintln!(
                "semantic corpus program {} should declare newline-terminated stdout",
                program.id
            );
            return Err(1);
        }
        if program.surfaces.is_empty()
            || !program.surfaces.iter().any(|surface| surface == "stdout")
        {
            eprintln!(
                "semantic corpus program {} should declare stdout surface",
                program.id
            );
            return Err(1);
        }
    }
    Ok(())
}

fn verify_rust_corpus_stdout(
    corpus_root: &Path,
    manifest: &SemanticCorpusManifest,
    rustc_path: &str,
) -> Result<usize, i32> {
    for program in &manifest.programs {
        let program_path = corpus_root.join(&program.path);
        let captured = compile_and_capture_rust_run(&program_path, &[], rustc_path)?;
        if captured.exit_code != 0 {
            eprintln!(
                "rust semantic corpus program {} failed with exit code {}\nstdout:\n{}\nstderr:\n{}",
                program.id,
                captured.exit_code,
                String::from_utf8_lossy(&captured.stdout_bytes),
                String::from_utf8_lossy(&captured.stderr_bytes)
            );
            return Err(1);
        }
        let stdout = String::from_utf8_lossy(&captured.stdout_bytes).into_owned();
        if stdout != program.expected_stdout {
            eprintln!(
                "rust semantic corpus stdout drift for {}\nexpected:\n{:?}\nactual:\n{:?}",
                program.id, program.expected_stdout, stdout
            );
            return Err(1);
        }
        if !captured.stderr_bytes.is_empty() {
            eprintln!(
                "rust semantic corpus stderr drift for {}\nstderr:\n{}",
                program.id,
                String::from_utf8_lossy(&captured.stderr_bytes)
            );
            return Err(1);
        }
    }
    Ok(manifest.programs.len() + 1)
}

fn refresh_rust_receipt_from_manifest(
    mut receipt: CorpusExecutionReceipt,
    manifest: &SemanticCorpusManifest,
    derived: &DerivedCorpusCapabilities,
    passed: usize,
    rustc_version: &str,
) -> CorpusExecutionReceipt {
    receipt.command = RUST_RECEIPT_COMMAND.to_string();
    receipt.verification_command = Some(receipt.command.clone());
    receipt.verified_at = Some(current_unix_verified_at());
    receipt.result.passed = passed;
    receipt.result.failed = 0;
    receipt.result.ignored = 0;
    receipt.programs = manifest
        .programs
        .iter()
        .map(|program| CorpusExecutionProgram {
            id: program.id.clone(),
            path: format!("../{}", program.path),
            expected_stdout: program.expected_stdout.clone(),
        })
        .collect();
    receipt.notes = vec![
        format!(
            "Refreshed by running each manifest program through the Rust backend and rustc ({rustc_version})."
        ),
        "Result.passed counts the manifest contract check plus one executable Rust run per manifest program.".to_string(),
    ];
    apply_capability_receipt_metadata(&mut receipt, derived);
    receipt
}

fn verify_receipt(
    label: &str,
    receipt: &CorpusExecutionReceipt,
    manifest: &SemanticCorpusManifest,
    derived: &DerivedCorpusCapabilities,
    expected_passed: usize,
) -> Result<(), i32> {
    if receipt.backend != label {
        eprintln!(
            "{} receipt backend mismatch: expected '{}', found '{}'",
            label, label, receipt.backend
        );
        return Err(1);
    }
    if receipt.result.failed != 0 || receipt.result.ignored != 0 {
        eprintln!(
            "{} receipt is not clean: {} failed, {} ignored",
            label, receipt.result.failed, receipt.result.ignored
        );
        return Err(1);
    }
    if receipt.result.passed != expected_passed {
        eprintln!(
            "{} receipt pass count mismatch: expected {}, found {}",
            label, expected_passed, receipt.result.passed
        );
        return Err(1);
    }
    if receipt.programs.len() != manifest.programs.len() {
        eprintln!(
            "{} receipt program count mismatch: expected {}, found {}",
            label,
            manifest.programs.len(),
            receipt.programs.len()
        );
        return Err(1);
    }
    if label == "c" {
        let expected_mode = Some("sequential-portable-lf");
        if receipt.execution_mode.as_deref() != expected_mode {
            eprintln!(
                "c receipt execution mode drift: expected {:?}, found {:?}",
                expected_mode, receipt.execution_mode
            );
            return Err(1);
        }
        if receipt.command != C_RECEIPT_COMMAND {
            eprintln!("c receipt command drift");
            return Err(1);
        }
        verify_unix_verified_at(label, receipt.verified_at.as_deref())?;
        if receipt.verification_command.as_deref() != Some(C_RECEIPT_VERIFICATION_COMMAND) {
            eprintln!("c receipt verification metadata drift: missing verification_command");
            return Err(1);
        }
    }
    if label == "rust" {
        if receipt.command != RUST_RECEIPT_COMMAND {
            eprintln!("rust receipt command drift");
            return Err(1);
        }
        verify_unix_verified_at(label, receipt.verified_at.as_deref())?;
        if receipt.verification_command.as_deref() != Some(RUST_RECEIPT_COMMAND) {
            eprintln!("rust receipt verification metadata drift: missing verification_command");
            return Err(1);
        }
    }

    for (manifest_program, receipt_program) in manifest.programs.iter().zip(receipt.programs.iter())
    {
        let receipt_path = receipt_program.path.trim_start_matches("../");
        if receipt_program.id != manifest_program.id
            || receipt_path != manifest_program.path
            || receipt_program.expected_stdout != manifest_program.expected_stdout
        {
            eprintln!(
                "{} receipt drift for program '{}'",
                label, manifest_program.id
            );
            return Err(1);
        }
    }

    // The stored capability facts must match a FRESH derivation from program
    // source through the type checker (computed once per corpus-verify run by
    // `derive_corpus_capabilities`). This is genuine re-derivation: editing the
    // stored fields OR changing a program's capability surface makes it fail.
    // Previously this block compared the stored fields against a manifest echo
    // and an unconditional "passed" stamp, which could not fail for a receipt
    // produced by the writer: a self-confirming loop.
    if receipt.declared_effects != derived.declared
        || receipt.observed_capabilities != derived.observed
        || receipt.capability_gate.as_deref() != Some("passed")
        || receipt.capability_gate_test.as_deref()
            != Some("cargo test --manifest-path compiler/Cargo.toml capability --quiet")
    {
        eprintln!(
            "{} receipt capability metadata drift: stored declared={:?} observed={:?}, checker-derived declared={:?} observed={:?}",
            label,
            receipt.declared_effects,
            receipt.observed_capabilities,
            derived.declared,
            derived.observed
        );
        if label == "rust" {
            // The rust execution receipt is refreshed by an explicit command,
            // and its capability fields are additionally pinned by unit tests.
            // Say so, or a legitimate capability-surface change dead-ends here
            // with no path forward.
            eprintln!(
                "note: refresh the rust execution receipt with `buildc corpus refresh-rust-receipt --root <semantic-corpus>` and update the pinned assertions in compiler/src/codegen/backend/rust.rs alongside any legitimate capability change"
            );
        }
        return Err(1);
    }

    Ok(())
}

fn validate_substrate_receipt(
    corpus_root: &Path,
    receipt: &SubstrateReceipt,
    manifest: &SemanticCorpusManifest,
) -> Result<(), String> {
    if receipt.schema != "buildlang-substrate-receipt/v0" {
        return Err(format!(
            "substrate receipt has unsupported schema '{}'",
            receipt.schema
        ));
    }
    if receipt.compiler != "buildc" {
        return Err(format!(
            "substrate compiler mismatch: expected 'buildc', found '{}'",
            receipt.compiler
        ));
    }
    if receipt.language != "buildlang" {
        return Err(format!(
            "substrate language mismatch: expected 'buildlang', found '{}'",
            receipt.language
        ));
    }
    validate_non_empty(&receipt.receipt_id, "receipt_id")?;
    validate_non_empty(&receipt.created_at, "created_at")?;

    if receipt.source_set.kind != "semantic-corpus" {
        return Err(format!(
            "substrate source_set.kind mismatch: expected 'semantic-corpus', found '{}'",
            receipt.source_set.kind
        ));
    }
    let manifest_path = validate_substrate_path(
        corpus_root,
        &receipt.source_set.manifest,
        "source_set.manifest",
    )?;
    let expected_manifest_path =
        corpus_root
            .join("manifest.json")
            .canonicalize()
            .map_err(|err| {
                format!(
            "substrate source_set.manifest failed to canonicalize expected manifest {}: {err}",
            corpus_root.join("manifest.json").display()
        )
            })?;
    if manifest_path != expected_manifest_path {
        return Err(format!(
            "substrate source_set.manifest must point at manifest.json, found {}",
            receipt.source_set.manifest
        ));
    }
    if receipt.source_set.program_count != manifest.programs.len() {
        return Err(format!(
            "substrate source_set.program_count mismatch: expected {}, found {}",
            manifest.programs.len(),
            receipt.source_set.program_count
        ));
    }

    if receipt.semantic_surface.check_receipt_schema != "buildlang-check-receipt/v1" {
        return Err(format!(
            "substrate semantic_surface.check_receipt_schema mismatch: found '{}'",
            receipt.semantic_surface.check_receipt_schema
        ));
    }
    if !receipt.semantic_surface.requires_source_digest {
        return Err("substrate semantic_surface.requires_source_digest must be true".to_string());
    }
    if !receipt.semantic_surface.requires_input_graph_digest {
        return Err(
            "substrate semantic_surface.requires_input_graph_digest must be true".to_string(),
        );
    }
    for required in [
        "declared_effects",
        "observed_capabilities",
        "propagated_effects",
    ] {
        if !receipt
            .semantic_surface
            .effect_surfaces
            .iter()
            .any(|surface| surface == required)
        {
            return Err(format!(
                "substrate semantic_surface.effect_surfaces missing {required}"
            ));
        }
    }

    if receipt.execution_surface.is_empty() {
        return Err("substrate execution_surface must not be empty".to_string());
    }
    for required in ["c", "rust", "spirv"] {
        if !receipt.execution_surface.contains_key(required) {
            return Err(format!(
                "substrate execution_surface missing required target {required}"
            ));
        }
    }
    for (label, target) in &receipt.execution_surface {
        validate_non_empty(&target.target, &format!("execution_surface.{label}.target"))?;
        validate_non_empty(
            &target.maturity,
            &format!("execution_surface.{label}.maturity"),
        )?;
        validate_non_empty(
            &target.evidence_class,
            &format!("execution_surface.{label}.evidence_class"),
        )?;
        let unsupported_mir_policy = target
            .unsupported_mir_policy
            .as_deref()
            .map(str::trim)
            .unwrap_or_default();

        match label.as_str() {
            "c" => {
                if target.target != "c" {
                    return Err(format!(
                        "substrate execution_surface.c target mismatch: expected 'c', found '{}'",
                        target.target
                    ));
                }
                if target.maturity != "production-anchor" {
                    return Err(format!(
                        "substrate execution_surface.c maturity mismatch: expected 'production-anchor', found '{}'",
                        target.maturity
                    ));
                }
                let Some(relative_receipt) = target.receipt.as_deref() else {
                    return Err(
                        "substrate execution_surface.c is production-anchor but receipt is missing"
                            .to_string(),
                    );
                };
                let execution_receipt_path = validate_substrate_path(
                    corpus_root,
                    relative_receipt,
                    "execution_surface.c.receipt",
                )?;
                let execution_receipt: CorpusExecutionReceipt =
                    read_json_quiet(&execution_receipt_path)?;
                if execution_receipt.backend != "c" {
                    return Err(format!(
                        "substrate execution_surface.c.receipt backend mismatch: expected 'c', found '{}'",
                        execution_receipt.backend
                    ));
                }
                if !receipt_has_stdout_validator(&execution_receipt) {
                    return Err(
                        "substrate execution_surface.c production-anchor requires stdout assertion evidence"
                            .to_string(),
                    );
                }
                continue;
            }
            "rust" => {
                if target.target != "rust" {
                    return Err(format!(
                        "substrate execution_surface.rust target mismatch: expected 'rust', found '{}'",
                        target.target
                    ));
                }
                if target.maturity != "experimental-subset" {
                    return Err(format!(
                        "substrate execution_surface.rust maturity mismatch: expected 'experimental-subset', found '{}'",
                        target.maturity
                    ));
                }
                let Some(relative_receipt) = target.receipt.as_deref() else {
                    return Err(
                        "substrate execution_surface.rust experimental-subset requires receipt evidence"
                            .to_string(),
                    );
                };
                let execution_receipt_path = validate_substrate_path(
                    corpus_root,
                    relative_receipt,
                    "execution_surface.rust.receipt",
                )?;
                let execution_receipt: CorpusExecutionReceipt =
                    read_json_quiet(&execution_receipt_path)?;
                if execution_receipt.backend != "rust" {
                    return Err(format!(
                        "substrate execution_surface.rust.receipt backend mismatch: expected 'rust', found '{}'",
                        execution_receipt.backend
                    ));
                }
                if unsupported_mir_policy.is_empty() {
                    return Err(
                        "substrate execution_surface.rust unsupported_mir_policy must not be empty"
                            .to_string(),
                    );
                }
                continue;
            }
            "spirv" => {
                if target.target != "spirv" {
                    return Err(format!(
                        "substrate execution_surface.spirv target mismatch: expected 'spirv', found '{}'",
                        target.target
                    ));
                }
                if !target.maturity.starts_with("experimental") {
                    return Err(format!(
                        "substrate execution_surface.spirv maturity mismatch: expected experimental*, found '{}'",
                        target.maturity
                    ));
                }
                if target.status.as_deref() != Some("unverified")
                    && unsupported_mir_policy.is_empty()
                {
                    return Err(
                        "substrate execution_surface.spirv experimental target requires status=unverified or unsupported_mir_policy"
                            .to_string(),
                    );
                }
                continue;
            }
            _ => {}
        }

        match target.maturity.as_str() {
            "production-anchor" => {
                let Some(relative_receipt) = target.receipt.as_deref() else {
                    return Err(format!(
                        "substrate execution_surface.{label} is production-anchor but receipt is missing"
                    ));
                };
                let execution_receipt_path = validate_substrate_path(
                    corpus_root,
                    relative_receipt,
                    &format!("execution_surface.{label}.receipt"),
                )?;
                let execution_receipt: CorpusExecutionReceipt =
                    read_json_quiet(&execution_receipt_path)?;
                if execution_receipt.backend != target.target {
                    return Err(format!(
                        "substrate execution_surface.{label}.receipt backend mismatch: expected '{}', found '{}'",
                        target.target, execution_receipt.backend
                    ));
                }
                if !receipt_has_stdout_validator(&execution_receipt) {
                    return Err(format!(
                        "substrate execution_surface.{label} production-anchor requires stdout assertion evidence"
                    ));
                }
            }
            "experimental-subset" => {
                if target.receipt.is_none() && unsupported_mir_policy.is_empty() {
                    return Err(format!(
                        "substrate execution_surface.{label} experimental-subset requires receipt or unsupported_mir_policy"
                    ));
                }
                if let Some(relative_receipt) = target.receipt.as_deref() {
                    let execution_receipt_path = validate_substrate_path(
                        corpus_root,
                        relative_receipt,
                        &format!("execution_surface.{label}.receipt"),
                    )?;
                    let execution_receipt: CorpusExecutionReceipt =
                        read_json_quiet(&execution_receipt_path)?;
                    if execution_receipt.backend != target.target {
                        return Err(format!(
                            "substrate execution_surface.{label}.receipt backend mismatch: expected '{}', found '{}'",
                            target.target, execution_receipt.backend
                        ));
                    }
                }
            }
            maturity if maturity.starts_with("experimental") => {
                if target.status.as_deref() != Some("unverified")
                    && unsupported_mir_policy.is_empty()
                {
                    return Err(format!(
                        "substrate execution_surface.{label} experimental target requires status=unverified or unsupported_mir_policy"
                    ));
                }
            }
            other => {
                return Err(format!(
                    "substrate execution_surface.{label} has unknown maturity '{other}'"
                ));
            }
        }
    }

    validate_non_empty(
        &receipt.memory_surface.ownership_model,
        "memory_surface.ownership_model",
    )?;
    if receipt.memory_surface.known_gaps.is_empty() {
        return Err("substrate memory_surface.known_gaps must not be empty".to_string());
    }
    if receipt.memory_surface.verified_surfaces.is_empty() {
        return Err("substrate memory_surface.verified_surfaces must not be empty".to_string());
    }
    let memory_receipt_path = validate_substrate_path(
        corpus_root,
        &receipt.memory_surface.memory_receipt,
        "memory_surface.memory_receipt",
    )?;
    if memory_receipt_path
        != corpus_root
            .join("receipts")
            .join(MEMORY_LAYOUT_RECEIPT)
            .canonicalize()
            .map_err(|err| {
                format!(
                    "substrate memory_surface.memory_receipt failed to canonicalize expected receipt {}: {err}",
                    corpus_root
                        .join("receipts")
                        .join(MEMORY_LAYOUT_RECEIPT)
                        .display()
                )
            })?
    {
        return Err(format!(
            "substrate memory_surface.memory_receipt must point at receipts/{}, found {}",
            MEMORY_LAYOUT_RECEIPT, receipt.memory_surface.memory_receipt
        ));
    }

    if receipt.representation_surface.ir != "MIR" {
        return Err(format!(
            "substrate representation_surface.ir mismatch: expected 'MIR', found '{}'",
            receipt.representation_surface.ir
        ));
    }
    validate_non_empty(
        &receipt.representation_surface.fallback_policy,
        "representation_surface.fallback_policy",
    )?;
    validate_non_empty(
        &receipt.representation_surface.backend_maturity_descriptor,
        "representation_surface.backend_maturity_descriptor",
    )?;
    let representation_receipt_path = validate_substrate_path(
        corpus_root,
        &receipt.representation_surface.representation_receipt,
        "representation_surface.representation_receipt",
    )?;
    if representation_receipt_path
        != corpus_root
            .join("receipts")
            .join(MIR_REPRESENTATION_RECEIPT)
            .canonicalize()
            .map_err(|err| {
                format!(
                    "substrate representation_surface.representation_receipt failed to canonicalize expected receipt {}: {err}",
                    corpus_root
                        .join("receipts")
                        .join(MIR_REPRESENTATION_RECEIPT)
                        .display()
                )
            })?
    {
        return Err(format!(
            "substrate representation_surface.representation_receipt must point at receipts/{}, found {}",
            MIR_REPRESENTATION_RECEIPT,
            receipt.representation_surface.representation_receipt
        ));
    }

    if receipt.module_surface.resolver != "buildc source input resolver" {
        return Err(format!(
            "substrate module_surface.resolver mismatch: expected 'buildc source input resolver', found '{}'",
            receipt.module_surface.resolver
        ));
    }
    if receipt.module_surface.digest_anchor != "buildlang-check-receipt/v1 input_graph_digest" {
        return Err(format!(
            "substrate module_surface.digest_anchor mismatch: expected 'buildlang-check-receipt/v1 input_graph_digest', found '{}'",
            receipt.module_surface.digest_anchor
        ));
    }
    if receipt.module_surface.known_gaps.is_empty() {
        return Err("substrate module_surface.known_gaps must not be empty".to_string());
    }
    let module_receipt_path = validate_substrate_path(
        corpus_root,
        &receipt.module_surface.module_receipt,
        "module_surface.module_receipt",
    )?;
    if module_receipt_path
        != corpus_root
            .join("receipts")
            .join(MODULE_GRAPH_RECEIPT)
            .canonicalize()
            .map_err(|err| {
                format!(
                    "substrate module_surface.module_receipt failed to canonicalize expected receipt {}: {err}",
                    corpus_root
                        .join("receipts")
                        .join(MODULE_GRAPH_RECEIPT)
                        .display()
                )
            })?
    {
        return Err(format!(
            "substrate module_surface.module_receipt must point at receipts/{}, found {}",
            MODULE_GRAPH_RECEIPT, receipt.module_surface.module_receipt
        ));
    }

    if receipt.symbol_surface.source != "AST" {
        return Err(format!(
            "substrate symbol_surface.source mismatch: expected 'AST', found '{}'",
            receipt.symbol_surface.source
        ));
    }
    if receipt.symbol_surface.representation != "MIR" {
        return Err(format!(
            "substrate symbol_surface.representation mismatch: expected 'MIR', found '{}'",
            receipt.symbol_surface.representation
        ));
    }
    if receipt.symbol_surface.effect_anchor != "buildlang-check-receipt/v1" {
        return Err(format!(
            "substrate symbol_surface.effect_anchor mismatch: expected 'buildlang-check-receipt/v1', found '{}'",
            receipt.symbol_surface.effect_anchor
        ));
    }
    if receipt.symbol_surface.known_gaps.is_empty() {
        return Err("substrate symbol_surface.known_gaps must not be empty".to_string());
    }
    let symbol_receipt_path = validate_substrate_path(
        corpus_root,
        &receipt.symbol_surface.symbol_receipt,
        "symbol_surface.symbol_receipt",
    )?;
    if symbol_receipt_path
        != corpus_root
            .join("receipts")
            .join(SYMBOL_GRAPH_RECEIPT)
            .canonicalize()
            .map_err(|err| {
                format!(
                    "substrate symbol_surface.symbol_receipt failed to canonicalize expected receipt {}: {err}",
                    corpus_root
                        .join("receipts")
                        .join(SYMBOL_GRAPH_RECEIPT)
                        .display()
                )
            })?
    {
        return Err(format!(
            "substrate symbol_surface.symbol_receipt must point at receipts/{}, found {}",
            SYMBOL_GRAPH_RECEIPT, receipt.symbol_surface.symbol_receipt
        ));
    }

    if receipt.lsp_surface.protocol != "LSP JSON-RPC over stdio" {
        return Err(format!(
            "substrate lsp_surface.protocol mismatch: expected 'LSP JSON-RPC over stdio', found '{}'",
            receipt.lsp_surface.protocol
        ));
    }
    if receipt.lsp_surface.dispatch != "buildc lsp raw message dispatch" {
        return Err(format!(
            "substrate lsp_surface.dispatch mismatch: expected 'buildc lsp raw message dispatch', found '{}'",
            receipt.lsp_surface.dispatch
        ));
    }
    if receipt.lsp_surface.request_parser != "serde_json structural JSON-RPC parser" {
        return Err(format!(
            "substrate lsp_surface.request_parser mismatch: expected 'serde_json structural JSON-RPC parser', found '{}'",
            receipt.lsp_surface.request_parser
        ));
    }
    if receipt.lsp_surface.known_gaps.is_empty() {
        return Err("substrate lsp_surface.known_gaps must not be empty".to_string());
    }
    let lsp_receipt_path = validate_substrate_path(
        corpus_root,
        &receipt.lsp_surface.lsp_receipt,
        "lsp_surface.lsp_receipt",
    )?;
    if lsp_receipt_path
        != corpus_root
            .join("receipts")
            .join(LSP_DISPATCH_RECEIPT)
            .canonicalize()
            .map_err(|err| {
                format!(
                    "substrate lsp_surface.lsp_receipt failed to canonicalize expected receipt {}: {err}",
                    corpus_root
                        .join("receipts")
                        .join(LSP_DISPATCH_RECEIPT)
                        .display()
                )
            })?
    {
        return Err(format!(
            "substrate lsp_surface.lsp_receipt must point at receipts/{}, found {}",
            LSP_DISPATCH_RECEIPT, receipt.lsp_surface.lsp_receipt
        ));
    }

    if receipt.evidence_surface.commands.is_empty() {
        return Err("substrate evidence_surface.commands must not be empty".to_string());
    }
    if !receipt
        .evidence_surface
        .commands
        .iter()
        .all(|command| !command.trim().is_empty())
    {
        return Err(
            "substrate evidence_surface.commands must contain only non-empty commands".to_string(),
        );
    }

    Ok(())
}

fn verify_substrate_receipt(
    corpus_root: &Path,
    receipt: &SubstrateReceipt,
    manifest: &SemanticCorpusManifest,
) -> Result<(), i32> {
    validate_substrate_receipt(corpus_root, receipt, manifest).map_err(|message| {
        eprintln!("{message}");
        1
    })
}

fn substrate_invalid_rows() -> Vec<String> {
    vec!["  receipt   invalid  run buildc corpus verify for details".to_string()]
}

fn substrate_missing_rows() -> Vec<String> {
    vec!["  receipt   missing  run buildc corpus verify from a repository checkout".to_string()]
}

fn substrate_target<'a>(
    receipt: &'a SubstrateReceipt,
    target: &str,
) -> Result<&'a SubstrateExecutionTarget, ()> {
    receipt.execution_surface.get(target).ok_or(())
}

fn substrate_evidence_rows(corpus_root: Option<&Path>) -> Vec<String> {
    let Some(corpus_root) = corpus_root else {
        return substrate_missing_rows();
    };
    let manifest_path = corpus_root.join("manifest.json");
    let substrate_receipt_path = corpus_root
        .join("receipts")
        .join("substrate-semantic-corpus-2026-06-18.json");

    if !manifest_path.is_file() || !substrate_receipt_path.is_file() {
        return substrate_missing_rows();
    }

    let manifest: SemanticCorpusManifest = match read_json_quiet(&manifest_path) {
        Ok(manifest) => manifest,
        Err(_) => return substrate_invalid_rows(),
    };
    let receipt: SubstrateReceipt = match read_json_quiet(&substrate_receipt_path) {
        Ok(receipt) => receipt,
        Err(_) => return substrate_invalid_rows(),
    };

    if validate_substrate_receipt(corpus_root, &receipt, &manifest).is_err() {
        return substrate_invalid_rows();
    }

    let Ok(c_target) = substrate_target(&receipt, "c") else {
        return substrate_invalid_rows();
    };
    let Ok(rust_target) = substrate_target(&receipt, "rust") else {
        return substrate_invalid_rows();
    };
    let Ok(spirv_target) = substrate_target(&receipt, "spirv") else {
        return substrate_invalid_rows();
    };

    let c_status = match c_target.maturity.as_str() {
        "production-anchor" => "anchor",
        _ => return substrate_invalid_rows(),
    };
    let rust_status = match rust_target.maturity.as_str() {
        "experimental-subset" => "subset",
        _ => return substrate_invalid_rows(),
    };
    let spirv_status = if spirv_target.status.as_deref() == Some("unverified")
        || !spirv_target
            .unsupported_mir_policy
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .is_empty()
    {
        "unverified"
    } else {
        return substrate_invalid_rows();
    };

    vec![
        format!("  receipt   ok       {}", receipt.schema),
        format!(
            "  corpus    ok       {} semantic program(s)",
            manifest.programs.len()
        ),
        format!("  c         {c_status}   production execution evidence"),
        format!("  rust      {rust_status}   experimental executable subset"),
        format!("  spirv     {spirv_status} explicit unsupported-MIR posture"),
        format!(
            "  memory    partial  {} verified surface(s), {} known gap(s)",
            receipt.memory_surface.verified_surfaces.len(),
            receipt.memory_surface.known_gaps.len()
        ),
        format!(
            "  repr      {}      fallback policy recorded",
            receipt.representation_surface.ir
        ),
    ]
}

fn verify_c_corpus_stdout(
    corpus_root: &Path,
    manifest: &SemanticCorpusManifest,
) -> Result<usize, i32> {
    let buildc = std::env::current_exe().map_err(|err| {
        eprintln!("failed to locate current buildc executable: {}", err);
        1
    })?;

    for program in &manifest.programs {
        let program_path = corpus_root.join(&program.path);
        let output = std::process::Command::new(&buildc)
            .arg("run")
            .arg(&program_path)
            .arg("--stdio-mode")
            .arg("portable-lf")
            .output()
            .map_err(|err| {
                eprintln!(
                    "failed to run semantic corpus program {}: {}",
                    program.id, err
                );
                1
            })?;

        if !output.status.success() {
            eprintln!(
                "semantic corpus program {} failed\nstdout:\n{}\nstderr:\n{}",
                program.id,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Err(1);
        }

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if stdout != program.expected_stdout {
            eprintln!(
                "semantic corpus stdout drift for {}\nexpected:\n{:?}\nactual:\n{:?}",
                program.id, program.expected_stdout, stdout
            );
            return Err(1);
        }
    }

    Ok(manifest.programs.len())
}

fn cmd_lex(file: &PathBuf, verbose: bool) -> Result<(), i32> {
    let source = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("Error reading file '{}': {}", file.display(), e);
        1
    })?;

    // Expand `include!("path")` directives
    let lex_base = file.parent().unwrap_or(Path::new("."));
    let source = preprocess_includes(&source, lex_base)?;

    let source_file = SourceFile::new(file.to_string_lossy(), source);
    let mut lexer = Lexer::new(&source_file);

    let tokens = lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error: {}", e);
        1
    })?;

    for token in &tokens {
        if verbose {
            let (start, end) = source_file.span_to_positions(token.span);
            let text = source_file.slice(token.span);
            println!(
                "{:4}:{:<3} - {:4}:{:<3}  {:20} {:?}",
                start.line,
                start.column,
                end.line,
                end.column,
                format!("{}", token.kind),
                text
            );
        } else {
            println!("{}", token.kind);
        }
    }

    println!("\nTotal: {} tokens", tokens.len());
    Ok(())
}

fn cmd_mir(command: MirCommands) -> Result<(), i32> {
    match command {
        MirCommands::Emit { file, output } => cmd_mir_emit(&file, output.as_deref()),
        MirCommands::Load { file } => cmd_mir_load(&file),
    }
}

fn cmd_mir_emit(file: &Path, output: Option<&Path>) -> Result<(), i32> {
    let lowered = mir_representation::lower_program_to_mir(file).map_err(|message| {
        eprintln!("{message}");
        1
    })?;
    let envelope = buildlang::codegen::MirModuleEnvelope::wrap(&lowered.module);

    if let Some(path) = output {
        write_json(path, &envelope)?;
        println!("Wrote {} MIR to {}", envelope.schema, path.display());
    } else {
        let json = envelope.to_json_pretty().map_err(|err| {
            eprintln!("failed to serialize MIR: {err}");
            1
        })?;
        println!("{json}");
    }
    Ok(())
}

fn cmd_mir_load(file: &Path) -> Result<(), i32> {
    let json = std::fs::read_to_string(file).map_err(|err| {
        eprintln!("Error reading file '{}': {}", file.display(), err);
        1
    })?;
    let envelope = buildlang::codegen::MirModuleEnvelope::from_json(&json).map_err(|message| {
        eprintln!("{message}");
        1
    })?;

    let module = &envelope.module;
    let digest = mir_representation::digest_mir_module(module);
    let defined = module
        .functions
        .iter()
        .filter(|function| !function.is_declaration())
        .count();
    println!("schema: {}", envelope.schema);
    println!("module: {}", module.name);
    println!("mir_digest: {}:{}", digest.algorithm, digest.hex);
    println!(
        "functions: {} ({} defined, {} declarations)",
        module.functions.len(),
        defined,
        module.functions.len() - defined,
    );
    println!("types: {}", module.types.len());
    println!("globals: {}", module.globals.len());
    println!("strings: {}", module.strings.len());
    println!("externals: {}", module.externals.len());
    Ok(())
}

fn cmd_bdf(command: BdfCommands) -> Result<(), i32> {
    match command {
        BdfCommands::Encode { input, output } => cmd_bdf_encode(&input, output.as_deref()),
        BdfCommands::Decode { input, output } => cmd_bdf_decode(&input, output.as_deref()),
        BdfCommands::Validate { file } => cmd_bdf_validate(&file),
        BdfCommands::FromFlagshipAction { input, output } => {
            cmd_bdf_from_flagship_action(&input, output.as_deref())
        }
        BdfCommands::ToFlagshipAction { input, output } => {
            cmd_bdf_to_flagship_action(&input, output.as_deref())
        }
    }
}

fn cmd_bdf_encode(input: &Path, output: Option<&Path>) -> Result<(), i32> {
    use buildlang::bdf::BdfValue;

    let json = std::fs::read_to_string(input).map_err(|err| {
        eprintln!("Error reading file '{}': {}", input.display(), err);
        1
    })?;
    let value = BdfValue::from_json(&json).map_err(|err| {
        eprintln!("Error parsing BDF JSON '{}': {}", input.display(), err);
        1
    })?;
    let bytes = value.to_bytes();

    if let Some(path) = output {
        std::fs::write(path, &bytes).map_err(|err| {
            eprintln!("Error writing '{}': {}", path.display(), err);
            1
        })?;
        let digest = buildlang::bdf::payload_digest_hex(&value);
        println!(
            "Wrote {} byte(s) of {} to {} (sha256:{})",
            bytes.len(),
            buildlang::bdf::BDF_VALUE_SCHEMA,
            path.display(),
            digest
        );
    } else {
        write_stdout_bytes(&bytes)?;
    }
    Ok(())
}

fn cmd_bdf_decode(input: &Path, output: Option<&Path>) -> Result<(), i32> {
    use buildlang::bdf::BdfValue;

    let bytes = std::fs::read(input).map_err(|err| {
        eprintln!("Error reading file '{}': {}", input.display(), err);
        1
    })?;
    let value = BdfValue::from_bytes(&bytes).map_err(|err| {
        eprintln!("Error decoding BDF binary '{}': {}", input.display(), err);
        1
    })?;
    let json = value.to_json_pretty().map_err(|err| {
        eprintln!("Error serializing BDF JSON: {}", err);
        1
    })?;

    if let Some(path) = output {
        std::fs::write(path, format!("{json}\n")).map_err(|err| {
            eprintln!("Error writing '{}': {}", path.display(), err);
            1
        })?;
        println!("Wrote BDF JSON projection to {}", path.display());
    } else {
        println!("{json}");
    }
    Ok(())
}

fn cmd_bdf_validate(file: &Path) -> Result<(), i32> {
    use buildlang::bdf::{BdfValue, BDF_MAGIC, BDF_VALUE_SCHEMA};

    let bytes = std::fs::read(file).map_err(|err| {
        eprintln!("Error reading file '{}': {}", file.display(), err);
        1
    })?;

    // Auto-detect: a binary value stream begins with the BDF magic; otherwise
    // treat the file as the JSON projection.
    let is_binary = bytes.len() >= BDF_MAGIC.len() && bytes[..BDF_MAGIC.len()] == BDF_MAGIC;
    let (form, value) = if is_binary {
        let value = BdfValue::from_bytes(&bytes).map_err(|err| {
            eprintln!(
                "Error: '{}' is not valid BDF binary: {}",
                file.display(),
                err
            );
            1
        })?;
        ("binary", value)
    } else {
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            eprintln!(
                "Error: '{}' is neither BDF binary nor UTF-8 JSON",
                file.display()
            );
            1
        })?;
        let value = BdfValue::from_json(text).map_err(|err| {
            eprintln!("Error: '{}' is not valid BDF JSON: {}", file.display(), err);
            1
        })?;
        ("json", value)
    };

    let digest = buildlang::bdf::payload_digest_hex(&value);
    println!("schema: {BDF_VALUE_SCHEMA}");
    println!("form: {form}");
    println!("kind: {}", bdf_value_kind(&value));
    println!("canonical_bytes: {}", value.to_bytes().len());
    println!("payload_digest: sha256:{digest}");
    println!("status: valid");
    Ok(())
}

fn cmd_bdf_from_flagship_action(input: &Path, output: Option<&Path>) -> Result<(), i32> {
    let json = std::fs::read_to_string(input).map_err(|err| {
        eprintln!("Error reading file '{}': {}", input.display(), err);
        1
    })?;
    let message = buildlang::bdf::flagship_action_to_bdf(&json).map_err(|err| {
        eprintln!(
            "Error bridging flagship-action '{}': {}",
            input.display(),
            err
        );
        1
    })?;
    let bytes = message.to_bytes();

    if let Some(path) = output {
        std::fs::write(path, &bytes).map_err(|err| {
            eprintln!("Error writing '{}': {}", path.display(), err);
            1
        })?;
        println!(
            "Wrote {} byte(s) of {} to {} (payload sha256:{})",
            bytes.len(),
            buildlang::bdf::BDF_MESSAGE_SCHEMA,
            path.display(),
            message.receipt.sha256
        );
    } else {
        write_stdout_bytes(&bytes)?;
    }
    Ok(())
}

fn cmd_bdf_to_flagship_action(input: &Path, output: Option<&Path>) -> Result<(), i32> {
    let bytes = std::fs::read(input).map_err(|err| {
        eprintln!("Error reading file '{}': {}", input.display(), err);
        1
    })?;
    let message = buildlang::bdf::BdfMessage::from_bytes(&bytes).map_err(|err| {
        eprintln!("Error decoding BDF message '{}': {}", input.display(), err);
        1
    })?;
    let json = buildlang::bdf::bdf_to_flagship_action_pretty(&message).map_err(|err| {
        eprintln!(
            "Error reconstructing flagship-action JSON from '{}': {}",
            input.display(),
            err
        );
        1
    })?;

    if let Some(path) = output {
        std::fs::write(path, format!("{json}\n")).map_err(|err| {
            eprintln!("Error writing '{}': {}", path.display(), err);
            1
        })?;
        println!("Wrote flagship-action/v1 JSON to {}", path.display());
    } else {
        println!("{json}");
    }
    Ok(())
}

fn bdf_value_kind(value: &buildlang::bdf::BdfValue) -> &'static str {
    use buildlang::bdf::BdfValue;
    match value {
        BdfValue::Null => "null",
        BdfValue::Bool(_) => "bool",
        BdfValue::Int(_) => "int",
        BdfValue::Float(_) => "float",
        BdfValue::Str(_) => "str",
        BdfValue::Bytes(_) => "bytes",
        BdfValue::Array(_) => "array",
        BdfValue::Map(_) => "map",
    }
}

fn write_stdout_bytes(bytes: &[u8]) -> Result<(), i32> {
    use std::io::Write as _;
    std::io::stdout().write_all(bytes).map_err(|err| {
        eprintln!("Error writing to stdout: {}", err);
        1
    })?;
    Ok(())
}

fn cmd_parse(file: &PathBuf, json: bool) -> Result<(), i32> {
    // Read source file
    let source = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("Error reading file '{}': {}", file.display(), e);
        1
    })?;

    // Expand `include!("path")` directives
    let parse_base = file.parent().unwrap_or(Path::new("."));
    let source = preprocess_includes(&source, parse_base)?;

    let source_file = SourceFile::new(file.to_string_lossy(), source);

    // Tokenize
    let mut lexer = Lexer::new(&source_file);
    let tokens = lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error: {}", e);
        1
    })?;

    // Parse
    let mut parser = Parser::new(&source_file, tokens);
    let ast = parser.parse().map_err(|e| {
        eprintln!("Parse error: {}", e);
        // Print any accumulated errors
        for err in parser.errors() {
            eprintln!("  {}", err);
        }
        1
    })?;
    // The parser recovers from errors and still returns a module; a recovered
    // error is still an error, so `parse` fails instead of printing a partial AST.
    if !parser.errors().is_empty() {
        report_parse_errors(file, &source_file, parser.errors())?;
    }

    // Display AST
    if json {
        // JSON output using serde if available
        println!("{}", format_ast_json(&ast));
    } else {
        // Pretty print AST
        println!("=== Abstract Syntax Tree ===");
        println!("File: {}", file.display());
        println!("Items: {}", ast.items.len());
        println!();

        for (i, item) in ast.items.iter().enumerate() {
            println!("Item {}: {}", i + 1, item_kind_name(&item.kind));
            print_item_summary(item, 1);
        }
    }

    Ok(())
}

fn item_kind_name(kind: &buildlang::ast::ItemKind) -> &'static str {
    match kind {
        buildlang::ast::ItemKind::Function(_) => "Function",
        buildlang::ast::ItemKind::Struct(_) => "Struct",
        buildlang::ast::ItemKind::Enum(_) => "Enum",
        buildlang::ast::ItemKind::Trait(_) => "Trait",
        buildlang::ast::ItemKind::Impl(_) => "Impl",
        buildlang::ast::ItemKind::TypeAlias(_) => "TypeAlias",
        buildlang::ast::ItemKind::Const(_) => "Const",
        buildlang::ast::ItemKind::Static(_) => "Static",
        buildlang::ast::ItemKind::Mod(_) => "Mod",
        buildlang::ast::ItemKind::Use(_) => "Use",
        buildlang::ast::ItemKind::ExternCrate(_) => "ExternCrate",
        buildlang::ast::ItemKind::ExternBlock(_) => "ExternBlock",
        buildlang::ast::ItemKind::Macro(_) => "Macro",
        buildlang::ast::ItemKind::MacroRules(_) => "MacroRules",
        buildlang::ast::ItemKind::Effect(_) => "Effect",
    }
}

fn format_ast_json(ast: &Module) -> String {
    // Simple JSON representation
    let mut output = String::new();
    output.push_str("{\n");
    output.push_str(&format!("  \"items\": {},\n", ast.items.len()));
    output.push_str("  \"item_kinds\": [\n");
    for (i, item) in ast.items.iter().enumerate() {
        let comma = if i < ast.items.len() - 1 { "," } else { "" };
        output.push_str(&format!(
            "    \"{}\"{}\n",
            item_kind_name(&item.kind),
            comma
        ));
    }
    output.push_str("  ]\n");
    output.push_str("}\n");
    output
}

fn struct_field_count(fields: &buildlang::ast::StructFields) -> usize {
    match fields {
        buildlang::ast::StructFields::Named(f) => f.len(),
        buildlang::ast::StructFields::Tuple(f) => f.len(),
        buildlang::ast::StructFields::Unit => 0,
    }
}

fn print_item_summary(item: &buildlang::ast::Item, indent: usize) {
    let prefix = "  ".repeat(indent);
    match &item.kind {
        buildlang::ast::ItemKind::Function(f) => {
            println!("{}fn {}()", prefix, f.name.name);
            if let Some(ret) = &f.sig.return_ty {
                println!("{}  -> {:?}", prefix, ret);
            }
        }
        buildlang::ast::ItemKind::Struct(s) => {
            println!(
                "{}struct {} ({} fields)",
                prefix,
                s.name.name,
                struct_field_count(&s.fields)
            );
        }
        buildlang::ast::ItemKind::Enum(e) => {
            println!(
                "{}enum {} ({} variants)",
                prefix,
                e.name.name,
                e.variants.len()
            );
        }
        buildlang::ast::ItemKind::Trait(t) => {
            println!("{}trait {} ({} items)", prefix, t.name.name, t.items.len());
        }
        buildlang::ast::ItemKind::Impl(i) => {
            println!("{}impl ({} items)", prefix, i.items.len());
        }
        buildlang::ast::ItemKind::TypeAlias(t) => {
            println!("{}type {}", prefix, t.name.name);
        }
        buildlang::ast::ItemKind::Const(c) => {
            println!("{}const {}", prefix, c.name.name);
        }
        buildlang::ast::ItemKind::Static(s) => {
            println!("{}static {}", prefix, s.name.name);
        }
        buildlang::ast::ItemKind::Mod(m) => {
            println!("{}mod {}", prefix, m.name.name);
        }
        buildlang::ast::ItemKind::Use(u) => {
            println!("{}use {:?}", prefix, u.tree);
        }
        buildlang::ast::ItemKind::ExternCrate(e) => {
            println!("{}extern crate {}", prefix, e.name.name);
        }
        buildlang::ast::ItemKind::ExternBlock(e) => {
            println!(
                "{}extern \"{}\" ({} items)",
                prefix,
                e.abi.as_deref().unwrap_or("C"),
                e.items.len()
            );
        }
        buildlang::ast::ItemKind::Macro(m) => {
            println!("{}macro {:?}!", prefix, m.name.as_ref().map(|n| &n.name));
        }
        buildlang::ast::ItemKind::MacroRules(m) => {
            println!("{}macro_rules! {}", prefix, m.name.name);
        }
        buildlang::ast::ItemKind::Effect(e) => {
            println!("{}effect {}", prefix, e.name.name);
        }
    }
}

// =============================================================================
// INCLUDE PREPROCESSING (textual `include!("path")` expansion)
// =============================================================================

/// Maximum recursion depth for nested includes to prevent infinite loops.
const MAX_INCLUDE_DEPTH: usize = 10;

/// Preprocess `include!("path")` directives in source code.
///
/// This is a textual inclusion mechanism (like C's `#include`): the referenced
/// file's contents replace the `include!()` line.  Paths are resolved relative
/// to `base_dir` (typically the directory containing the current source file).
///
/// Features:
/// - Nested includes up to `MAX_INCLUDE_DEPTH` levels
/// - Double-inclusion guard: each canonical path is included at most once
/// - Graceful error reporting on missing files or depth overflow
fn preprocess_includes(source: &str, base_dir: &Path) -> Result<String, i32> {
    let mut included: HashSet<PathBuf> = HashSet::new();
    let mut ledger = None;
    preprocess_includes_inner(source, base_dir, 0, &mut included, &mut ledger)
}

fn preprocess_includes_recording_inputs(
    source: &str,
    base_dir: &Path,
    ledger: &mut InputDigestLedger,
) -> Result<String, i32> {
    let mut included: HashSet<PathBuf> = HashSet::new();
    let mut ledger = Some(ledger);
    preprocess_includes_inner(source, base_dir, 0, &mut included, &mut ledger)
}

fn preprocess_includes_inner(
    source: &str,
    base_dir: &Path,
    depth: usize,
    included: &mut HashSet<PathBuf>,
    ledger: &mut Option<&mut InputDigestLedger>,
) -> Result<String, i32> {
    if depth > MAX_INCLUDE_DEPTH {
        eprintln!(
            "Error: include depth exceeds {} - possible circular inclusion",
            MAX_INCLUDE_DEPTH
        );
        return Err(1);
    }

    let mut result = String::with_capacity(source.len());

    for line in source.lines() {
        let trimmed = line.trim();

        // Match: include!("some/path.bld");
        if let Some(path_str) = trimmed
            .strip_prefix("include!(\"")
            .and_then(|s| s.strip_suffix("\");"))
        {
            let full_path = base_dir.join(path_str);
            let canonical = full_path
                .canonicalize()
                .unwrap_or_else(|_| full_path.clone());

            // Double-inclusion guard
            if included.contains(&canonical) {
                // Already included - skip silently
                result.push_str("// [include already loaded: ");
                result.push_str(path_str);
                result.push_str("]\n");
                continue;
            }

            if full_path.exists() {
                let bytes = std::fs::read(&full_path).map_err(|e| {
                    eprintln!("Error reading include '{}': {}", full_path.display(), e);
                    1
                })?;
                if let Some(ledger) = ledger.as_deref_mut() {
                    ledger.record("include", &full_path, &bytes);
                }
                let contents = String::from_utf8(bytes).map_err(|e| {
                    eprintln!("Error reading include '{}': {}", full_path.display(), e);
                    1
                })?;

                included.insert(canonical);

                // Recursively expand includes in the included file
                let inc_dir = full_path.parent().unwrap_or(base_dir);
                let expanded =
                    preprocess_includes_inner(&contents, inc_dir, depth + 1, included, ledger)?;

                result.push_str("// === include: ");
                result.push_str(path_str);
                result.push_str(" ===\n");
                result.push_str(&expanded);
                if !expanded.ends_with('\n') {
                    result.push('\n');
                }
                result.push_str("// === end include: ");
                result.push_str(path_str);
                result.push_str(" ===\n");
            } else {
                eprintln!(
                    "Error: include file not found: '{}' (resolved to '{}')",
                    path_str,
                    full_path.display()
                );
                return Err(1);
            }
        } else {
            result.push_str(line);
            result.push('\n');
        }
    }

    Ok(result)
}

// =============================================================================
// IMPORT RESOLUTION (simple `// import <pkg>` and `use <pkg>;` directives)
// =============================================================================

/// Scan `source` for lines matching `// import <name>` or `use <name>;`.
/// For each match, look for `registry/packages/<name>/src/lib.bld` relative
/// to the repo root (derived from `input_file`).  If found, prepend its contents
/// to the source so the combined text can be parsed as a single compilation unit.
///
/// Name normalisation: underscores in the import name are converted to hyphens
/// when looking up the package directory (e.g. `use std_math;` maps to
/// `registry/packages/std-math/src/lib.bld`).
fn resolve_imports(source: &str, input_file: &Path) -> Result<String, i32> {
    let mut ledger = None;
    resolve_imports_inner(source, input_file, &mut ledger)
}

fn resolve_imports_recording_inputs(
    source: &str,
    input_file: &Path,
    ledger: &mut InputDigestLedger,
) -> Result<String, i32> {
    let mut ledger = Some(ledger);
    resolve_imports_inner(source, input_file, &mut ledger)
}

/// `src/lib.bld` of a registry package: the legacy `packages/<name>/` folder
/// first, then the newest version the registry index lists.
fn registry_lib_path(packages_dir: &Path, name: &str) -> PathBuf {
    let legacy = packages_dir.join(name).join("src").join("lib.bld");
    if legacy.exists() {
        return legacy;
    }
    let newest = packages_dir.parent().and_then(|root| {
        let registry = buildlang::pkg::local::index::Registry::load(root).ok()?;
        let entry = registry.index.packages.get(name)?;
        let version = entry.versions.get(&entry.version)?;
        Some(registry.version_dir(version).join("src").join("lib.bld"))
    });
    newest.unwrap_or(legacy)
}

fn resolve_imports_inner(
    source: &str,
    input_file: &Path,
    ledger: &mut Option<&mut InputDigestLedger>,
) -> Result<String, i32> {
    // Try to locate the registry directory.
    // Walk up from the input file looking for a directory that contains
    // `registry/packages`.
    let registry_dir = {
        let mut dir = input_file.parent();
        let mut found: Option<PathBuf> = None;
        while let Some(d) = dir {
            let candidate = d.join("registry").join("packages");
            if candidate.is_dir() {
                found = Some(candidate);
                break;
            }
            dir = d.parent();
        }
        found
    };

    let mut prepended = String::new();
    let mut found_any = false;

    for line in source.lines() {
        let trimmed = line.trim();

        // Match `// import <name>`
        let import_name = if let Some(rest) = trimmed.strip_prefix("// import ") {
            Some(rest.trim().to_string())
        }
        // Match `use <name>;`
        else if let Some(rest) = trimmed.strip_prefix("use ") {
            let rest = rest.trim();
            if let Some(name) = rest.strip_suffix(';') {
                let name = name.trim();
                // Skip complex use paths like `std::collections::HashMap` - we
                // only handle bare package names (no `::` separators).
                if !name.contains("::") && !name.contains('{') {
                    Some(name.to_string())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        if let Some(name) = import_name {
            if let Some(ref reg) = registry_dir {
                // Normalise: underscores -> hyphens for the directory name.
                let pkg_dir_name = name.replace('_', "-");
                let lib_path = registry_lib_path(reg, &pkg_dir_name);
                if lib_path.exists() {
                    let bytes = std::fs::read(&lib_path).map_err(|e| {
                        eprintln!(
                            "Error reading import '{}' from '{}': {}",
                            name,
                            lib_path.display(),
                            e
                        );
                        1
                    })?;
                    if let Some(ledger) = ledger.as_deref_mut() {
                        ledger.record("import", &lib_path, &bytes);
                    }
                    let contents = String::from_utf8(bytes).map_err(|e| {
                        eprintln!(
                            "Error reading import '{}' from '{}': {}",
                            name,
                            lib_path.display(),
                            e
                        );
                        1
                    })?;
                    // Prepend with a separator comment for clarity.
                    prepended.push_str(&format!(
                        "// === imported from registry: {} ===\n{}\n// === end import: {} ===\n\n",
                        name, contents, name
                    ));
                    found_any = true;
                } else {
                    eprintln!(
                        "Warning: import '{}' not found at '{}'",
                        name,
                        lib_path.display()
                    );
                }
            } else {
                eprintln!(
                    "Warning: import '{}' requested but no registry directory found",
                    name
                );
            }
        }
    }

    if found_any {
        prepended.push_str(source);
        Ok(prepended)
    } else {
        Ok(source.to_string())
    }
}

fn type_error_kind(error: &TypeError) -> &'static str {
    match error {
        TypeError::TypeMismatch { .. } => "TypeMismatch",
        TypeError::InfiniteType { .. } => "InfiniteType",
        TypeError::MutabilityMismatch { .. } => "MutabilityMismatch",
        TypeError::WriteThroughReadOnly { .. } => "WriteThroughReadOnly",
        TypeError::UnknownEffect { .. } => "UnknownEffect",
        TypeError::UnhandledEffect { .. } => "UnhandledEffect",
        TypeError::UndeclaredEffect { .. } => "UndeclaredEffect",
        TypeError::UnknownEffectOperation { .. } => "UnknownEffectOperation",
        TypeError::MissingHandlerClause { .. } => "MissingHandlerClause",
        TypeError::NotTryable { .. } => "NotTryable",
        TypeError::NotAwaitable { .. } => "NotAwaitable",
        TypeError::UnitMismatch { .. } => "UnitMismatch",
        TypeError::UnitOperationMismatch { .. } => "UnitOperationMismatch",
        TypeError::UnitNotDimensionless { .. } => "UnitNotDimensionless",
        TypeError::UnitRootNotExact { .. } => "UnitRootNotExact",
        TypeError::MeasuredConstantInvalid { .. } => "MeasuredConstantInvalid",
        TypeError::ModuleImportCycle { .. } => "ModuleImportCycle",
        TypeError::UnresolvedImport { .. } => "UnresolvedImport",
        TypeError::DuplicateAcrossFiles { .. } => "DuplicateAcrossFiles",
        TypeError::UndefinedLoopLabel { .. } => "UndefinedLoopLabel",
        _ => "TypeError",
    }
}

fn language_version_string() -> String {
    format!(
        "{}.{}.{}",
        buildlang::LANGUAGE_VERSION.0,
        buildlang::LANGUAGE_VERSION.1,
        buildlang::LANGUAGE_VERSION.2
    )
}

fn source_digest_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut hex, "{byte:02x}").expect("write to string");
    }
    hex
}

fn source_text_digest_hex(bytes: &[u8]) -> String {
    let mut normalized = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' {
            normalized.push(b'\n');
            if bytes.get(index + 1) == Some(&b'\n') {
                index += 2;
            } else {
                index += 1;
            }
        } else {
            normalized.push(bytes[index]);
            index += 1;
        }
    }
    source_digest_hex(&normalized)
}

fn input_graph_digest(records: &[CheckReceiptInputDigest]) -> CheckReceiptSourceDigest {
    let mut hasher = Sha256::new();
    for record in records {
        hasher.update(record.role.as_bytes());
        hasher.update([0]);
        hasher.update(record.digest.algorithm.as_bytes());
        hasher.update([0]);
        hasher.update(record.digest.hex.as_bytes());
        hasher.update([10]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut hex, "{byte:02x}").expect("write to string");
    }
    CheckReceiptSourceDigest {
        algorithm: "sha256",
        hex,
    }
}

fn load_check_policy(path: &Path) -> Result<LoadedCheckPolicy, i32> {
    let bytes = std::fs::read(path).map_err(|err| {
        eprintln!("Error reading policy '{}': {}", path.display(), err);
        1
    })?;
    let source_digest = CheckReceiptSourceDigest {
        algorithm: "sha256",
        hex: source_digest_hex(&bytes),
    };
    // The policy's source_digest seals the RAW bytes while the profile is the
    // PARSED view; with a last-duplicate-wins parser those can disagree (two
    // allowlist keys where the hasher sees both and the reader keeps one), so
    // policies get the same strict duplicate-key rejection as receipts.
    let text = String::from_utf8_lossy(&bytes);
    assert_no_duplicate_json_keys(&text).map_err(|err| {
        eprintln!("Error parsing policy '{}': {}", path.display(), err);
        1
    })?;
    let profile: CheckPolicyProfile = serde_json::from_slice(&bytes).map_err(|err| {
        eprintln!("Error parsing policy '{}': {}", path.display(), err);
        1
    })?;
    if profile.schema != "buildlang-check-policy/v1" {
        eprintln!("Unsupported check policy schema '{}'", profile.schema);
        return Err(1);
    }

    Ok(LoadedCheckPolicy {
        source: path.to_string_lossy().to_string(),
        source_digest,
        builtin_profile: None,
        builtin_profile_digest: None,
        profile,
    })
}

fn load_builtin_check_policy(name: &str) -> Result<LoadedCheckPolicy, i32> {
    let json = builtin_policy_json(name).ok_or_else(|| {
        eprintln!(
            "Unknown built-in policy profile '{}'. Available: {}",
            name,
            builtin_policy_names()
        );
        1
    })?;
    let source_digest = CheckReceiptSourceDigest {
        algorithm: "sha256",
        hex: source_digest_hex(json.as_bytes()),
    };
    let profile: CheckPolicyProfile = serde_json::from_str(&json).map_err(|err| {
        eprintln!("Error parsing built-in policy profile '{}': {}", name, err);
        1
    })?;
    if profile.schema != "buildlang-check-policy/v1" {
        eprintln!("Unsupported check policy schema '{}'", profile.schema);
        return Err(1);
    }

    Ok(LoadedCheckPolicy {
        source: format!("builtin:{name}"),
        source_digest: source_digest.clone(),
        builtin_profile: Some(name.to_string()),
        builtin_profile_digest: Some(source_digest),
        profile,
    })
}

fn check_policy_status(decision: &CheckPolicyDecision) -> &'static str {
    if decision.violations.is_empty() {
        "passed"
    } else {
        "failed"
    }
}

fn allowlist_allows(
    allowlist: &BTreeMap<String, Vec<String>>,
    effect: &str,
    function: &str,
    require_entry: bool,
) -> bool {
    match allowlist.get(effect) {
        Some(functions) => functions.iter().any(|allowed| allowed == function),
        None => !require_entry,
    }
}

fn source_allowlist_allows(
    allowlist: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
    effect: &str,
    function: &str,
    source: &str,
    require_entry: bool,
) -> bool {
    allowlist
        .get(effect)
        .and_then(|functions| functions.get(function))
        .map_or(!require_entry, |sources| {
            sources.iter().any(|allowed| allowed == source)
        })
}

fn digest_is_sha256_hex(digest: &CheckReceiptSourceDigest) -> bool {
    digest.algorithm == "sha256"
        && digest.hex.len() == 64
        && digest.hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn collect_check_policy_evidence(outcome: &CheckOutcome) -> BTreeSet<CheckPolicyEvidence> {
    let mut evidence = BTreeSet::new();
    for summary in &outcome.function_summaries {
        for effect in &summary.declared_effects {
            evidence.insert(CheckPolicyEvidence {
                function: summary.function.clone(),
                effect: effect.clone(),
                surface: "declared_effects",
                source: String::new(),
            });
        }
        for (effect, sources) in &summary.observed_capabilities {
            for source in sources {
                evidence.insert(CheckPolicyEvidence {
                    function: summary.function.clone(),
                    effect: effect.clone(),
                    surface: "observed_capabilities",
                    source: source.clone(),
                });
            }
        }
        for (effect, sources) in &summary.propagated_effects {
            for source in sources {
                evidence.insert(CheckPolicyEvidence {
                    function: summary.function.clone(),
                    effect: effect.clone(),
                    surface: "propagated_effects",
                    source: source.clone(),
                });
            }
        }
    }
    evidence
}

fn known_policy_effect_names(outcome: &CheckOutcome) -> BTreeSet<String> {
    let mut names = capability_effect_names()
        .iter()
        .map(|name| (*name).to_string())
        .collect::<BTreeSet<_>>();
    for summary in &outcome.function_summaries {
        names.extend(summary.declared_effects.iter().cloned());
        names.extend(summary.observed_capabilities.keys().cloned());
        names.extend(summary.propagated_effects.keys().cloned());
    }
    names
}

fn insert_unknown_policy_effect_violations<'a>(
    violations: &mut BTreeSet<CheckPolicyViolation>,
    known_effects: &BTreeSet<String>,
    surface: &'static str,
    effects: impl Iterator<Item = &'a String>,
) {
    for effect in effects {
        if !known_effects.contains(effect) {
            violations.insert(CheckPolicyViolation {
                kind: "UnknownPolicyEffect",
                effect: effect.clone(),
                function: String::new(),
                surface,
                source: String::new(),
                message: format!("policy references unknown effect `{effect}` in {surface}"),
            });
        }
    }
}

fn evidence_contains_policy_pair(
    evidence: &BTreeSet<CheckPolicyEvidence>,
    surface: &'static str,
    effect: &str,
    function: &str,
) -> bool {
    evidence
        .iter()
        .any(|item| item.surface == surface && item.effect == effect && item.function == function)
}

fn evidence_contains_policy_source(
    evidence: &BTreeSet<CheckPolicyEvidence>,
    surface: &'static str,
    effect: &str,
    function: &str,
    source: &str,
) -> bool {
    evidence.iter().any(|item| {
        item.surface == surface
            && item.effect == effect
            && item.function == function
            && item.source == source
    })
}

fn insert_unused_allowlist_violations(
    violations: &mut BTreeSet<CheckPolicyViolation>,
    evidence: &BTreeSet<CheckPolicyEvidence>,
    allowlist: &BTreeMap<String, Vec<String>>,
    allowlist_surface: &'static str,
    evidence_surface: &'static str,
    kind: &'static str,
) {
    for (effect, functions) in allowlist {
        for function in functions {
            if !evidence_contains_policy_pair(evidence, evidence_surface, effect, function) {
                violations.insert(CheckPolicyViolation {
                    kind,
                    effect: effect.clone(),
                    function: function.clone(),
                    surface: allowlist_surface,
                    source: String::new(),
                    message: format!(
                        "{allowlist_surface} entry `{effect}`/`{function}` was not matched by current receipt evidence"
                    ),
                });
            }
        }
    }
}

fn insert_unused_source_allowlist_violations(
    violations: &mut BTreeSet<CheckPolicyViolation>,
    evidence: &BTreeSet<CheckPolicyEvidence>,
    allowlist: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
    allowlist_surface: &'static str,
    evidence_surface: &'static str,
    kind: &'static str,
) {
    for (effect, functions) in allowlist {
        for (function, sources) in functions {
            for source in sources {
                if !evidence_contains_policy_source(
                    evidence,
                    evidence_surface,
                    effect,
                    function,
                    source,
                ) {
                    violations.insert(CheckPolicyViolation {
                        kind,
                        effect: effect.clone(),
                        function: function.clone(),
                        surface: allowlist_surface,
                        source: source.clone(),
                        message: format!(
                            "{allowlist_surface} entry `{effect}`/`{function}`/`{source}` was not matched by current receipt evidence"
                        ),
                    });
                }
            }
        }
    }
}

fn evaluate_check_policy(
    policy: &LoadedCheckPolicy,
    outcome: &CheckOutcome,
) -> CheckPolicyDecision {
    let allowed: BTreeSet<&str> = policy
        .profile
        .allowed_effects
        .iter()
        .map(String::as_str)
        .collect();
    let denied: BTreeSet<&str> = policy
        .profile
        .denied_effects
        .iter()
        .map(String::as_str)
        .collect();
    let mut violations = BTreeSet::new();
    let known_effects = known_policy_effect_names(outcome);
    let evidence = collect_check_policy_evidence(outcome);

    insert_unknown_policy_effect_violations(
        &mut violations,
        &known_effects,
        "allowed_effects",
        policy.profile.allowed_effects.iter(),
    );
    insert_unknown_policy_effect_violations(
        &mut violations,
        &known_effects,
        "denied_effects",
        policy.profile.denied_effects.iter(),
    );
    insert_unknown_policy_effect_violations(
        &mut violations,
        &known_effects,
        "direct_effect_allowlist",
        policy.profile.direct_effect_allowlist.keys(),
    );
    insert_unknown_policy_effect_violations(
        &mut violations,
        &known_effects,
        "direct_capability_source_allowlist",
        policy.profile.direct_capability_source_allowlist.keys(),
    );
    insert_unknown_policy_effect_violations(
        &mut violations,
        &known_effects,
        "propagated_effect_allowlist",
        policy.profile.propagated_effect_allowlist.keys(),
    );
    insert_unknown_policy_effect_violations(
        &mut violations,
        &known_effects,
        "propagated_effect_source_allowlist",
        policy.profile.propagated_effect_source_allowlist.keys(),
    );
    if policy.profile.require_allowlist_coverage {
        insert_unused_allowlist_violations(
            &mut violations,
            &evidence,
            &policy.profile.direct_effect_allowlist,
            "direct_effect_allowlist",
            "observed_capabilities",
            "UnusedDirectEffectAllowlist",
        );
        insert_unused_allowlist_violations(
            &mut violations,
            &evidence,
            &policy.profile.propagated_effect_allowlist,
            "propagated_effect_allowlist",
            "propagated_effects",
            "UnusedPropagatedEffectAllowlist",
        );
        insert_unused_source_allowlist_violations(
            &mut violations,
            &evidence,
            &policy.profile.direct_capability_source_allowlist,
            "direct_capability_source_allowlist",
            "observed_capabilities",
            "UnusedDirectCapabilitySourceAllowlist",
        );
        insert_unused_source_allowlist_violations(
            &mut violations,
            &evidence,
            &policy.profile.propagated_effect_source_allowlist,
            "propagated_effect_source_allowlist",
            "propagated_effects",
            "UnusedPropagatedEffectSourceAllowlist",
        );
    }

    if policy.profile.require_source_digest && outcome.source_digest.algorithm != "sha256" {
        violations.insert(CheckPolicyViolation {
            kind: "MissingSourceDigest",
            effect: String::new(),
            function: String::new(),
            surface: "source_digest",
            source: String::new(),
            message: "policy requires sha256 source digest".to_string(),
        });
    }

    if policy.profile.require_input_graph_digest
        && !digest_is_sha256_hex(&outcome.input_graph_digest)
    {
        violations.insert(CheckPolicyViolation {
            kind: "MissingInputGraphDigest",
            effect: String::new(),
            function: outcome.source.clone(),
            surface: "input_graph_digest",
            source: String::new(),
            message: "policy requires a valid sha256 input graph digest".to_string(),
        });
    }

    for item in evidence {
        if denied.contains(item.effect.as_str()) {
            violations.insert(CheckPolicyViolation {
                kind: "DeniedEffect",
                effect: item.effect.clone(),
                function: item.function.clone(),
                surface: item.surface,
                source: item.source.clone(),
                message: format!("policy denies effect `{}`", item.effect),
            });
        } else if (policy.profile.require_effect_allowlist || !allowed.is_empty())
            && !allowed.contains(item.effect.as_str())
        {
            violations.insert(CheckPolicyViolation {
                kind: "DisallowedEffect",
                effect: item.effect.clone(),
                function: item.function.clone(),
                surface: item.surface,
                source: item.source.clone(),
                message: format!("policy does not allow effect `{}`", item.effect),
            });
        } else if item.surface == "observed_capabilities"
            && !allowlist_allows(
                &policy.profile.direct_effect_allowlist,
                &item.effect,
                &item.function,
                policy.profile.require_provenance_allowlists,
            )
        {
            violations.insert(CheckPolicyViolation {
                kind: "DirectEffectNotAllowed",
                effect: item.effect.clone(),
                function: item.function.clone(),
                surface: item.surface,
                source: item.source.clone(),
                message: format!(
                    "effect `{}` is directly used by `{}` via `{}` but policy does not allow that boundary",
                    item.effect, item.function, item.source
                ),
            });
        } else if item.surface == "observed_capabilities"
            && !source_allowlist_allows(
                &policy.profile.direct_capability_source_allowlist,
                &item.effect,
                &item.function,
                &item.source,
                policy.profile.require_source_allowlists,
            )
        {
            violations.insert(CheckPolicyViolation {
                kind: "DirectCapabilitySourceNotAllowed",
                effect: item.effect.clone(),
                function: item.function.clone(),
                surface: item.surface,
                source: item.source.clone(),
                message: format!(
                    "effect `{}` is directly used by `{}` via `{}` but policy does not allow that capability source",
                    item.effect, item.function, item.source
                ),
            });
        } else if item.surface == "propagated_effects"
            && !allowlist_allows(
                &policy.profile.propagated_effect_allowlist,
                &item.effect,
                &item.function,
                policy.profile.require_provenance_allowlists,
            )
        {
            violations.insert(CheckPolicyViolation {
                kind: "PropagatedEffectNotAllowed",
                effect: item.effect.clone(),
                function: item.function.clone(),
                surface: item.surface,
                source: item.source.clone(),
                message: format!(
                    "effect `{}` is propagated into `{}` via `{}` but policy does not allow that caller",
                    item.effect, item.function, item.source
                ),
            });
        } else if item.surface == "propagated_effects"
            && !source_allowlist_allows(
                &policy.profile.propagated_effect_source_allowlist,
                &item.effect,
                &item.function,
                &item.source,
                policy.profile.require_source_allowlists,
            )
        {
            violations.insert(CheckPolicyViolation {
                kind: "PropagatedEffectSourceNotAllowed",
                effect: item.effect.clone(),
                function: item.function.clone(),
                surface: item.surface,
                source: item.source.clone(),
                message: format!(
                    "effect `{}` is propagated into `{}` via `{}` but policy does not allow that callee source",
                    item.effect, item.function, item.source
                ),
            });
        }
    }

    CheckPolicyDecision {
        schema: policy.profile.schema.clone(),
        source: policy.source.clone(),
        source_digest: policy.source_digest.clone(),
        builtin_profile: policy.builtin_profile.clone(),
        builtin_profile_digest: policy.builtin_profile_digest.clone(),
        violations: violations.into_iter().collect(),
    }
}

fn build_check_receipt(
    outcome: &CheckOutcome,
    policy: Option<&CheckPolicyDecision>,
) -> CheckReceipt {
    let mut declared_effects = BTreeMap::new();
    let mut observed_capabilities = BTreeMap::new();
    let mut propagated_effects = BTreeMap::new();

    for summary in &outcome.function_summaries {
        declared_effects.insert(summary.function.clone(), summary.declared_effects.clone());
        let mut capabilities = BTreeMap::new();
        for (effect, sources) in &summary.observed_capabilities {
            capabilities.insert(effect.clone(), sources.iter().cloned().collect::<Vec<_>>());
        }
        observed_capabilities.insert(summary.function.clone(), capabilities);

        let mut propagated = BTreeMap::new();
        for (effect, sources) in &summary.propagated_effects {
            propagated.insert(effect.clone(), sources.iter().cloned().collect::<Vec<_>>());
        }
        propagated_effects.insert(summary.function.clone(), propagated);
    }

    let mut diagnostics = Vec::new();
    diagnostics.extend(
        outcome
            .parse_errors
            .iter()
            .map(|diag| CheckReceiptDiagnostic {
                stage: "parse",
                kind: "ParseError".to_string(),
                message: diag.message.clone(),
                file: diag.file.clone(),
                line: Some(diag.line),
                col: Some(diag.col),
                help: diag.help.clone(),
                notes: diag.notes.clone(),
            }),
    );
    diagnostics.extend(outcome.type_errors.iter().enumerate().map(|(i, err)| {
        let loc = outcome.type_error_locations.get(i).copied().flatten();
        CheckReceiptDiagnostic {
            stage: "type",
            kind: type_error_kind(&err.error).to_string(),
            message: err.error.to_string(),
            file: outcome.type_error_files.get(i).cloned().flatten(),
            line: loc.map(|(line, _)| line),
            col: loc.map(|(_, col)| col),
            help: err.help.clone(),
            notes: err.notes.clone(),
        }
    }));

    let policy_failed = policy
        .map(|decision| !decision.violations.is_empty())
        .unwrap_or(false);
    let receipt_policy = policy.map(|decision| CheckReceiptPolicy {
        schema: decision.schema.clone(),
        source: decision.source.clone(),
        source_digest: decision.source_digest.clone(),
        profile: decision.builtin_profile.clone(),
        profile_digest: decision.builtin_profile_digest.clone(),
        status: check_policy_status(decision),
        violations: decision.violations.clone(),
    });

    CheckReceipt {
        schema: "buildlang-check-receipt/v1",
        compiler: "buildc",
        compiler_version: outcome.compiler_version,
        language_version: outcome.language_version.clone(),
        source: outcome.source.clone(),
        source_digest: outcome.source_digest.clone(),
        input_graph_digest: outcome.input_graph_digest.clone(),
        input_digests: outcome.input_digests.clone(),
        status: if diagnostics.is_empty() && !policy_failed {
            "passed"
        } else {
            "failed"
        },
        items: outcome.items,
        tokens: outcome.tokens,
        declared_effects,
        observed_capabilities,
        propagated_effects,
        diagnostics,
        measured_constants: outcome.measured_constants.clone(),
        policy: receipt_policy,
    }
}

fn run_check(file: &Path) -> Result<CheckOutcome, i32> {
    run_check_reporting(file, &mut None)
}

/// `run_check`, but a failure that stops the check before diagnostics exist
/// (unreadable input, a lexer error) also leaves a structured diagnostic in
/// `early` for `--error-format=json`.
fn run_check_reporting(file: &Path, early: &mut Option<Diagnostic>) -> Result<CheckOutcome, i32> {
    if file.is_dir() {
        return pkg_check::run(file, early);
    }
    let file_name = file.to_string_lossy().to_string();
    let mut input_digest_ledger = InputDigestLedger::default();
    let source_bytes = std::fs::read(file).map_err(|e| {
        eprintln!("Error reading file '{}': {}", file.display(), e);
        *early = Some(Diagnostic::bare(
            diag_codes::IO_ERROR,
            &file_name,
            format!("cannot read '{}': {}", file.display(), e),
        ));
        1
    })?;
    input_digest_ledger.record("entry", file, &source_bytes);
    let source_digest = CheckReceiptSourceDigest {
        algorithm: "sha256",
        hex: source_digest_hex(&source_bytes),
    };
    let source = String::from_utf8(source_bytes).map_err(|e| {
        eprintln!("Error reading file '{}': {}", file.display(), e);
        *early = Some(Diagnostic::bare(
            diag_codes::IO_ERROR,
            &file_name,
            format!("'{}' is not valid UTF-8: {}", file.display(), e),
        ));
        1
    })?;

    let unresolved = |early: &mut Option<Diagnostic>| {
        *early = Some(Diagnostic::bare(
            diag_codes::INPUT_GRAPH_ERROR,
            &file_name,
            "an import, include or module of this file could not be loaded; the reason is on stderr",
        ));
        1
    };
    let source = resolve_imports_recording_inputs(&source, file, &mut input_digest_ledger)
        .map_err(|_| unresolved(early))?;
    let chk_base = file.parent().unwrap_or(Path::new("."));
    let source = preprocess_includes_recording_inputs(&source, chk_base, &mut input_digest_ledger)
        .map_err(|_| unresolved(early))?;
    let unit = CheckUnit {
        shown: file_name,
        base: chk_base.to_path_buf(),
        source,
        source_digest,
        ledger: input_digest_ledger,
        origins: None,
        entry: Some(file.to_path_buf()),
    };
    run_check_unit(unit, early)
}

/// One unit to check: a file with its imports and includes already expanded,
/// or the joined text of a package.
struct CheckUnit<'a> {
    /// What the user named, as diagnostics print it.
    shown: String,
    /// The folder `mod NAME;` and file-backed `use` paths resolve against.
    base: PathBuf,
    source: String,
    source_digest: CheckReceiptSourceDigest,
    ledger: InputDigestLedger,
    /// For a package: the file and line each line of `source` came from.
    origins: Option<&'a buildlang::pkg::local::linemap::LineMap>,
    /// The file being checked. A package has none: its joined text holds
    /// every file already, so a `use` of a sibling file loads nothing.
    entry: Option<PathBuf>,
}

/// Lex, parse and check one unit. Positions in the outcome are positions in
/// the original files when the unit carries `origins`.
fn run_check_unit(unit: CheckUnit, early: &mut Option<Diagnostic>) -> Result<CheckOutcome, i32> {
    let CheckUnit {
        shown,
        base,
        source,
        source_digest,
        ledger: mut input_digest_ledger,
        origins,
        entry,
    } = unit;
    let chk_base = base.as_path();
    let unresolved = |early: &mut Option<Diagnostic>| {
        *early = Some(Diagnostic::bare(
            diag_codes::INPUT_GRAPH_ERROR,
            &shown,
            "an import, include or module of this file could not be loaded; the reason is on stderr",
        ));
        1
    };
    let source_file = SourceFile::new(shown.as_str(), source);

    let mut lexer = Lexer::new(&source_file);
    let tokens = lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error [{}]: {}", diag_codes::lexer_code(&e.kind), e);
        let mut diagnostic = Diagnostic::from_lexer(&e, &source_file);
        if let Some(map) = origins {
            pkg_check::remap_diagnostic(&mut diagnostic, map);
            if let Some(span) = &diagnostic.span {
                eprintln!("  at {}:{}:{}", diagnostic.file, span.line, span.column);
            }
        }
        *early = Some(diagnostic);
        1
    })?;
    let token_count = tokens.len();

    let mut parser = Parser::new(&source_file, tokens);
    let mut ast = parser.parse().unwrap();
    // Resolve each parse error's byte span to `line:col` and grab its source
    // line now, while `source_file` is borrowable. Same arithmetic as
    // `report_parse_errors` (the `build`/`run` renderer), so `check` reports
    // the identical location for the identical error.
    let parse_errors = parser
        .errors()
        .iter()
        .map(|err| {
            let line = source_file.lookup_line(err.span.start);
            let line_start = source_file.line_start(line).unwrap_or(err.span.start);
            let col = err.span.start.0.saturating_sub(line_start.0) as usize;
            let snippet = source_file.source().lines().nth(line).map(str::to_string);
            let underline = (err.span.end.0.saturating_sub(err.span.start.0) as usize).max(1);
            ParseDiagnostic {
                message: err.message(),
                file: None,
                line: line + 1,
                col: col + 1,
                snippet,
                underline,
                help: err.help.clone(),
                notes: err.notes.clone(),
            }
        })
        .collect::<Vec<_>>();
    let mut diagnostics = parser
        .errors()
        .iter()
        .map(|err| Diagnostic::from_parse(err, &source_file))
        .collect::<Vec<_>>();
    let item_count = ast.items.len();
    let measured_constants = buildlang::types::measured::collect(&ast, source_file.source()).0;

    resolve_modules_recording_inputs(
        &mut ast,
        chk_base,
        entry.as_deref(),
        &mut input_digest_ledger,
    )
    .map_err(|_| unresolved(early))?;

    let mut ctx = TypeContext::new();
    let mut checker = TypeChecker::new(&mut ctx);
    checker.set_source_file(&source_file);
    checker.set_source_dir(chk_base.to_path_buf());
    checker.check_module(&ast);

    let mut type_errors = checker.errors().to_vec();
    if let Some(map) = origins {
        buildlang::types::package_duplicates::rewrite(&ast, &source_file, map, &mut type_errors);
    }
    let function_summaries = checker.function_effect_summaries().to_vec();

    // MIR `#[linear]` checker (2b-wire): only lower + run it when the AST
    // tracker (and parsing) found nothing. The AST tracker blocks lowering
    // on its own errors -- lowering a linear-invalid-per-AST-tracker program
    // is not guaranteed sound -- so the MIR checker only ever sees programs
    // the AST tracker already PASSED. That is exactly the "no double
    // reporting" interaction the design spec calls for: this pass's job is
    // to catch what the AST tracker's name-keyed tracking cannot (the open
    // classes: move-out-of-borrow, borrow-after-move, dataflow joins), never
    // to re-report what the AST tracker already rejected.
    let mut mir_module = None;
    if parse_errors.is_empty() && type_errors.is_empty() {
        let codegen_source: Arc<str> = Arc::from(source_file.source());
        let mut codegen = CodeGenerator::with_source(&ctx, Target::C, codegen_source);
        // `generate()`'s `Err` here means a lowering/backend bug unrelated to
        // linearity (e.g. invalid MIR); `buildc check` treats that the same
        // way it always has -- surfaced separately, not folded into
        // `type_errors` -- by simply not adding linear diagnostics.
        match codegen.generate(&ast) {
            Ok(_) => {
                type_errors.extend(codegen.linear_errors().to_vec());
                mir_module = codegen.mir().cloned();
            }
            // A program the C backend cannot compile fails the check: a passing
            // `buildc check` means the program compiles. Shader and GPU kernel
            // programs target HLSL, GLSL or SPIR-V, so the C gate does not apply.
            Err(e) if !has_gpu_entry_point(&ast) => {
                type_errors.push(codegen_error_as_type_error(&e, &source_file));
                for more in codegen.further_rejections() {
                    type_errors.push(codegen_error_as_type_error(more, &source_file));
                }
            }
            Err(_) => {}
        }
    }
    // Laws and contracts: a counterexample fails the check (BL0801).
    if parse_errors.is_empty() && type_errors.is_empty() {
        type_errors.extend(spec_errors(&ast, &source_file));
    }

    // Resolve each type error's byte span to 1-based `line:col` now, while
    // `source_file` is still borrowable. Same arithmetic as the parse-error
    // path above, so a type error reports the identical location shape. Done
    // AFTER the codegen linear errors were appended, so the vec stays
    // index-aligned with the final `type_errors`. A dummy span (synthetic
    // node) has `end == 0`; it resolves to `None` so the receipt omits the
    // field instead of reporting a false `1:1`.
    let type_error_locations = type_errors
        .iter()
        .map(|err| {
            if err.span.end.0 == 0 {
                return None;
            }
            let line = source_file.lookup_line(err.span.start);
            let line_start = source_file.line_start(line).unwrap_or(err.span.start);
            let col = err.span.start.0.saturating_sub(line_start.0) as usize;
            Some((line + 1, col + 1))
        })
        .collect::<Vec<_>>();

    diagnostics.extend(
        type_errors
            .iter()
            .map(|err| Diagnostic::from_type(err, &source_file)),
    );

    let input_digests = input_digest_ledger.into_sorted_records();
    let input_graph_digest = input_graph_digest(&input_digests);

    let mut outcome = CheckOutcome {
        diagnostics,
        source: shown.clone(),
        compiler_version: buildlang::VERSION,
        language_version: language_version_string(),
        source_digest,
        input_graph_digest,
        input_digests,
        items: item_count,
        tokens: token_count,
        parse_errors,
        type_errors,
        type_error_locations,
        type_error_files: Vec::new(),
        function_summaries,
        measured_constants,
        mir_module,
    };
    if let Some(map) = origins {
        pkg_check::remap_outcome(&mut outcome, map);
    }
    Ok(outcome)
}

fn render_check_line(receipt_to_stdout: bool, message: impl AsRef<str>) {
    if receipt_to_stdout {
        eprintln!("{}", message.as_ref());
    } else {
        println!("{}", message.as_ref());
    }
}

/// Render one parse diagnostic to stderr as `error[path:line:col]: message`
/// with the source line and a caret underline. Mirrors `report_parse_errors`
/// (the `build`/`run` renderer) so a parse error reads the same whether it is
/// found by `check` or by `build`; the location was resolved in `run_check`.
fn render_parse_diagnostic(source_path: &str, diag: &ParseDiagnostic, structured: &Diagnostic) {
    let source_path = diag.file.as_deref().unwrap_or(source_path);
    eprintln!(
        "error[{}:{}:{}]: [{}] {}",
        source_path, diag.line, diag.col, structured.code, diag.message
    );
    if let Some(src_line) = &diag.snippet {
        eprintln!("  {} | {}", diag.line, src_line);
        let padding = format!("{}", diag.line).len();
        let col0 = diag.col.saturating_sub(1);
        eprintln!(
            "  {} | {}{}",
            " ".repeat(padding),
            " ".repeat(col0),
            "^".repeat(diag.underline.min(src_line.len().saturating_sub(col0)))
        );
    }
    for help in &structured.help {
        eprintln!("  help: {}", help);
    }
    for note in &diag.notes {
        eprintln!("  note: {}", note);
    }
}

fn render_check_human_output(outcome: &CheckOutcome, receipt_to_stdout: bool) {
    render_check_line(
        receipt_to_stdout,
        format!("Lexing... OK ({} tokens)", outcome.tokens),
    );
    if outcome.parse_errors.is_empty() {
        render_check_line(
            receipt_to_stdout,
            format!("Parsing... OK ({} items)", outcome.items),
        );
    } else {
        render_check_line(
            receipt_to_stdout,
            format!(
                "Parsing... {} items ({} parse errors)",
                outcome.items,
                outcome.parse_errors.len()
            ),
        );
    }

    if !outcome.parse_errors.is_empty() {
        for (diag, structured) in outcome.parse_errors.iter().zip(&outcome.diagnostics) {
            render_parse_diagnostic(&outcome.source, diag, structured);
        }
    }
    if !outcome.type_errors.is_empty() {
        eprintln!("Type errors found:");
        let structured = &outcome.diagnostics[outcome.parse_errors.len()..];
        for (i, err) in outcome.type_errors.iter().enumerate() {
            let code = structured.get(i).map_or("", |d| d.code);
            let file = outcome.type_error_files.get(i).and_then(|f| f.as_deref());
            match outcome.type_error_locations.get(i).copied().flatten() {
                Some((line, col)) => match file {
                    Some(file) => eprintln!("  {}:{}:{}: [{}] {}", file, line, col, code, err),
                    None => eprintln!("  {}:{}: [{}] {}", line, col, code, err),
                },
                None => eprintln!("  [{}] {}", code, err),
            }
        }
    }

    if outcome.parse_errors.is_empty() && outcome.type_errors.is_empty() {
        render_check_line(receipt_to_stdout, "Type checking... OK");
        render_check_line(receipt_to_stdout, "");
        render_check_line(
            receipt_to_stdout,
            format!("No errors found in '{}'", outcome.source),
        );
    }
}

fn write_check_receipt(path: &Path, receipt: &CheckReceipt) -> Result<(), i32> {
    let json = serde_json::to_string_pretty(receipt).map_err(|err| {
        eprintln!("Error serializing check receipt: {}", err);
        1
    })?;
    if path == Path::new("-") {
        println!("{}", json);
        Ok(())
    } else {
        std::fs::write(path, format!("{}\n", json)).map_err(|err| {
            eprintln!("Error writing check receipt '{}': {}", path.display(), err);
            1
        })
    }
}

fn render_check_policy_output(policy: Option<&CheckPolicyDecision>) {
    let Some(policy) = policy else {
        return;
    };
    for violation in &policy.violations {
        let target = if violation.function.is_empty() {
            violation.surface.to_string()
        } else {
            format!("{} in {}", violation.surface, violation.function)
        };
        eprintln!("Policy violation: {} ({})", violation.message, target);
    }
}

fn cmd_check(
    file: &Path,
    receipt: Option<&Path>,
    policy: Option<&Path>,
    profile: Option<&str>,
    expect_profile_digest: Option<&str>,
    json: bool,
    audit_flags: &CheckMirAuditFlags,
) -> Result<(), i32> {
    let receipt_to_stdout = receipt == Some(Path::new("-"));
    let stdout_manifest_count = [
        audit_flags.sovereign_manifest_json,
        audit_flags.effect_manifest_json,
        audit_flags.wcet_manifest_json,
        audit_flags.ct_manifest_json,
        audit_flags.det_manifest_json,
        audit_flags.arith_manifest_json,
        audit_flags.ownership_manifest_json,
    ]
    .into_iter()
    .filter(|&b| b)
    .count();
    let any_mir_manifest_json = stdout_manifest_count > 0;
    if stdout_manifest_count > 1 {
        eprintln!("Error: at most one MIR manifest JSON flag may write to stdout at a time");
        return Err(1);
    }
    if json && receipt_to_stdout {
        eprintln!("Error: --error-format=json writes to stdout; write the receipt to a file instead of '-'");
        return Err(1);
    }
    if any_mir_manifest_json && (json || receipt_to_stdout) {
        eprintln!("Error: MIR manifest JSON flags write to stdout and cannot be combined with --error-format=json or --receipt -");
        return Err(1);
    }
    if let Some(0) = audit_flags.max_stack_bytes {
        eprintln!("Error: invalid --max-stack-bytes value `0`: budget must be >= 1 byte");
        return Err(1);
    }
    let parsed_deny_effects = if let Some(raw) = audit_flags.deny_effect.as_deref() {
        Some(
            buildlang::codegen::CapEffect::parse_deny_list(raw).map_err(|err| {
                eprintln!("Error: {err}");
                1
            })?,
        )
    } else {
        None
    };
    if policy.is_some() && profile.is_some() {
        eprintln!("Error: --policy and --profile cannot be used together");
        return Err(1);
    }
    if expect_profile_digest.is_some() && profile.is_none() {
        eprintln!("Error: --expect-profile-digest requires --profile");
        return Err(1);
    }
    let loaded_policy = if let Some(policy) = policy {
        Some(load_check_policy(policy)?)
    } else if let Some(profile) = profile {
        Some(load_builtin_check_policy(profile)?)
    } else {
        None
    };
    if let Some(expected_digest) = expect_profile_digest {
        let profile_name = profile.expect("profile is required for digest pinning");
        let actual_digest = loaded_policy
            .as_ref()
            .and_then(|policy| policy.builtin_profile_digest.as_ref())
            .expect("built-in profile digest is present");
        let expected_hex = normalize_digest_pin(expected_digest);
        if !actual_digest.hex.eq_ignore_ascii_case(expected_hex) {
            eprintln!(
                "Error: Built-in policy profile digest mismatch for '{}': expected sha256:{}, actual sha256:{}",
                profile_name, expected_hex, actual_digest.hex
            );
            return Err(1);
        }
    }
    let mut early = None;
    let outcome = match run_check_reporting(file, &mut early) {
        Ok(outcome) => outcome,
        Err(code) => {
            if json {
                let diagnostics = early.into_iter().collect::<Vec<_>>();
                let report =
                    buildlang::diagnostics::Report::new(file.to_string_lossy(), diagnostics);
                println!("{}", report.to_json());
            }
            return Err(code);
        }
    };
    let policy_decision = loaded_policy
        .as_ref()
        .map(|policy| evaluate_check_policy(policy, &outcome));
    let receipt_value = receipt.map(|_| build_check_receipt(&outcome, policy_decision.as_ref()));

    if json {
        let mut diagnostics = outcome.diagnostics.clone();
        if let Some(decision) = policy_decision.as_ref() {
            for violation in &decision.violations {
                let mut d = Diagnostic::bare(
                    diag_codes::POLICY_VIOLATION,
                    &outcome.source,
                    violation.message.clone(),
                );
                if !violation.function.is_empty() {
                    d.notes.push(format!(
                        "surface `{}` in function `{}`",
                        violation.surface, violation.function
                    ));
                } else {
                    d.notes.push(format!("surface `{}`", violation.surface));
                }
                diagnostics.push(d);
            }
        }
        let report = buildlang::diagnostics::Report::new(outcome.source.clone(), diagnostics);
        println!("{}", report.to_json());
    } else {
        render_check_human_output(&outcome, receipt_to_stdout || any_mir_manifest_json);
        render_check_policy_output(policy_decision.as_ref());
    }
    if let Some(receipt_value) = receipt_value {
        write_check_receipt(receipt.expect("receipt path is present"), &receipt_value)?;
    }

    let mut mir_audit_passed = true;
    let run_sovereign = audit_flags.sovereign_audit || audit_flags.sovereign_manifest_json;
    let run_individual = audit_flags.deny_effect.is_some()
        || audit_flags.effect_manifest_json
        || audit_flags.max_stack_bytes.is_some()
        || audit_flags.wcet_manifest_json
        || audit_flags.constant_time
        || audit_flags.ct_manifest_json
        || audit_flags.strict_determinism
        || audit_flags.det_manifest_json
        || audit_flags.no_ub_arith
        || audit_flags.arith_manifest_json
        || audit_flags.strict_ownership
        || audit_flags.ownership_manifest_json;

    if (run_sovereign || run_individual)
        && outcome.parse_errors.is_empty()
        && outcome.type_errors.is_empty()
    {
        let Some(mir) = outcome.mir_module.as_ref() else {
            eprintln!("Error: MIR module unavailable for compile-time formal verification audit");
            return Err(1);
        };

        if run_sovereign {
            let config = buildlang::codegen::SovereignAuditConfig {
                denied_effects: parsed_deny_effects
                    .clone()
                    .unwrap_or_else(buildlang::codegen::default_sovereign_denied_effects),
                max_stack_bytes: audit_flags
                    .max_stack_bytes
                    .unwrap_or(buildlang::codegen::DEFAULT_SOVEREIGN_STACK_BUDGET_BYTES),
                include_ownership: audit_flags.strict_ownership,
            };
            let manifest =
                buildlang::codegen::run_sovereign_mir_audit(mir, &outcome.source, &config)
                    .map_err(|err| {
                        eprintln!("Error: {err}");
                        1
                    })?;
            for v in &manifest.effect.violations {
                eprintln!(
                    "Sovereign violation [cap_effect/{}]: {} (chain: {})",
                    v.effect,
                    v.message,
                    v.call_chain.join(" -> ")
                );
            }
            for v in &manifest.wcet.violations {
                eprintln!(
                    "Sovereign violation [wcet_stack/{:?}]: {} (chain: {})",
                    v.kind,
                    v.message,
                    v.call_chain.join(" -> ")
                );
            }
            for v in &manifest.constant_time.violations {
                eprintln!(
                    "Sovereign violation [constant_time/{:?}]: {}",
                    v.kind, v.message
                );
            }
            for v in &manifest.determinism.violations {
                eprintln!(
                    "Sovereign violation [strict_determinism/{:?}]: {} (chain: {})",
                    v.kind,
                    v.message,
                    v.call_chain.join(" -> ")
                );
            }
            if let Some(ref own) = manifest.ownership {
                for v in &own.violations {
                    eprintln!(
                        "Sovereign violation [strict_ownership/{:?}]: {} (chain: {})",
                        v.kind,
                        v.message,
                        v.call_chain.join(" -> ")
                    );
                }
            }
            if audit_flags.sovereign_manifest_json {
                let rendered = serde_json::to_string_pretty(&manifest).map_err(|err| {
                    eprintln!("Error serializing sovereign audit manifest: {err}");
                    1
                })?;
                println!("{rendered}");
            }
            if audit_flags.sovereign_audit {
                mir_audit_passed = mir_audit_passed && manifest.passed;
            }
        } else {
            if parsed_deny_effects.is_some() || audit_flags.effect_manifest_json {
                let denied = parsed_deny_effects.clone().unwrap_or_default();
                let m = buildlang::codegen::audit_mir_effects(mir, &outcome.source, &denied)
                    .map_err(|err| {
                        eprintln!("Error: {err}");
                        1
                    })?;
                for v in &m.violations {
                    eprintln!(
                        "Effect violation [{}]: {} (chain: {})",
                        v.effect,
                        v.message,
                        v.call_chain.join(" -> ")
                    );
                }
                if audit_flags.effect_manifest_json {
                    let rendered = serde_json::to_string_pretty(&m).map_err(|err| {
                        eprintln!("Error serializing effect manifest: {err}");
                        1
                    })?;
                    println!("{rendered}");
                }
                mir_audit_passed = mir_audit_passed && m.passed;
            }
            if audit_flags.max_stack_bytes.is_some() || audit_flags.wcet_manifest_json {
                let m = buildlang::codegen::audit_mir_wcet_stack(
                    mir,
                    &outcome.source,
                    audit_flags.max_stack_bytes,
                )
                .map_err(|err| {
                    eprintln!("Error: {err}");
                    1
                })?;
                for v in &m.violations {
                    eprintln!(
                        "WCET/Stack violation [{:?}]: {} (chain: {})",
                        v.kind,
                        v.message,
                        v.call_chain.join(" -> ")
                    );
                }
                if audit_flags.wcet_manifest_json {
                    let rendered = serde_json::to_string_pretty(&m).map_err(|err| {
                        eprintln!("Error serializing WCET manifest: {err}");
                        1
                    })?;
                    println!("{rendered}");
                }
                mir_audit_passed = mir_audit_passed && m.passed;
            }
            if audit_flags.constant_time || audit_flags.ct_manifest_json {
                let m = buildlang::codegen::audit_mir_constant_time(mir, &outcome.source).map_err(
                    |err| {
                        eprintln!("Error: {err}");
                        1
                    },
                )?;
                for v in &m.violations {
                    eprintln!("Constant-time violation [{:?}]: {}", v.kind, v.message);
                }
                if audit_flags.ct_manifest_json {
                    let rendered = serde_json::to_string_pretty(&m).map_err(|err| {
                        eprintln!("Error serializing constant-time manifest: {err}");
                        1
                    })?;
                    println!("{rendered}");
                }
                if audit_flags.constant_time {
                    mir_audit_passed = mir_audit_passed && m.passed;
                }
            }
            if audit_flags.strict_determinism || audit_flags.det_manifest_json {
                let m = buildlang::codegen::audit_mir_determinism(mir, &outcome.source).map_err(
                    |err| {
                        eprintln!("Error: {err}");
                        1
                    },
                )?;
                for v in &m.violations {
                    eprintln!(
                        "Determinism violation [{:?}]: {} (chain: {})",
                        v.kind,
                        v.message,
                        v.call_chain.join(" -> ")
                    );
                }
                if audit_flags.det_manifest_json {
                    let rendered = serde_json::to_string_pretty(&m).map_err(|err| {
                        eprintln!("Error serializing determinism manifest: {err}");
                        1
                    })?;
                    println!("{rendered}");
                }
                if audit_flags.strict_determinism {
                    mir_audit_passed = mir_audit_passed && m.passed;
                }
            }
        }

        if audit_flags.no_ub_arith || audit_flags.arith_manifest_json {
            let m = buildlang::codegen::audit_mir_arith_safety(mir, &outcome.source).map_err(
                |err| {
                    eprintln!("Error: {err}");
                    1
                },
            )?;
            for v in &m.violations {
                eprintln!(
                    "Arith-UB violation [{:?}]: {} (chain: {})",
                    v.kind,
                    v.message,
                    v.call_chain.join(" -> ")
                );
            }
            if audit_flags.arith_manifest_json {
                let rendered = serde_json::to_string_pretty(&m).map_err(|err| {
                    eprintln!("Error serializing arithmetic soundness manifest: {err}");
                    1
                })?;
                println!("{rendered}");
            }
            if audit_flags.no_ub_arith {
                mir_audit_passed = mir_audit_passed && m.passed;
            }
        }

        if (!run_sovereign && audit_flags.strict_ownership) || audit_flags.ownership_manifest_json {
            let m = buildlang::codegen::audit_mir_ownership_safety(mir, &outcome.source).map_err(
                |err| {
                    eprintln!("Error: {err}");
                    1
                },
            )?;
            for v in &m.violations {
                eprintln!(
                    "Ownership violation [{:?}]: {} (chain: {})",
                    v.kind,
                    v.message,
                    v.call_chain.join(" -> ")
                );
            }
            if audit_flags.ownership_manifest_json {
                let rendered = serde_json::to_string_pretty(&m).map_err(|err| {
                    eprintln!("Error serializing ownership safety manifest: {err}");
                    1
                })?;
                println!("{rendered}");
            }
            if audit_flags.strict_ownership {
                mir_audit_passed = mir_audit_passed && m.passed;
            }
        }
    }

    let policy_passed = policy_decision
        .as_ref()
        .map(|decision| decision.violations.is_empty())
        .unwrap_or(true);
    if outcome.parse_errors.is_empty()
        && outcome.type_errors.is_empty()
        && policy_passed
        && mir_audit_passed
    {
        Ok(())
    } else {
        Err(1)
    }
}

// =============================================================================
// C COMPILER DISCOVERY AND INVOCATION
// =============================================================================

/// Try to locate a working C compiler on the system.
///
/// On Windows: tries `cl.exe` (MSVC), then `gcc`, then `clang`.
/// On Unix: tries `cc`, then `gcc`, then `clang`.
///
/// Returns the compiler command name if found.
fn find_c_compiler() -> Option<String> {
    if let Ok(cc_override) = std::env::var("BUILDC_CC") {
        let trimmed = cc_override.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    // First: try compilers already in PATH (prefer gcc/clang on Windows to avoid
    // slow cmd.exe/vcvars overhead and enable PCH + -O3 vectorization).
    let candidates: &[&str] = if cfg!(windows) {
        &["gcc", "clang", "cl.exe", "cl"]
    } else {
        &["cc", "gcc", "clang"]
    };

    for &compiler in candidates {
        let probe = std::process::Command::new(compiler)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();

        let ok = match probe {
            // cl.exe has no `--version`: it prints its banner and exits 2, so
            // for the cl family a successful SPAWN proves presence (requiring
            // exit 0 wrongly skipped a functional PATH cl and fell through to
            // gcc/clang or the hardcoded VS-root fallback).
            Ok(status) => status.success() || compiler.starts_with("cl"),
            Err(_) if compiler.starts_with("cl") => std::process::Command::new(compiler)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|_| true)
                .unwrap_or(false),
            Err(_) => false,
        };

        if ok {
            return Some(compiler.to_string());
        }
    }

    // Second (Windows only): auto-discover MSVC from Visual Studio BuildTools
    #[cfg(windows)]
    {
        if let Some(cl_path) = find_msvc_cl() {
            return Some(cl_path);
        }
    }

    None
}

/// Locate `spirv-val` (from the Vulkan SDK / SPIRV-Tools). Returns the program
/// to invoke, preferring one already on PATH; falls back to a known Vulkan SDK
/// bin path on Windows. `None` means the tool is absent and validation is
/// skipped gracefully (mirrors `find_c_compiler`'s absence-is-graceful policy).
fn find_spirv_val() -> Option<String> {
    let candidates: &[&str] = if cfg!(windows) {
        &["spirv-val", "spirv-val.exe"]
    } else {
        &["spirv-val"]
    };
    for &tool in candidates {
        let ok = std::process::Command::new(tool)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Some(tool.to_string());
        }
    }
    #[cfg(windows)]
    {
        let sdk = r"C:\VulkanSDK\1.4.341.1\Bin\spirv-val.exe";
        if std::path::Path::new(sdk).is_file() {
            return Some(sdk.to_string());
        }
    }
    None
}

/// Run `spirv-val` on an emitted module. Returns `Ok(())` on validation success,
/// `Err(stderr)` on a non-zero exit (the caller fails the build), or `Ok(())`
/// with a printed skip if the tool is absent.
fn validate_spirv_module(spv_path: &std::path::Path) -> Result<(), String> {
    let Some(tool) = find_spirv_val() else {
        println!("  spirv-val: not found on PATH; skipping validation");
        return Ok(());
    };
    match std::process::Command::new(&tool)
        .arg("--target-env")
        .arg("vulkan1.0")
        .arg(spv_path)
        .output()
    {
        Ok(result) if result.status.success() => {
            println!("  spirv-val: PASSED (Vulkan 1.0)");
            Ok(())
        }
        Ok(result) => {
            let stderr = String::from_utf8_lossy(&result.stderr);
            Err(stderr.trim().to_string())
        }
        Err(e) => Err(format!("failed to invoke spirv-val: {}", e)),
    }
}

/// Find vcvarsall.bat from Visual Studio installation.
#[cfg(windows)]
#[allow(dead_code)]
fn find_vcvars_bat() -> Option<String> {
    let vs_roots = [
        r"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools",
        r"C:\Program Files\Microsoft Visual Studio\2022\BuildTools",
        r"C:\Program Files (x86)\Microsoft Visual Studio\2022\Community",
        r"C:\Program Files\Microsoft Visual Studio\2022\Community",
        r"C:\Program Files (x86)\Microsoft Visual Studio\2022\Professional",
        r"C:\Program Files (x86)\Microsoft Visual Studio\2022\Enterprise",
    ];

    for vs_root in &vs_roots {
        let vcvars = std::path::PathBuf::from(vs_root).join(r"VC\Auxiliary\Build\vcvarsall.bat");
        if vcvars.is_file() {
            return Some(vcvars.to_string_lossy().to_string());
        }
    }
    None
}

/// Auto-discover MSVC cl.exe from Visual Studio BuildTools installation.
/// Searches common install paths and sets INCLUDE/LIB/PATH environment
/// variables so cl.exe can find headers and libraries.
#[cfg(windows)]
fn find_msvc_cl() -> Option<String> {
    use std::path::PathBuf;

    let vs_roots = [
        r"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools",
        r"C:\Program Files\Microsoft Visual Studio\2022\BuildTools",
        r"C:\Program Files (x86)\Microsoft Visual Studio\2022\Community",
        r"C:\Program Files\Microsoft Visual Studio\2022\Community",
        r"C:\Program Files (x86)\Microsoft Visual Studio\2022\Professional",
        r"C:\Program Files (x86)\Microsoft Visual Studio\2022\Enterprise",
    ];

    for vs_root in &vs_roots {
        let vc_tools = PathBuf::from(vs_root).join(r"VC\Tools\MSVC");
        if !vc_tools.is_dir() {
            continue;
        }

        // Find the latest MSVC version directory
        let mut versions: Vec<_> = std::fs::read_dir(&vc_tools)
            .ok()?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        versions.sort();

        let msvc_ver = versions.last()?;
        let msvc_dir = vc_tools.join(msvc_ver);
        let cl_exe = msvc_dir.join(r"bin\Hostx64\x64\cl.exe");

        if !cl_exe.is_file() {
            continue;
        }

        // Find Windows SDK
        let sdk_root = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10");
        let sdk_include = sdk_root.join("Include");
        let sdk_lib = sdk_root.join("Lib");

        // Find latest SDK version
        let sdk_ver = if sdk_include.is_dir() {
            let mut sdk_versions: Vec<_> = std::fs::read_dir(&sdk_include)
                .ok()
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .filter(|e| e.path().is_dir())
                        .map(|e| e.file_name().to_string_lossy().to_string())
                        .collect()
                })
                .unwrap_or_default();
            sdk_versions.sort();
            sdk_versions.last().cloned().unwrap_or_default()
        } else {
            String::new()
        };

        // Set INCLUDE
        let msvc_include = msvc_dir.join("include");
        let ucrt_include = sdk_include.join(&sdk_ver).join("ucrt");
        let um_include = sdk_include.join(&sdk_ver).join("um");
        let shared_include = sdk_include.join(&sdk_ver).join("shared");

        let include_path = format!(
            "{};{};{};{}",
            msvc_include.display(),
            ucrt_include.display(),
            um_include.display(),
            shared_include.display(),
        );

        // Set LIB
        let msvc_lib = msvc_dir.join(r"lib\x64");
        let ucrt_lib = sdk_lib.join(&sdk_ver).join(r"ucrt\x64");
        let um_lib = sdk_lib.join(&sdk_ver).join(r"um\x64");

        let lib_path = format!(
            "{};{};{}",
            msvc_lib.display(),
            ucrt_lib.display(),
            um_lib.display(),
        );

        // Set PATH to include the bin directory
        let bin_dir = msvc_dir.join(r"bin\Hostx64\x64");
        let current_path = std::env::var("PATH").unwrap_or_default();
        let new_path = format!("{};{}", bin_dir.display(), current_path);

        // Apply environment variables globally for this process.
        // This ensures cl.exe can find headers and libraries when invoked.
        std::env::set_var("INCLUDE", &include_path);
        std::env::set_var("LIB", &lib_path);
        std::env::set_var("PATH", &new_path);

        // Also store the paths for explicit use by invoke_c_compiler
        std::env::set_var("BUILDLANG_MSVC_INCLUDE", &include_path);
        std::env::set_var("BUILDLANG_MSVC_LIB", &lib_path);
        std::env::set_var("BUILDLANG_MSVC_BIN", bin_dir.to_string_lossy().as_ref());

        return Some(cl_exe.to_string_lossy().to_string());
    }

    None
}

/// Build the argument list for the chosen C compiler and invoke it.
///
/// `c_file`    - path to the generated `.c` source
/// `exe_file`  - desired output executable path
/// `opt_level` - optimization level (0 = debug `-g`, 1 = `-O1`, 2 = `-O2` + vectorize, 3+ = `-O3` + vectorize)
/// `compiler`  - the C compiler command (e.g. "gcc", "cl.exe")
///
/// Returns `Ok(())` on success, `Err(code)` on failure.
fn invoke_c_compiler(
    compiler: &str,
    c_file: &std::path::Path,
    exe_file: &std::path::Path,
    opt_level: u8,
    user_libs: &[String],
) -> Result<(), i32> {
    invoke_c_compiler_with(compiler, c_file, exe_file, opt_level, false, user_libs)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FreestandingTarget {
    LinuxX86_64,
    LinuxAarch64,
    WindowsX86_64Gnu,
    WindowsX86_64Msvc,
    MacosAarch64,
}

fn detect_freestanding_target(compiler: &str, is_msvc: bool) -> Option<(FreestandingTarget, bool)> {
    if is_msvc {
        if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            return Some((FreestandingTarget::WindowsX86_64Msvc, false));
        }
        return None;
    }
    let machine = std::process::Command::new(compiler)
        .arg("-dumpmachine")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    let host_arch = std::env::consts::ARCH;
    let host_os = std::env::consts::OS;
    if !machine.is_empty() {
        let is_x64 = machine.starts_with("x86_64") || machine.starts_with("amd64");
        let is_arm64 = machine.starts_with("aarch64") || machine.starts_with("arm64");
        if is_x64 && machine.contains("linux") {
            let is_cross = !(host_os == "linux" && host_arch == "x86_64");
            return Some((FreestandingTarget::LinuxX86_64, is_cross));
        }
        if is_arm64 && machine.contains("linux") {
            let is_cross = !(host_os == "linux" && host_arch == "aarch64");
            return Some((FreestandingTarget::LinuxAarch64, is_cross));
        }
        if is_x64
            && (machine.contains("mingw") || machine.contains("windows") || machine.contains("w64"))
        {
            let is_cross = !(host_os == "windows" && host_arch == "x86_64");
            return Some((FreestandingTarget::WindowsX86_64Gnu, is_cross));
        }
        if is_arm64 && (machine.contains("apple") || machine.contains("darwin")) {
            let is_cross = !(host_os == "macos" && host_arch == "aarch64");
            return Some((FreestandingTarget::MacosAarch64, is_cross));
        }
        return None;
    }
    match (host_os, host_arch) {
        ("linux", "x86_64") => Some((FreestandingTarget::LinuxX86_64, false)),
        ("linux", "aarch64") => Some((FreestandingTarget::LinuxAarch64, false)),
        ("windows", "x86_64") => Some((FreestandingTarget::WindowsX86_64Gnu, false)),
        ("macos", "aarch64") => Some((FreestandingTarget::MacosAarch64, false)),
        _ => None,
    }
}

fn c_file_supports_freestanding(c_file: &std::path::Path) -> bool {
    let Ok(c_src) = std::fs::read_to_string(c_file) else {
        return false;
    };
    let Some(user_body) = c_src.split("#endif /* BL_FREESTANDING */").nth(1) else {
        return false;
    };
    ![
        "build_vec_",
        "build_hvec_",
        "map_",
        "build_read_",
        "build_string_concat",
        "build_string_replace",
        "build_string_repeat",
        "build_string_to_upper",
        "build_string_to_lower",
        "build_string_sha256",
        "build_string_split",
        "build_string_lines",
        "build_format_",
        "fopen(",
        "pthread_",
        "malloc(",
        "realloc(",
        "calloc(",
        "double ",
        "float ",
    ]
    .iter()
    .any(|sym| user_body.contains(sym))
}

fn c_file_info_for_freestanding(c_file: &std::path::Path) -> (bool, bool) {
    let Ok(c_src) = std::fs::read_to_string(c_file) else {
        return (false, false);
    };
    let Some(user_body) = c_src.split("#endif /* BL_FREESTANDING */").nth(1) else {
        return (false, false);
    };
    let uses_argv = user_body.contains("build_args_count") || user_body.contains("build_args_get");
    let fn_defs = user_body
        .matches(
            "
static ",
        )
        .count();
    let multi_fn = fn_defs > 32 || user_body.len() > 48_000;
    (uses_argv, multi_fn)
}

fn invoke_c_compiler_with(
    compiler: &str,
    c_file: &std::path::Path,
    exe_file: &std::path::Path,
    opt_level: u8,
    native_cpu: bool,
    user_libs: &[String],
) -> Result<(), i32> {
    let release = opt_level > 0;
    let is_msvc =
        compiler.starts_with("cl") || compiler.ends_with("cl.exe") || compiler.ends_with("cl");

    let mut cmd = std::process::Command::new(compiler);

    if is_msvc {
        if opt_level >= 3
            && user_libs.is_empty()
            && detect_freestanding_target(compiler, true)
                == Some((FreestandingTarget::WindowsX86_64Msvc, false))
            && c_file_supports_freestanding(c_file)
        {
            let (uses_argv, _) = c_file_info_for_freestanding(c_file);
            let no_argv_def = if uses_argv {
                ""
            } else {
                " /DBL_FREESTANDING_NO_ARGV=1"
            };
            let c_path = c_file.to_string_lossy().replace('/', "\\");
            let exe_path = exe_file.to_string_lossy().replace('/', "\\");
            let fs_ok = if let (Ok(inc), Ok(lib), Ok(bin)) = (
                std::env::var("BUILDLANG_MSVC_INCLUDE"),
                std::env::var("BUILDLANG_MSVC_LIB"),
                std::env::var("BUILDLANG_MSVC_BIN"),
            ) {
                let bat_path = c_file.with_extension("fs.bat");
                let bat_content = format!(
                    "set \"INCLUDE={}\"\r\nset \"LIB={}\"\r\nset \"PATH={};%PATH%\"\r\ncl.exe /nologo /W0 /std:c11 /fp:precise /O2 /GS- /Gs1048576 /Zl /Gy /Gw /DBL_FREESTANDING_WINDOWS_X86_64=1{} \"{}\" /Fe\"{}\" /link /NODEFAULTLIB /SUBSYSTEM:CONSOLE /ENTRY:__bl_pe64_start /OPT:REF /OPT:ICF /INCREMENTAL:NO /MANIFEST:NO kernel32.lib 1>&2\r\n",
                    inc, lib, bin, no_argv_def, c_path, exe_path
                );
                std::fs::write(&bat_path, &bat_content).is_ok()
                    && std::process::Command::new("cmd.exe")
                        .args(["/C", &bat_path.to_string_lossy().replace('/', "\\")])
                        .output()
                        .is_ok_and(|o| o.status.success())
                    && exe_file.exists()
            } else {
                let mut msvc_cmd = std::process::Command::new(compiler);
                msvc_cmd.args([
                    "/nologo",
                    "/W0",
                    "/std:c11",
                    "/fp:precise",
                    "/O2",
                    "/GS-",
                    "/Gs1048576",
                    "/Zl",
                    "/Gy",
                    "/Gw",
                    "/DBL_FREESTANDING_WINDOWS_X86_64=1",
                ]);
                if !uses_argv {
                    msvc_cmd.arg("/DBL_FREESTANDING_NO_ARGV=1");
                }
                msvc_cmd
                    .arg(c_file)
                    .arg(format!("/Fe:{}", exe_file.display()))
                    .args([
                        "/link",
                        "/NODEFAULTLIB",
                        "/SUBSYSTEM:CONSOLE",
                        "/ENTRY:__bl_pe64_start",
                        "/OPT:REF",
                        "/OPT:ICF",
                        "/INCREMENTAL:NO",
                        "/MANIFEST:NO",
                        "kernel32.lib",
                    ])
                    .output()
                    .is_ok_and(|o| o.status.success())
                    && exe_file.exists()
            };
            if fs_ok {
                return Ok(());
            }
        }
        // On Windows, write a temporary .bat file that sets the MSVC
        // environment and calls cl.exe. This avoids quoting issues
        // with PowerShell and cmd.exe invocations.
        let c_path = c_file.to_string_lossy().replace('/', "\\");
        let _exe_path = exe_file.to_string_lossy().replace('/', "\\");
        let opt_flag = if release { "/O2" } else { "/Zi" };

        if let (Ok(inc), Ok(lib), Ok(bin)) = (
            std::env::var("BUILDLANG_MSVC_INCLUDE"),
            std::env::var("BUILDLANG_MSVC_LIB"),
            std::env::var("BUILDLANG_MSVC_BIN"),
        ) {
            let bat_path = c_file.with_extension("bat");
            let exe_path = exe_file.to_string_lossy().replace('/', "\\");
            // Write bat file with MSVC env setup and compilation
            let mut all_libs: Vec<String> = host_c_link_libraries(true)
                .iter()
                .map(|s| s.to_string())
                .collect();
            all_libs.extend(user_link_flags(user_libs, true));
            let bat_content = format!(
                "set \"INCLUDE={}\"\r\nset \"LIB={}\"\r\nset \"PATH={};%PATH%\"\r\ncl.exe /nologo /W0 /std:c11 {} {} \"{}\" /Fe\"{}\" {} 1>&2\r\n",
                inc,
                lib,
                bin,
                c_fp_flags(true).join(" "),
                opt_flag,
                c_path,
                exe_path,
                all_libs.join(" ")
            );
            std::fs::write(&bat_path, &bat_content).map_err(|e| {
                eprintln!("Failed to write build script: {}", e);
                1
            })?;

            cmd = std::process::Command::new("cmd.exe");
            cmd.args(&["/C", &bat_path.to_string_lossy().replace('/', "\\")]);
            if let Some(parent) = c_file.parent() {
                cmd.current_dir(parent);
            }
        } else {
            // Direct invocation fallback
            cmd.arg(c_file);
            cmd.arg(format!("/Fe:{}", exe_file.display()));
            cmd.arg("/std:c11");
            if release {
                cmd.arg("/O2");
            } else {
                cmd.arg("/Zi");
            }
            cmd.arg("/nologo");
            cmd.arg("/W0");
            cmd.args(c_fp_flags(true));
            cmd.args(host_c_link_libraries(true));
            cmd.args(user_link_flags(user_libs, true));
        }
    } else {
        // GCC / Clang / cc - POSIX-style flags
        let mut c_flags: Vec<&str> = Vec::with_capacity(16);
        c_flags.push("-std=c99");
        c_flags.extend_from_slice(c_fp_flags(false));
        match opt_level {
            0 => {
                c_flags.push("-g");
            }
            1 => {
                c_flags.push("-O1");
            }
            2 => {
                c_flags.push("-O2");
                c_flags.extend_from_slice(c_vector_flags(compiler));
            }
            _ => {
                c_flags.push("-O3");
                c_flags.extend_from_slice(c_vector_flags(compiler));
                c_flags.extend(c_o3_extra_flags(compiler, native_cpu));
            }
        }
        if native_cpu && opt_level < 3 {
            c_flags.extend_from_slice(c_native_cpu_flags(compiler));
        }
        let mut all_link_libs: Vec<String> = host_c_link_libraries(false)
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        all_link_libs.extend(user_link_flags(user_libs, false));

        if opt_level >= 3 && user_libs.is_empty() && c_file_supports_freestanding(c_file) {
            if let Some((fs_target, is_cross)) = detect_freestanding_target(compiler, false) {
                let (uses_argv, multi_fn) = c_file_info_for_freestanding(c_file);
                let mut fs_cmd = std::process::Command::new(compiler);
                fs_cmd.arg("-pipe");
                match fs_target {
                    FreestandingTarget::LinuxX86_64 => {
                        fs_cmd.args([
                            "-DBL_FREESTANDING_LINUX_X86_64=1",
                            "-nostdlib",
                            "-static",
                            "-fno-pie",
                            "-no-pie",
                            "-fno-stack-protector",
                            "-fno-unwind-tables",
                            "-fno-asynchronous-unwind-tables",
                            "-ffunction-sections",
                            "-fdata-sections",
                            "-Wl,--gc-sections",
                            "-Wl,--build-id=none",
                            "-Wl,-z,noseparate-code",
                            "-Wl,-z,max-page-size=4096",
                            "-Wl,-N",
                            "-s",
                        ]);
                    }
                    FreestandingTarget::LinuxAarch64 => {
                        fs_cmd.args([
                            "-DBL_FREESTANDING_LINUX_AARCH64=1",
                            "-nostdlib",
                            "-static",
                            "-fno-pie",
                            "-no-pie",
                            "-fno-stack-protector",
                            "-fno-unwind-tables",
                            "-fno-asynchronous-unwind-tables",
                            "-ffunction-sections",
                            "-fdata-sections",
                            "-Wl,--gc-sections",
                            "-Wl,--build-id=none",
                            "-Wl,-z,noseparate-code",
                            "-Wl,-z,max-page-size=4096",
                            "-Wl,-N",
                            "-s",
                        ]);
                    }
                    FreestandingTarget::WindowsX86_64Gnu => {
                        // Omit `-fdata-sections` on COFF/PE64 so `.bss` remains virtual on disk (~6-8 KiB `.exe`).
                        fs_cmd.args([
                            "-DBL_FREESTANDING_WINDOWS_X86_64=1",
                            "-nostdlib",
                            "-fno-ident",
                            "-fno-stack-protector",
                            "-fno-unwind-tables",
                            "-fno-asynchronous-unwind-tables",
                            "-ffunction-sections",
                            "-Wl,--gc-sections",
                            "-Wl,-e,__bl_pe64_start",
                            "-Wl,--subsystem,console",
                            "-s",
                        ]);
                        if !uses_argv {
                            fs_cmd.arg("-DBL_FREESTANDING_NO_ARGV=1");
                        }
                    }
                    FreestandingTarget::MacosAarch64 => {
                        fs_cmd.args([
                            "-DBL_FREESTANDING_MACOS_AARCH64=1",
                            "-fno-stack-protector",
                            "-fno-unwind-tables",
                            "-fno-asynchronous-unwind-tables",
                            "-ffunction-sections",
                            "-fdata-sections",
                            "-Wl,-dead_strip",
                            "-Wl,-S",
                        ]);
                    }
                    FreestandingTarget::WindowsX86_64Msvc => {}
                }
                fs_cmd.arg(c_file);
                fs_cmd.arg("-o");
                fs_cmd.arg(exe_file);
                for &flag in &c_flags {
                    if multi_fn {
                        if flag == "-funroll-loops" {
                            continue;
                        }
                        if flag == "-O3" {
                            fs_cmd.args([
                                "-Os",
                                "-fno-tree-vectorize",
                                "-fno-align-functions",
                                "-fno-align-loops",
                                "-fno-align-jumps",
                                "-fno-align-labels",
                            ]);
                            continue;
                        }
                    }
                    if is_cross
                        && (flag.starts_with("-march=native")
                            || flag.starts_with("-mcpu=native")
                            || flag.starts_with("-Wa,-muse-unaligned-vector-move"))
                    {
                        continue;
                    }
                    fs_cmd.arg(flag);
                }
                match fs_target {
                    FreestandingTarget::WindowsX86_64Gnu => {
                        fs_cmd.arg("-lkernel32");
                    }
                    FreestandingTarget::MacosAarch64 => {
                        fs_cmd.arg("-lSystem");
                    }
                    _ => {}
                }
                if let Ok(fs_out) = fs_cmd.output() {
                    if fs_out.status.success() {
                        if !exe_file.exists() && exe_file.with_extension("exe").exists() {
                            let _ = std::fs::rename(exe_file.with_extension("exe"), exe_file);
                        }
                        if exe_file.exists() {
                            return Ok(());
                        }
                    }
                }
            }
        }

        if pch_cache::try_fast_pch_compile(compiler, c_file, exe_file, &c_flags, &all_link_libs) {
            return Ok(());
        }

        cmd.arg("-pipe");
        cmd.arg(c_file);
        cmd.arg("-o");
        cmd.arg(exe_file);
        cmd.args(&c_flags);
        cmd.args(&all_link_libs);
    }

    let output = cmd.output().map_err(|e| {
        eprintln!("Failed to invoke C compiler '{}': {}", compiler, e);
        1
    })?;

    if output.status.success() {
        if !exe_file.exists() {
            eprintln!(
                "Warning: C compiler succeeded but executable not found at {}",
                exe_file.display()
            );
        }
        Ok(())
    } else {
        eprintln!(
            "C compilation failed (exit code: {:?}):",
            output.status.code()
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.is_empty() {
            eprintln!("{}", stderr);
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !stdout.is_empty() {
            eprintln!("{}", stdout);
        }
        Err(1)
    }
}

/// Floating-point flags for every C compile the backend drives (DETMATH):
/// no contraction into fused multiply-add and no fast-math, so each `+ - * /`
/// rounds once, in the order written. The generated C repeats this with
/// pragmas for hosts that compile it themselves.
pub(crate) fn c_fp_flags(is_msvc: bool) -> &'static [&'static str] {
    if is_msvc {
        &["/fp:precise"]
    } else {
        &["-ffp-contract=off", "-fno-fast-math"]
    }
}

/// Release builds also let gcc and clang vectorize loops that need a runtime alias
/// check: at plain `-O2` gcc uses its "very cheap" cost model, which refuses to
/// version a loop for aliasing, so a loop over several slices stayed scalar.
/// Clang accepts `-ftree-vectorize` but rejects gcc-only `-fvect-cost-model=dynamic`,
/// so only pass `-fvect-cost-model=dynamic` when invoking gcc.
/// This changes no result: with `-ffp-contract=off -fno-fast-math` (DETMATH) the
/// vectorizer never reassociates or fuses floating-point operations.
pub(crate) fn c_vector_flags(compiler: &str) -> &'static [&'static str] {
    c_vector_flags_for(compiler, std::env::consts::OS)
}

fn c_vector_flags_for(compiler: &str, target_os: &str) -> &'static [&'static str] {
    let lower = std::path::Path::new(compiler)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(compiler)
        .to_ascii_lowercase();
    if lower.contains("clang") || (target_os == "macos" && !lower.contains("gcc")) {
        &["-ftree-vectorize"]
    } else {
        &["-ftree-vectorize", "-fvect-cost-model=dynamic"]
    }
}

/// Extra C compiler flags at `-O 3` plus optional host-native ISA tuning
/// (`--native-cpu`). Preserves DETMATH 0-ULP determinism (`-ffp-contract=off -fno-fast-math`).
fn c_o3_extra_flags(compiler: &str, native_cpu: bool) -> Vec<&'static str> {
    c_o3_extra_flags_for(compiler, std::env::consts::OS, native_cpu)
}

fn c_o3_extra_flags_for(compiler: &str, target_os: &str, native_cpu: bool) -> Vec<&'static str> {
    let lower = std::path::Path::new(compiler)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(compiler)
        .to_ascii_lowercase();
    let is_clang = lower.contains("clang") || (target_os == "macos" && !lower.contains("gcc"));
    let mut flags = vec!["-fomit-frame-pointer", "-funroll-loops", "-fno-math-errno"];
    if native_cpu {
        flags.extend_from_slice(c_native_cpu_flags_for(compiler, target_os));
        flags.push("-flto");
        if !is_clang {
            flags.push("-fipa-pta");
        }
    }
    flags
}

fn c_native_cpu_flags(compiler: &str) -> &'static [&'static str] {
    c_native_cpu_flags_for(compiler, std::env::consts::OS)
}

fn c_native_cpu_flags_for(compiler: &str, target_os: &str) -> &'static [&'static str] {
    let lower = std::path::Path::new(compiler)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(compiler)
        .to_ascii_lowercase();
    if target_os == "macos" && !lower.contains("gcc") {
        &["-mcpu=native"]
    } else if target_os == "windows" && !lower.contains("clang") {
        // MinGW-w64 GCC Bug #54412: Win64 SEH only aligns RSP to 16 bytes, so AVX2/AVX-512
        // 32-byte aligned stack spills (`vmovdqa`) under `-march=native` fault with
        // 0xC0000005 unless unaligned vector moves are emitted by the assembler.
        &["-march=native", "-Wa,-muse-unaligned-vector-move"]
    } else {
        &["-march=native"]
    }
}

fn host_c_link_libraries(is_msvc: bool) -> &'static [&'static str] {
    c_link_libraries(std::env::consts::OS, is_msvc)
}

fn c_link_libraries(target_os: &str, is_msvc: bool) -> &'static [&'static str] {
    match (target_os, is_msvc) {
        ("windows", true) => &["ws2_32.lib"],
        ("windows", false) => &["-lws2_32"],
        // -pthread: the par_for / par_map pool (M5) uses POSIX threads.
        (_, false) => &["-lm", "-pthread"],
        _ => &[],
    }
}

/// Format user-declared FFI libraries (from extern blocks' `link "..."`
/// clauses) as C compiler arguments. MSVC takes `name.lib`; gcc/clang/cc take
/// `-lname`. The actual library resolution is handled by the C toolchain.
fn user_link_flags(libs: &[String], is_msvc: bool) -> Vec<String> {
    libs.iter()
        .map(|lib| {
            if is_msvc {
                format!("{lib}.lib")
            } else {
                format!("-l{lib}")
            }
        })
        .collect()
}

// =============================================================================
// BUILD COMMAND
// =============================================================================

/// Fail closed on recovered parse errors before an artifact is produced.
///
/// `Parser::parse` returns `Ok` even when it recovered from errors, so the type
/// checker can still see the file's valid items. That is right for `check`,
/// `lint`, and the LSP, but a code-producing path must never emit from a
/// recovered (truncated) AST: a statement that fails to parse is dropped from
/// its block, and the code that remains type-checks and compiles to a silently
/// wrong result. Every artifact path calls this after `parse()` and returns its
/// `Err` so the failure is located, not silent. Returns `Ok(())` when the
/// parser recovered nothing (no errors), so a clean parse is unaffected.
fn report_parse_errors(
    path: &Path,
    source_file: &SourceFile,
    errors: &[ParseError],
) -> Result<(), i32> {
    if errors.is_empty() {
        return Ok(());
    }
    for err in errors {
        let line = source_file.lookup_line(err.span.start);
        let line_start = source_file.line_start(line).unwrap_or(err.span.start);
        let col = err.span.start.0.saturating_sub(line_start.0) as usize;
        eprintln!(
            "error[{}:{}:{}]: [{}] {}",
            path.display(),
            line + 1,
            col + 1,
            diag_codes::parse_code(&err.kind),
            err.message()
        );
        if let Some(src_line) = source_file.source().lines().nth(line) {
            eprintln!("  {} | {}", line + 1, src_line);
            let padding = format!("{}", line + 1).len();
            let underline_len = (err.span.end.0.saturating_sub(err.span.start.0) as usize).max(1);
            eprintln!(
                "  {} | {}{}",
                " ".repeat(padding),
                " ".repeat(col),
                "^".repeat(underline_len.min(src_line.len().saturating_sub(col)))
            );
        }
        for help in buildlang::diagnostics::help_lines(err.help.as_deref(), err.kind.suggestion()) {
            eprintln!("  help: {}", help);
        }
        for note in &err.notes {
            eprintln!("  note: {}", note);
        }
    }
    Err(1)
}

/// The full file check behind the MCP `check` tool. Human-readable failure
/// text from the driver goes to stderr; the report carries the diagnostics.
fn mcp_check_path(file: &Path) -> buildlang::diagnostics::Report {
    let mut early = None;
    let name = file.to_string_lossy().to_string();
    match run_check_reporting(file, &mut early) {
        Ok(outcome) => buildlang::diagnostics::Report::new(name, outcome.diagnostics),
        Err(_) => buildlang::diagnostics::Report::new(name, early.into_iter().collect()),
    }
}

/// `buildc explain [CODE]`: print one code's title, or the whole table.
fn cmd_explain(code: Option<&str>) -> Result<(), i32> {
    match code {
        None => {
            for info in diag_codes::CODES {
                println!("{}  {}", info.code, info.title);
            }
            Ok(())
        }
        Some(code) => match diag_codes::lookup(code) {
            Some(info) => {
                println!("{}: {}", info.code, info.title);
                println!(
                    "Codes are stable: a code never changes meaning. Run `buildc check --error-format=json` for the full diagnostic with spans and suggestions."
                );
                Ok(())
            }
            None => {
                eprintln!(
                    "error: unknown diagnostic code '{}'; run `buildc explain` for the list",
                    code
                );
                Err(1)
            }
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_build(
    path: &PathBuf,
    release: bool,
    emit: &str,
    keep_c: bool,
    target_str: &str,
    shader_model_str: &str,
    stdio_mode: StdioMode,
    superopt: bool,
    emit_cert: Option<&Path>,
    emit_gpu_cert: Option<&Path>,
    subgroup_strict_bit_exact: bool,
    strict_ownership: bool,
) -> Result<(), i32> {
    // Look for Build.toml or main.bld in the project directory
    let manifest_path = path.join("Build.toml");
    let main_path = if manifest_path.exists() {
        // Read manifest to find entry point
        path.join("src").join("main.bld")
    } else {
        // Look for main.bld directly
        let main_file = path.join("main.bld");
        if main_file.exists() {
            main_file
        } else {
            path.join("src").join("main.bld")
        }
    };

    if !main_path.exists() {
        eprintln!("Could not find entry point. Expected one of:");
        eprintln!("  - {}/main.bld", path.display());
        eprintln!("  - {}/src/main.bld", path.display());
        return Err(1);
    }

    let emit_c_only = emit == "c";
    let emit_header = emit == "header";
    let emit_staticlib = emit == "staticlib";

    // Resolve the code generation target.
    let target = parse_codegen_target(target_str).map_err(|err| {
        eprintln!("{}", err);
        1
    })?;
    reject_unsupported_stdio_mode(stdio_mode, target)?;
    let use_llvm = target == Target::LlvmIr;
    let use_spirv = target == Target::SpirV;
    let use_native =
        target == Target::X86_64 || target == Target::Arm64 || target == Target::Riscv64;
    let use_wasm = target == Target::Wasm;
    let use_shader = matches!(
        target,
        Target::Hlsl | Target::Glsl | Target::Msl | Target::Wgsl | Target::Verilog
    );
    let use_rust = target == Target::Rust;

    println!("Building project at '{}'", path.display());
    println!("Entry point: {}", main_path.display());
    println!("Mode: {}", if release { "release" } else { "debug" });
    println!("Target: {}", target);
    if emit_c_only && !use_llvm {
        println!("Emit: C source only");
    }
    println!();

    // Read source file
    let source = std::fs::read_to_string(&main_path).map_err(|e| {
        eprintln!("Error reading file '{}': {}", main_path.display(), e);
        1
    })?;

    // Resolve `// import <pkg>` and `use <pkg>;` directives
    let source = resolve_imports(&source, &main_path)?;

    // Expand `include!("path")` directives
    let inc_base = main_path.parent().unwrap_or(Path::new("."));
    let source = preprocess_includes(&source, inc_base)?;
    let source = if use_wasm {
        with_wasm_detmath(source)
    } else {
        source
    };

    let source_file = SourceFile::new(main_path.to_string_lossy(), source);

    // Tokenize
    let mut lexer = Lexer::new(&source_file);
    let tokens = lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error: {}", e);
        1
    })?;

    let total_steps = if emit_c_only
        || emit_header
        || use_llvm
        || use_native
        || use_wasm
        || use_spirv
        || use_shader
        || use_rust
    {
        4
    } else {
        5
    };
    println!("[1/{}] Lexing... OK ({} tokens)", total_steps, tokens.len());

    // Parse
    let mut parser = Parser::new(&source_file, tokens);
    let mut ast = parser.parse().map_err(|e| {
        eprintln!("Parse error: {}", e);
        for err in parser.errors() {
            eprintln!("  {}", err);
        }
        1
    })?;
    report_parse_errors(&main_path, &source_file, parser.errors())?;
    println!(
        "[2/{}] Parsing... OK ({} items)",
        total_steps,
        ast.items.len()
    );

    // Resolve `mod foo;` declarations - load and merge external module files
    let source_dir = main_path.parent().unwrap_or(Path::new("."));
    resolve_modules(&mut ast, source_dir, Some(main_path.as_path()))?;

    // Type check
    let mut ctx = TypeContext::new();
    let mut checker = TypeChecker::new(&mut ctx);
    checker.set_source_file(&source_file);
    checker.set_source_dir(source_dir.to_path_buf());
    checker.check_module(&ast);

    if checker.has_errors() {
        eprintln!("Type errors found:");
        for err in checker.errors() {
            eprintln!("  {}", err);
        }
        return Err(1);
    }
    println!("[3/{}] Type checking... OK", total_steps);

    // Code generation - pass source for macro string extraction
    let hlsl_sm = HlslShaderModel::parse(shader_model_str).map_err(|err| {
        eprintln!("Error: {err}");
        1
    })?;
    let mut codegen = CodeGenerator::with_source(&ctx, target, Arc::from(source_file.source()));
    codegen.hlsl_shader_model = hlsl_sm;
    codegen.set_stdio_mode(stdio_mode);
    codegen.opt_level = if release { 3 } else { 0 };
    codegen.superopt = superopt;
    codegen.gpu_tv = emit_gpu_cert.is_some();
    codegen.subgroup_strict_bit_exact = subgroup_strict_bit_exact;
    let generated = codegen.generate(&ast);
    let output = generated.map_err(|e| {
        report_codegen_error(&e, &source_file);
        for more in codegen.further_rejections() {
            report_codegen_error(more, &source_file);
        }
        1
    })?;
    if !codegen.linear_errors().is_empty() {
        eprintln!("Linear type errors found:");
        for err in codegen.linear_errors() {
            eprintln!("  {}", err);
        }
        return Err(1);
    }
    if strict_ownership {
        let Some(mir) = codegen.mir() else {
            eprintln!("Error: MIR module unavailable for --strict-ownership verification");
            return Err(1);
        };
        let manifest =
            buildlang::codegen::audit_mir_ownership_safety(mir, &main_path.to_string_lossy())
                .map_err(|err| {
                    eprintln!("Error: {err}");
                    1
                })?;
        if !manifest.passed {
            for v in &manifest.violations {
                eprintln!(
                    "Ownership violation [{:?}]: {} (chain: {})",
                    v.kind,
                    v.message,
                    v.call_chain.join(" -> ")
                );
            }
            return Err(1);
        }
    }
    if let (Some(cert_path), Some(cert)) = (emit_cert, codegen.superopt_cert()) {
        write_superopt_cert(cert, cert_path)?;
    }
    if let Some(gpu_cert_path) = emit_gpu_cert {
        if let Some(gpu_cert) = codegen.gpu_tv_cert() {
            write_gpu_tv_cert(gpu_cert, gpu_cert_path)?;
        } else {
            eprintln!(
                "Error: --emit-gpu-cert requires a GPU shader target (wgsl, hlsl, msl, spirv, glsl) with at least one #[compute] kernel"
            );
            return Err(1);
        }
    }
    println!(
        "[4/{}] Code generation ({})... OK ({} bytes)",
        total_steps,
        target,
        output.data.len()
    );

    // Write output
    let output_dir = path
        .join("target")
        .join(if release { "release" } else { "debug" });
    std::fs::create_dir_all(&output_dir).map_err(|e| {
        eprintln!("Failed to create output directory: {}", e);
        1
    })?;

    // --emit=header: write a C header declaring the `extern "C"` exports so
    // other languages can call into the compiled BuildLang code.
    if emit_staticlib && codegen.defines_main() {
        eprintln!(
            "error: a static library cannot define `fn main`; remove it, or build an executable"
        );
        return Err(1);
    }
    if emit_header || emit_staticlib {
        let header = codegen.c_export_header().unwrap_or_default();
        let header_file = output_dir.join("main.h");
        std::fs::write(&header_file, header.as_bytes()).map_err(|e| {
            eprintln!("Failed to write header file: {}", e);
            1
        })?;
    }
    if emit_header {
        let header_file = output_dir.join("main.h");
        println!("\nHeader generated!");
        println!("Output: {}", header_file.display());
        return Ok(());
    }

    if use_spirv {
        // SPIR-V target: write .spv binary
        let spv_output_file = output_dir.join("main.spv");
        std::fs::write(&spv_output_file, &output.data).map_err(|e| {
            eprintln!("Failed to write SPIR-V output: {}", e);
            1
        })?;
        println!("[5/5] SPIR-V written to {}", spv_output_file.display());
        println!();
        println!("Validate with: spirv-val {}", spv_output_file.display());
        return Ok(());
    } else if use_native {
        // x86-64 / ARM64 / RISC-V target: write assembly file
        let ext = match target {
            Target::X86_64 => "x86_64.s",
            Target::Riscv64 => "riscv64.s",
            _ => "aarch64.s",
        };
        let asm_output_file = output_dir.join(format!("main.{}", ext));
        std::fs::write(&asm_output_file, &output.data).map_err(|e| {
            eprintln!("Failed to write assembly output: {}", e);
            1
        })?;

        if !emit_c_only {
            // Try to assemble + link with system tools
            let assembler = match target {
                Target::X86_64 => {
                    if cfg!(windows) {
                        "ml64"
                    } else {
                        "as"
                    }
                }
                Target::Riscv64 => "riscv64-linux-gnu-as",
                _ => "aarch64-linux-gnu-as",
            };

            let asm_ok = std::process::Command::new(assembler)
                .arg("--version")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);

            if asm_ok {
                println!("[5/5] Assembling {} -> executable...", ext);
                // For now, output the assembly; full linking requires platform-specific logic
                println!();
                println!("Build successful! (assembly output)");
                println!("Output: {}", asm_output_file.display());
                println!();
                if target == Target::X86_64 {
                    if cfg!(windows) {
                        println!("To link: ml64 /Fe:main.exe {}", asm_output_file.display());
                    } else {
                        println!("To assemble and link:");
                        println!(
                            "  as {} -o main.o && ld main.o -o main -lc",
                            asm_output_file.display()
                        );
                    }
                } else if target == Target::Riscv64 {
                    println!("To cross-compile:");
                    println!("  riscv64-linux-gnu-as {} -o main.o && riscv64-linux-gnu-ld main.o -o main -lc", asm_output_file.display());
                } else {
                    println!("To cross-compile:");
                    println!("  aarch64-linux-gnu-as {} -o main.o && aarch64-linux-gnu-ld main.o -o main -lc", asm_output_file.display());
                }
                return Ok(());
            }

            println!();
            println!("Build successful! (assembly only - no assembler found)");
            println!("Output: {}", asm_output_file.display());
            return Ok(());
        }

        println!();
        println!("Build successful!");
        println!("Output: {}", asm_output_file.display());
        return Ok(());
    } else if use_shader {
        // HLSL/GLSL/MSL/WGSL target: write shader source file
        let (ext, label) = match target {
            Target::Hlsl => ("hlsl", "HLSL"),
            Target::Glsl => ("glsl", "GLSL"),
            Target::Msl => ("metal", "MSL"),
            Target::Wgsl => ("wgsl", "WGSL"),
            Target::Verilog => ("v", "Verilog RTL"),
            _ => unreachable!(),
        };
        let shader_output_file = output_dir.join(format!("main.{}", ext));
        std::fs::write(&shader_output_file, &output.data).map_err(|e| {
            eprintln!("Failed to write {} output: {}", label, e);
            1
        })?;
        println!();
        println!("Build successful!");
        println!("Output: {} ({})", shader_output_file.display(), label);
        return Ok(());
    } else if use_wasm {
        // WebAssembly target: write .wasm binary
        let wasm_output_file = output_dir.join("main.wasm");
        std::fs::write(&wasm_output_file, &output.data).map_err(|e| {
            eprintln!("Failed to write WebAssembly output: {}", e);
            1
        })?;

        println!();
        println!("Build successful!");
        println!("Output: {}", wasm_output_file.display());
        println!();
        println!("Run: {}", "the module imports env.print_i64, env.print_u64, env.print_f64, env.print_bool and env.print_str(ptr, len), and exports memory, __alloc, __str_new and every function it defines; load it in a browser or Node with compiler/wasm/loader.js or WebAssembly.instantiate");
        return Ok(());
    } else if use_llvm {
        // LLVM IR target: write .ll file
        let ll_output_file = output_dir.join("main.ll");
        std::fs::write(&ll_output_file, &output.data).map_err(|e| {
            eprintln!("Failed to write LLVM IR output: {}", e);
            1
        })?;

        // If --emit=exe (default), try to compile the .ll to an executable with clang
        if !emit_c_only {
            let exe_name = if cfg!(windows) { "main.exe" } else { "main" };
            let exe_output_file = output_dir.join(exe_name);

            // Check if clang is available
            let clang_ok = std::process::Command::new("clang")
                .arg("--version")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);

            if clang_ok {
                println!("[5/5] Compiling LLVM IR -> executable (using clang)...");

                let mut cmd = std::process::Command::new("clang");
                cmd.arg(&ll_output_file);
                cmd.arg("-o");
                cmd.arg(&exe_output_file);
                if release {
                    cmd.arg("-O2");
                } else {
                    cmd.arg("-g");
                }
                if !cfg!(windows) {
                    cmd.arg("-lm");
                }

                let clang_output = cmd.output().map_err(|e| {
                    eprintln!("Failed to invoke clang: {}", e);
                    1
                })?;

                if clang_output.status.success() {
                    println!("     Compilation... OK");
                    println!();
                    println!("Build successful!");
                    println!("Output: {}", exe_output_file.display());
                    return Ok(());
                } else {
                    eprintln!("clang compilation failed:");
                    let stderr = String::from_utf8_lossy(&clang_output.stderr);
                    if !stderr.is_empty() {
                        eprintln!("{}", stderr);
                    }
                    return Err(1);
                }
            } else {
                println!();
                println!("Build successful! (LLVM IR only)");
                println!("Output: {}", ll_output_file.display());
                println!();
                if cfg!(windows) {
                    println!("To compile to executable, install clang and run:");
                    println!(
                        "  clang {} -o {}",
                        ll_output_file.display(),
                        output_dir.join("main.exe").display()
                    );
                } else {
                    println!("To compile to executable, install clang and run:");
                    println!(
                        "  clang {} -o {} -lm",
                        ll_output_file.display(),
                        output_dir.join("main").display()
                    );
                }
                return Ok(());
            }
        }

        println!();
        println!("Build successful!");
        println!("Output: {}", ll_output_file.display());
        return Ok(());
    } else if use_rust {
        let rs_output_file = output_dir.join("main.rs");
        std::fs::write(&rs_output_file, &output.data).map_err(|e| {
            eprintln!("Failed to write Rust output: {}", e);
            1
        })?;
        println!();
        println!("Build successful!");
        println!("Output: {} (Rust source)", rs_output_file.display());
        println!(
            "Validate with: rustc --emit=metadata {}",
            rs_output_file.display()
        );
        return Ok(());
    }

    // C target path
    let c_output_file = output_dir.join("main.c");
    std::fs::write(&c_output_file, &output.data).map_err(|e| {
        eprintln!("Failed to write C output: {}", e);
        1
    })?;

    // --emit=staticlib: archive the C into a library beside main.h.
    if emit_staticlib {
        let (lib, msvc) = staticlib::build_static_library(
            &c_output_file,
            &output_dir,
            release,
            find_c_compiler(),
        )?;
        // The runtime inside the library uses host libraries (sockets on
        // Windows, libm elsewhere); the host's link line needs them too.
        let mut flags: Vec<String> = host_c_link_libraries(msvc)
            .iter()
            .map(|s| s.to_string())
            .collect();
        flags.extend(user_link_flags(&output.link_libraries, msvc));
        let link_file = output_dir.join("main.link");
        let mut link_text = flags.join("\n");
        link_text.push('\n');
        std::fs::write(&link_file, link_text).map_err(|e| {
            eprintln!("Failed to write {}: {}", link_file.display(), e);
            1
        })?;
        if !keep_c {
            let _ = std::fs::remove_file(&c_output_file);
        }
        println!();
        println!("Build successful!");
        println!("Library: {}", lib.display());
        println!("Header: {}", output_dir.join("main.h").display());
        println!("Link flags: {}", output_dir.join("main.link").display());
        return Ok(());
    }

    // If --emit=c, stop here
    if emit_c_only {
        println!();
        println!("Build successful!");
        println!("Output: {}", c_output_file.display());
        return Ok(());
    }

    // Otherwise compile the .c file to an executable
    let exe_name = if cfg!(windows) { "main.exe" } else { "main" };
    let exe_output_file = output_dir.join(exe_name);

    let compiler = find_c_compiler().ok_or_else(|| {
        eprintln!("Error: No C compiler found on the system.");
        eprintln!("BuildLang needs a C compiler to produce executables.");
        eprintln!();
        if cfg!(windows) {
            eprintln!("Install one of the following:");
            eprintln!("  - Visual Studio Build Tools (cl.exe): https://visualstudio.microsoft.com/downloads/");
            eprintln!("  - MinGW-w64 (gcc): https://www.mingw-w64.org/");
            eprintln!("  - LLVM/Clang: https://releases.llvm.org/");
        } else {
            eprintln!("Install one of the following:");
            eprintln!("  - GCC: sudo apt install gcc  (Debian/Ubuntu)");
            eprintln!("  - Clang: sudo apt install clang");
        }
        eprintln!();
        eprintln!("Or use --emit=c to output only the C source file.");
        1
    })?;

    println!(
        "[5/{}] Compiling C -> executable (using {})...",
        total_steps, compiler
    );

    invoke_c_compiler(
        &compiler,
        &c_output_file,
        &exe_output_file,
        if release { 3 } else { 0 },
        &output.link_libraries,
    )?;

    println!("     Compilation... OK");

    // Clean up .c file unless --keep-c
    if !keep_c {
        let _ = std::fs::remove_file(&c_output_file);
    }

    println!();
    println!("Build successful!");
    println!("Output: {}", exe_output_file.display());

    Ok(())
}

// =============================================================================
// RUN COMMAND
// =============================================================================

static RUN_TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn sanitize_temp_component(component: &str) -> String {
    let sanitized: String = component
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();

    if sanitized.is_empty() {
        "program".to_string()
    } else {
        sanitized
    }
}

fn run_temp_build_dir(file: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(sanitize_temp_component)
        .unwrap_or_else(|| "program".to_string());
    let counter = RUN_TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);

    std::env::temp_dir().join(format!(
        "buildlang_run_{}_{}_{}_{}",
        stem,
        std::process::id(),
        nanos,
        counter
    ))
}

#[allow(clippy::too_many_arguments)]
/// A compiled BuildLang program: the temp build directory and the produced
/// executable. The caller owns the temp dir and is responsible for removing it
/// once the program has been run.
struct CompiledProgram {
    temp_dir: PathBuf,
    exe_file: PathBuf,
}

/// The exit code to report for a finished child program. A Unix signal has
/// no exit code; report it the way shells do, 128 + signal, and say so.
fn child_exit_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            eprintln!("error: the program was killed by signal {sig}");
            return 128 + sig;
        }
    }
    1
}

/// Captured result of running a compiled program with `.output()`.
///
/// Used by both `run --emit-receipt` and `receipt verify` for the
/// scientific-runtime schema: both need the program's numeric stdout and its
/// exit code, and both re-run through the exact same compile+run path so the
/// verifier re-derives (never trusts) the emitted receipt.
struct CapturedRun {
    /// Program stdout decoded lossily as UTF-8 (the numeric measurement series).
    stdout: String,
    /// Raw stdout bytes, for byte-faithful echoing by `run --emit-receipt`.
    stdout_bytes: Vec<u8>,
    /// Raw stderr bytes, for echoing by `run --emit-receipt`.
    stderr_bytes: Vec<u8>,
    /// The program's process exit code (`-1` if terminated by a signal).
    exit_code: i32,
    /// sha256 of the compiled executable, hashed BEFORE the program ran (the
    /// temp dir is deleted afterwards). Sealed into the receipt's
    /// compiler_branch block at emit; REPORTED (never required) at verify.
    executable_digest: ScientificDigest,
    /// Wall-clock duration of the child process run, measured with
    /// `std::time::Instant` around the `.output()` call and rounded to 3
    /// decimal places (millisecond precision keeps the JSON tidy and the
    /// fact honest). The receipt's first EXECUTED time fact.
    wall_seconds: f64,
}

/// Derive the scientific receipt's effect_policy block from a check outcome:
/// a canonical, sorted rendering of every function's declared effects and
/// observed capability facts, hashed, plus the observed capability union.
/// Deterministic by construction (BTree iteration order + explicit sorts), so
/// emit and verify derive identical facts from identical source.
fn derive_effect_policy(outcome: &CheckOutcome) -> ScientificEffectPolicy {
    let mut lines: Vec<String> = Vec::new();
    let mut union: BTreeSet<String> = BTreeSet::new();
    // `Console` covers both stdout writes and stdin reads; the witnessed-field
    // derivation needs the stdin distinction the capability NAME loses. This
    // reads from the same sealed source set (the sources are already hashed
    // into `facts_digest`), so a tampered flag also drifts the digest.
    let mut reads_stdin = false;
    for summary in &outcome.function_summaries {
        let mut declared = summary.declared_effects.clone();
        declared.sort();
        let observed: Vec<String> = summary
            .observed_capabilities
            .iter()
            .map(|(capability, sources)| {
                union.insert(capability.clone());
                if sources.iter().any(|s| buildlang::types::is_stdin_source(s)) {
                    reads_stdin = true;
                }
                let sources: Vec<&str> = sources.iter().map(String::as_str).collect();
                format!("{}[{}]", capability, sources.join(","))
            })
            .collect();
        lines.push(format!(
            "fn {} declared({}) observed({})",
            summary.function,
            declared.join(","),
            observed.join(";")
        ));
    }
    lines.sort();
    let canonical = lines.join(
        "
",
    );
    ScientificEffectPolicy {
        facts_digest: ScientificDigest {
            algorithm: "sha256".to_string(),
            hex: source_digest_hex(canonical.as_bytes()),
        },
        observed_capabilities: union.into_iter().collect(),
        reads_stdin,
    }
}

/// Probe the local C toolchain for the scientific receipt's compiler_branch
/// block (the pass-0122 contract). Returns `None` when no C compiler is
/// available.
///
/// `hash_own_binary` is true on the EMIT path only: the buildc binary digest
/// is sealed into the receipt, so a failed self-read FAILS CLOSED (None; no
/// receipt with fabricated toolchain facts). Verify passes false: its probe
/// exists to establish availability and identity for `toolchain_matched`
/// (which compares only c_compiler + version digest + target), so hashing the
/// verifier's own multi-megabyte binary would be pure waste; the local
/// buildc_binary_digest stays empty and is never compared or sealed.
///
/// The `program_executable_digest` field is a placeholder here (filled per
/// compiled artifact by the emit caller). The `target` field records the
/// os/arch the buildc binary was BUILT FOR (compile-time constants), which
/// equals the host for every supported configuration; it is not a runtime
/// host probe.
fn probe_c_toolchain(hash_own_binary: bool) -> Option<ScientificToolchain> {
    let compiler = find_c_compiler()?;
    // Capture the version banner. `cl` has no `--version`; it prints its
    // banner (to stderr) on the attempt anyway, so one probe serves both
    // families. Spawn failure means the compiler vanished since discovery.
    let output = std::process::Command::new(&compiler)
        .arg("--version")
        .output()
        .ok()?;
    let mut banner = output.stdout.clone();
    banner.extend_from_slice(&output.stderr);
    let version_line = String::from_utf8_lossy(&banner)
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("unknown")
        .trim()
        .to_string();
    let buildc_binary_hex = if hash_own_binary {
        // Sealed into the receipt: fail closed rather than seal an absent hash.
        let bytes = std::env::current_exe()
            .ok()
            .and_then(|path| std::fs::read(&path).ok())?;
        source_digest_hex(&bytes)
    } else {
        String::new()
    };
    Some(ScientificToolchain {
        c_compiler: compiler,
        c_compiler_version: version_line,
        version_output_digest: ScientificDigest {
            algorithm: "sha256".to_string(),
            hex: source_digest_hex(&banner),
        },
        target: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        buildc_binary_digest: ScientificDigest {
            algorithm: "sha256".to_string(),
            hex: buildc_binary_hex,
        },
        program_executable_digest: ScientificDigest {
            algorithm: "sha256".to_string(),
            hex: String::new(),
        },
    })
}

/// Compile a `.bld` program to a native executable via the C backend.
///
/// This is the compile pipeline shared by every `run` variant
/// (read/resolve-imports/preprocess/lex/parse/resolve-modules/type-check/
/// codegen/C-compile). It is byte-identical to the pipeline that previously
/// lived inline in `cmd_run`; factoring it lets `run --emit-receipt` and
/// `receipt verify` (scientific schema) compile through the exact same path.
///
/// Returns the temp build dir and the produced exe path. The caller MUST remove
/// the temp dir after running (both call sites do).
fn compile_program_to_exe(
    file: &Path,
    stdio_mode: StdioMode,
    compiler_override: Option<&str>,
    opt_level: u8,
    superopt: bool,
    emit_cert: Option<&Path>,
) -> Result<CompiledProgram, i32> {
    compile_program_to_exe_with(
        file,
        stdio_mode,
        compiler_override,
        opt_level,
        superopt,
        emit_cert,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_program_to_exe_with(
    file: &Path,
    stdio_mode: StdioMode,
    compiler_override: Option<&str>,
    opt_level: u8,
    superopt: bool,
    emit_cert: Option<&Path>,
    native_cpu: bool,
    strict_ownership: bool,
) -> Result<CompiledProgram, i32> {
    // Read source file
    let source = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("Error reading file '{}': {}", file.display(), e);
        1
    })?;

    // Resolve `// import <pkg>` and `use <pkg>;` directives
    let source = resolve_imports(&source, file)?;

    // Expand `include!("path")` directives
    let run_base = file.parent().unwrap_or(Path::new("."));
    let source = preprocess_includes(&source, run_base)?;

    let source_file = SourceFile::new(file.to_string_lossy(), source);

    // Tokenize
    let mut lexer = Lexer::new(&source_file);
    let tokens = lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error: {}", e);
        1
    })?;

    // Parse
    let mut parser = Parser::new(&source_file, tokens);
    let mut ast = parser.parse().map_err(|e| {
        eprintln!("Parse error: {}", e);
        for err in parser.errors() {
            eprintln!("  {}", err);
        }
        1
    })?;
    report_parse_errors(file, &source_file, parser.errors())?;

    // Resolve `mod foo;` declarations - load and merge external module files
    let source_dir = file.parent().unwrap_or(Path::new("."));
    resolve_modules(&mut ast, source_dir, Some(file))?;

    // Type check
    let mut ctx = TypeContext::new();
    let mut checker = TypeChecker::new(&mut ctx);
    checker.set_source_file(&source_file);
    checker.set_source_dir(source_dir.to_path_buf());
    checker.check_module(&ast);

    if checker.has_errors() {
        for err in checker.errors() {
            eprintln!("Type error: {}", err);
        }
        return Err(1);
    }

    // Generate C code - pass source for macro string extraction
    let mut codegen = CodeGenerator::with_source(&ctx, Target::C, Arc::from(source_file.source()));
    codegen.set_stdio_mode(stdio_mode);
    codegen.opt_level = opt_level;
    codegen.superopt = superopt;
    let generated = codegen.generate(&ast);
    let output = generated.map_err(|e| {
        report_codegen_error(&e, &source_file);
        for more in codegen.further_rejections() {
            report_codegen_error(more, &source_file);
        }
        1
    })?;
    if !codegen.linear_errors().is_empty() {
        eprintln!("Linear type errors found:");
        for err in codegen.linear_errors() {
            eprintln!("  {}", err);
        }
        return Err(1);
    }
    if strict_ownership {
        let Some(mir) = codegen.mir() else {
            eprintln!("Error: MIR module unavailable for --strict-ownership verification");
            return Err(1);
        };
        let manifest = buildlang::codegen::audit_mir_ownership_safety(mir, &file.to_string_lossy())
            .map_err(|err| {
                eprintln!("Error: {err}");
                1
            })?;
        if !manifest.passed {
            for v in &manifest.violations {
                eprintln!(
                    "Ownership violation [{:?}]: {} (chain: {})",
                    v.kind,
                    v.message,
                    v.call_chain.join(" -> ")
                );
            }
            return Err(1);
        }
    }
    if let (Some(cert_path), Some(cert)) = (emit_cert, codegen.superopt_cert()) {
        write_superopt_cert(cert, cert_path)?;
    }

    // Write to temp file
    let temp_dir = run_temp_build_dir(file);
    std::fs::create_dir_all(&temp_dir).map_err(|e| {
        eprintln!("Failed to create temp directory: {}", e);
        1
    })?;

    let c_file = temp_dir.join("main.c");
    let exe_file = if cfg!(windows) {
        temp_dir.join("main.exe")
    } else {
        temp_dir.join("main")
    };

    std::fs::write(&c_file, &output.data).map_err(|e| {
        eprintln!("Failed to write temp file: {}", e);
        1
    })?;

    // Invoke the C compiler: the caller's already-resolved compiler when one
    // was probed (the receipt paths, so the SEALED toolchain identity is the
    // compiler that actually built the executable, no re-resolution TOCTOU),
    // else resolve here (the plain `run` path).
    let compiler = match compiler_override {
        Some(compiler) => compiler.to_string(),
        None => find_c_compiler().ok_or_else(|| {
            eprintln!("Error: No C compiler found on the system.");
            eprintln!("BuildLang needs a C compiler to compile and run programs.");
            eprintln!();
            if cfg!(windows) {
                eprintln!("Install one of: cl.exe (MSVC), gcc (MinGW), or clang");
            } else {
                eprintln!("Install one of: cc, gcc, or clang");
            }
            1
        })?,
    };

    invoke_c_compiler_with(
        &compiler,
        &c_file,
        &exe_file,
        opt_level,
        native_cpu,
        &output.link_libraries,
    )?;

    // Verify the executable was created
    if !exe_file.exists() {
        eprintln!(
            "Error: C compilation reported success but executable not found at '{}'",
            exe_file.display()
        );
        // Check if MSVC put it somewhere else (current directory)
        let alt_name = temp_dir.join("temp.exe");
        if alt_name.exists() {
            eprintln!("Found executable in current directory instead - moving it");
            let _ = std::fs::rename(alt_name, &exe_file);
        } else {
            return Err(1);
        }
    }

    Ok(CompiledProgram { temp_dir, exe_file })
}

/// Compile `file`, run the produced executable with `args`, and capture its
/// stdout/stderr and exit code with `.output()`. Cleans up the temp build dir.
///
/// This is the single compile+run+capture path shared by `run --emit-receipt`
/// (which parses the captured stdout into a measurement series) and
/// `receipt verify` for the scientific-runtime schema (which RE-RUNS the program
/// and re-parses the series to re-check the invariant, rather than trusting the
/// stored values). Keeping one path means verify observes exactly what emit
/// observed.
fn compile_and_capture_run(
    file: &Path,
    args: &[String],
    stdio_mode: StdioMode,
    compiler_override: Option<&str>,
    seed: Option<u64>,
) -> Result<CapturedRun, i32> {
    let CompiledProgram { temp_dir, exe_file } =
        compile_program_to_exe(file, stdio_mode, compiler_override, 0, false, None)?;

    // Hash the produced executable BEFORE running (the temp dir is removed
    // after the run). FAIL CLOSED on a read failure: a receipt must never
    // seal an absent hash as if it were witnessed provenance (an empty-hex
    // digest that "matches" another empty-hex digest would fabricate the
    // strongest reproduction signal).
    let executable_digest = ScientificDigest {
        algorithm: "sha256".to_string(),
        hex: match std::fs::read(&exe_file) {
            Ok(bytes) => source_digest_hex(&bytes),
            Err(err) => {
                eprintln!(
                    "Error: could not hash the compiled executable '{}': {}",
                    exe_file.display(),
                    err
                );
                let _ = std::fs::remove_dir_all(&temp_dir);
                return Err(1);
            }
        },
    };

    // Run the compiled program, capturing stdout so we can parse the series.
    // The wall clock brackets ONLY the child process's `.output()` call (not
    // the compile above it or the cleanup below): this is the receipt's
    // EXECUTED wall-clock fact, so it must measure exactly the witnessed run.
    let run_start = std::time::Instant::now();
    let run_output = {
        let mut run_cmd = std::process::Command::new(&exe_file);
        run_cmd.args(args);
        // The seed transport: ALWAYS strip any ambient BUILD_RANDOM_SEED first
        // (a stale shell export must never silently seed a run the receipt
        // would then claim as unseeded or differently seeded), then set the
        // explicit seed when one was given.
        run_cmd.env_remove("BUILD_RANDOM_SEED");
        if let Some(seed) = seed {
            run_cmd.env("BUILD_RANDOM_SEED", seed.to_string());
        }
        run_cmd.output().map_err(|e| {
            eprintln!("Failed to run program: {}", e);
            let _ = std::fs::remove_dir_all(&temp_dir);
            1i32
        })?
    };
    // Rounded to 3 decimal places (millisecond precision keeps the JSON tidy
    // and the fact honest: buildc cannot claim sub-millisecond fidelity over
    // a `.output()` call that itself pipes through the OS).
    let wall_seconds = (run_start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;

    // Clean up temp files.
    let _ = std::fs::remove_dir_all(&temp_dir);

    let stdout = String::from_utf8_lossy(&run_output.stdout).into_owned();
    let exit_code = run_output.status.code().unwrap_or(-1);
    Ok(CapturedRun {
        stdout,
        stdout_bytes: run_output.stdout,
        stderr_bytes: run_output.stderr,
        exit_code,
        executable_digest,
        wall_seconds,
    })
}

// =============================================================================
// CROSS-BACKEND SECONDARY LANE (--cross-backend rust)
// =============================================================================

/// The rustc toolchain facts probed for a `--cross-backend rust` run: the
/// resolved command (honoring a `RUSTC` env override, mirroring the existing
/// `rustc_available`/`rustc_compile_and_run` test convention), the first line
/// of its version banner, and a sha256 over the full version-probe output.
struct RustcProbe {
    path: String,
    version_line: String,
    version_output_digest: ScientificDigest,
}

/// Probe `rustc --version` for the secondary lane's toolchain facts. Returns
/// `None` when rustc is unreachable: at emit this refuses with an install
/// hint (exit 1) BEFORE any work is wasted; at verify the caller maps the
/// absence to the `RERUN_FAILED`/exit-4 pairing that matches how the primary
/// C toolchain's absence is classed (`TOOL_UNAVAILABLE`).
fn probe_rustc_toolchain() -> Option<RustcProbe> {
    let path = std::env::var_os("RUSTC")
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_else(|| "rustc".to_string());
    let output = std::process::Command::new(&path)
        .arg("--version")
        .output()
        .ok()?;
    let mut banner = output.stdout.clone();
    banner.extend_from_slice(&output.stderr);
    let version_line = String::from_utf8_lossy(&banner)
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("unknown")
        .trim()
        .to_string();
    Some(RustcProbe {
        path,
        version_line,
        version_output_digest: ScientificDigest {
            algorithm: "sha256".to_string(),
            hex: source_digest_hex(&banner),
        },
    })
}

/// Compile a `.bld` program to a native executable via the RUST backend: the
/// same internal codegen path `cmd_build --target rust` dispatches
/// (`CodeGenerator::with_source(&ctx, Target::Rust, ...)`), reached directly
/// (mirroring `compile_program_to_exe`'s structure) rather than shelling out
/// to `cmd_build`, since the pipeline through type-checking is byte-identical
/// to the C path above it and only the codegen target and the invoked
/// compiler differ.
///
/// A lowering failure (the kernel is outside the Rust subset) refuses with a
/// message naming the limitation; a `rustc` compile failure refuses with its
/// stderr forwarded. Returns the temp build dir and the produced exe path;
/// the caller MUST remove the temp dir.
fn compile_program_to_rust_exe(file: &Path, rustc_path: &str) -> Result<CompiledProgram, i32> {
    let source = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("Error reading file '{}': {}", file.display(), e);
        1
    })?;
    let source = resolve_imports(&source, file)?;
    let run_base = file.parent().unwrap_or(Path::new("."));
    let source = preprocess_includes(&source, run_base)?;
    let source_file = SourceFile::new(file.to_string_lossy(), source);

    let mut lexer = Lexer::new(&source_file);
    let tokens = lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error: {}", e);
        1
    })?;

    let mut parser = Parser::new(&source_file, tokens);
    let mut ast = parser.parse().map_err(|e| {
        eprintln!("Parse error: {}", e);
        for err in parser.errors() {
            eprintln!("  {}", err);
        }
        1
    })?;
    report_parse_errors(file, &source_file, parser.errors())?;

    let source_dir = file.parent().unwrap_or(Path::new("."));
    resolve_modules(&mut ast, source_dir, Some(file))?;

    let mut ctx = TypeContext::new();
    let mut checker = TypeChecker::new(&mut ctx);
    checker.set_source_file(&source_file);
    checker.set_source_dir(source_dir.to_path_buf());
    checker.check_module(&ast);
    if checker.has_errors() {
        for err in checker.errors() {
            eprintln!("Type error: {}", err);
        }
        return Err(1);
    }

    let mut codegen =
        CodeGenerator::with_source(&ctx, Target::Rust, Arc::from(source_file.source()));
    let output = codegen.generate(&ast).map_err(|e| {
        eprintln!(
            "Error: kernel could not be lowered to the Rust backend (Rust subset limitation): {}",
            e
        );
        1
    })?;
    if !codegen.linear_errors().is_empty() {
        eprintln!("Linear type errors found (Rust backend):");
        for err in codegen.linear_errors() {
            eprintln!("  {}", err);
        }
        return Err(1);
    }

    let temp_dir = run_temp_build_dir(file);
    std::fs::create_dir_all(&temp_dir).map_err(|e| {
        eprintln!("Failed to create temp directory: {}", e);
        1
    })?;

    let rs_file = temp_dir.join("main.rs");
    std::fs::write(&rs_file, &output.data).map_err(|e| {
        eprintln!("Failed to write temp Rust source: {}", e);
        1
    })?;

    let exe_file = temp_dir.join("main_rust.exe");
    let compile_output = std::process::Command::new(rustc_path)
        .arg("-O")
        .arg("-o")
        .arg(&exe_file)
        .arg(&rs_file)
        .output()
        .map_err(|e| {
            eprintln!("Failed to invoke rustc: {}", e);
            let _ = std::fs::remove_dir_all(&temp_dir);
            1
        })?;
    if !compile_output.status.success() {
        eprintln!(
            "Error: rustc failed to compile the secondary (cross-backend) lane:\n{}",
            String::from_utf8_lossy(&compile_output.stderr)
        );
        let _ = std::fs::remove_dir_all(&temp_dir);
        return Err(1);
    }
    if !exe_file.exists() {
        eprintln!(
            "Error: rustc reported success but the secondary executable was not found at '{}'",
            exe_file.display()
        );
        let _ = std::fs::remove_dir_all(&temp_dir);
        return Err(1);
    }

    Ok(CompiledProgram { temp_dir, exe_file })
}

/// Compile `file` through the Rust backend, run the produced executable with
/// `args`, and capture its stdout/stderr and exit code with `.output()`.
/// Mirrors `compile_and_capture_run`: no seed is ever set (a cross-backend
/// request already refused a Random-observing kernel), but the same
/// `BUILD_RANDOM_SEED` scrub applies defensively. Cleans up the temp build
/// dir.
fn compile_and_capture_rust_run(
    file: &Path,
    args: &[String],
    rustc_path: &str,
) -> Result<CapturedRun, i32> {
    let CompiledProgram { temp_dir, exe_file } = compile_program_to_rust_exe(file, rustc_path)?;

    let executable_digest = ScientificDigest {
        algorithm: "sha256".to_string(),
        hex: match std::fs::read(&exe_file) {
            Ok(bytes) => source_digest_hex(&bytes),
            Err(err) => {
                eprintln!(
                    "Error: could not hash the compiled secondary executable '{}': {}",
                    exe_file.display(),
                    err
                );
                let _ = std::fs::remove_dir_all(&temp_dir);
                return Err(1);
            }
        },
    };

    // Measured for the same reason as the primary lane (a shared
    // `CapturedRun` shape), though the secondary's wall time is not sealed
    // anywhere in v0: the cross-backend block carries no wall_seconds field.
    let run_start = std::time::Instant::now();
    let run_output = {
        let mut run_cmd = std::process::Command::new(&exe_file);
        run_cmd.args(args);
        run_cmd.env_remove("BUILD_RANDOM_SEED");
        run_cmd.output().map_err(|e| {
            eprintln!("Failed to run the secondary (Rust) executable: {}", e);
            let _ = std::fs::remove_dir_all(&temp_dir);
            1i32
        })?
    };
    let wall_seconds = (run_start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;

    let _ = std::fs::remove_dir_all(&temp_dir);

    let stdout = String::from_utf8_lossy(&run_output.stdout).into_owned();
    let exit_code = run_output.status.code().unwrap_or(-1);
    Ok(CapturedRun {
        stdout,
        stdout_bytes: run_output.stdout,
        stderr_bytes: run_output.stderr,
        exit_code,
        executable_digest,
        wall_seconds,
    })
}

/// Shared `rerun_series` body for BOTH scientific-runtime verify dispatch
/// call sites (`receipt export` and `receipt verify`): re-runs the primary
/// (C) program through the exact path `run --emit-receipt` used, and, when
/// `secondary_target` names a lane (from the receipt's sealed
/// `cross_backend` block), re-runs the secondary too and fills
/// `RerunObservation.secondary`. `None` leaves it `None`.
///
/// rustc absence AT VERIFY is TOOL_UNAVAILABLE semantics: `probe_rustc_toolchain`
/// returning `None` maps to `Err(4)`, matching the exit code the primary C
/// toolchain's absence gets (checked by the caller before this is ever
/// invoked). A lowering or compile failure propagates as `Err(1)` (or
/// whatever `compile_and_capture_rust_run` returns), which the evaluator
/// maps to `RERUN_FAILED`.
fn rerun_scientific_receipt(
    source_path: &Path,
    args: &[String],
    seed: Option<u64>,
    secondary_target: Option<&str>,
    stdio_mode: &str,
    probed_toolchain: Option<&ScientificToolchain>,
) -> Result<RerunObservation, i32> {
    let stdio_mode = stdio_mode.parse::<StdioMode>().map_err(|err| {
        eprintln!("Error: unsupported sealed stdio mode in scientific receipt: {err}");
        1
    })?;
    let captured = compile_and_capture_run(
        source_path,
        args,
        stdio_mode,
        probed_toolchain.map(|t| t.c_compiler.as_str()),
        seed,
    )?;
    let raw_stdout_digest = ScientificDigest {
        algorithm: "sha256".to_string(),
        hex: source_digest_hex(&captured.stdout_bytes),
    };
    let secondary = match secondary_target {
        Some("rust") => {
            let rustc = probe_rustc_toolchain().ok_or(4)?;
            let secondary_captured = compile_and_capture_rust_run(source_path, args, &rustc.path)?;
            Some(SecondaryObservation {
                parsed: parse_numeric_series(&secondary_captured.stdout),
                exit_code: secondary_captured.exit_code,
                raw_stdout_digest: ScientificDigest {
                    algorithm: "sha256".to_string(),
                    hex: source_digest_hex(&secondary_captured.stdout_bytes),
                },
                executable_digest: secondary_captured.executable_digest,
                // The SAME probe that resolved `rustc.path` above (honoring
                // a RUSTC env override): carried into the observation so the
                // evaluator can compare it against the sealed
                // cross_backend.secondary_toolchain_digest and warn on drift,
                // giving the secondary lane the same toolchain visibility
                // the primary C lane already has at verify.
                probed_toolchain_version: rustc.version_line,
                probed_toolchain_digest: rustc.version_output_digest,
            })
        }
        Some(other) => {
            eprintln!(
                "Error: unsupported secondary target `{other}` in sealed cross_backend block"
            );
            return Err(1);
        }
        None => None,
    };
    Ok(RerunObservation {
        parsed: parse_numeric_series(&captured.stdout),
        exit_code: captured.exit_code,
        secondary,
        raw_stdout_digest,
        executable_digest: captured.executable_digest,
        wall_seconds: captured.wall_seconds,
    })
}

/// `buildc run <kernel> --gpu`: execute a `#[compute]` kernel on the physical
/// Vulkan device and cross-check the readback against the CPU-C scalar loop over
/// the same grid within tolerance (default 1e-6). Exits non-zero on mismatch.
///
/// Without the `gpu` feature this prints a rebuild hint and exits non-zero (the
/// default build carries no Vulkan dependency).
#[cfg(not(feature = "gpu"))]
fn cmd_run_gpu(_file: &Path, _emit_receipt: Option<&Path>) -> Result<(), i32> {
    eprintln!(
        "buildc run --gpu requires a build with the `gpu` feature.\n\
         Rebuild with: cargo build --features gpu --manifest-path compiler/Cargo.toml"
    );
    Err(1)
}

#[cfg(feature = "gpu")]
fn cmd_run_gpu(file: &Path, emit_receipt: Option<&Path>) -> Result<(), i32> {
    gpu::run_gpu_cross_check(file, emit_receipt)
}

#[allow(clippy::too_many_arguments)]
fn cmd_run(
    file: &PathBuf,
    stdio_mode: StdioMode,
    args: &[String],
    emit_receipt: Option<&Path>,
    invariant: &str,
    metric: &str,
    units: Option<&str>,
    columns: usize,
    problem: Option<&str>,
    method: Option<&str>,
    negative_fixture: bool,
    seed: Option<u64>,
    mc_estimator: Option<&str>,
    mc_samples: Option<u64>,
    mc_interval: Option<&str>,
    mc_executed: bool,
    budget_steps: Option<u64>,
    budget_consumed: Option<u64>,
    budget_wall_seconds: Option<f64>,
    cross_backend: Option<&str>,
    release: bool,
    superopt: bool,
    emit_cert: Option<&Path>,
) -> Result<(), i32> {
    // The Monte Carlo declaration is all-or-nothing, validated whenever ANY
    // mc flag is present (like --units: a typo is never silently accepted):
    // an estimator whose interval method is undeclared is refused, and so is
    // every other partial combination. A zero sample count is an unpriceable
    // denominator, refused just as early.
    let mc_flag_count = [
        mc_estimator.is_some(),
        mc_samples.is_some(),
        mc_interval.is_some(),
    ]
    .iter()
    .filter(|present| **present)
    .count();
    let monte_carlo = match (mc_flag_count, mc_estimator, mc_samples, mc_interval) {
        (0, ..) => None,
        (3, Some(estimator), Some(samples), Some(interval_method)) => {
            if samples == 0 {
                eprintln!(
                    "Error: --mc-samples 0: an MC claim without its denominator is unpriceable"
                );
                return Err(1);
            }
            if estimator.trim().is_empty() || interval_method.trim().is_empty() {
                eprintln!(
                    "Error: --mc-estimator and --mc-interval must be non-empty: the claim is the interval, never the point, so both must be named"
                );
                return Err(1);
            }
            // Only the DECLARED shape can be built here: whether the block
            // is EXECUTED-and-coherent is unknown until the real series
            // exists. The finalization below (after capture) upgrades this
            // to EXECUTED when --mc-executed was passed, fail closed.
            Some(ScientificMonteCarlo {
                estimator: estimator.to_string(),
                samples,
                interval_method: interval_method.to_string(),
                status: "DECLARED".to_string(),
                estimate: None,
                interval_low: None,
                interval_high: None,
                n_effective: None,
                successes: None,
            })
        }
        _ => {
            eprintln!(
                "Error: a Monte Carlo declaration states estimator, samples, AND interval method together (--mc-estimator, --mc-samples, --mc-interval); an estimator whose interval method is undeclared is refused, and so is every other partial declaration"
            );
            return Err(1);
        }
    };
    // --mc-executed requires the full declaration (all three --mc-* flags),
    // and its estimator must be in the v1 executable vocabulary (`proportion`);
    // DECLARED blocks may still use free text. The interval-method vocabulary
    // check is NOT duplicated here: it is fail-closed inside
    // `compute_mc_executed`, called once real data exists, below.
    if mc_executed && mc_flag_count < 3 {
        eprintln!(
            "Error: --mc-executed requires the full Monte Carlo declaration (--mc-estimator, --mc-samples, --mc-interval)"
        );
        return Err(1);
    }
    if let Some(estimator) = mc_estimator {
        if mc_executed && estimator != MC_EXECUTED_ESTIMATOR_PROPORTION {
            eprintln!(
                "Error: --mc-executed requires --mc-estimator proportion (v1 executable vocabulary); DECLARED blocks may still use free text"
            );
            return Err(1);
        }
    }
    // The budgeted-search declaration is all-or-nothing, exactly like the MC
    // declaration: a result without its budget ceiling hides whether it
    // stopped at the limit, so neither flag alone is accepted. Deterministic
    // (no Random needed): a budget block is not coupled to the seed pairing.
    let mut budget: Option<ScientificBudget> = match (budget_steps, budget_consumed) {
        (None, None) => None,
        (Some(steps_limit), Some(steps_consumed)) => {
            if steps_limit == 0 {
                eprintln!("Error: --budget-steps 0: a zero ceiling is not a budget");
                return Err(1);
            }
            if steps_consumed > steps_limit {
                eprintln!(
                    "Error: --budget-consumed {steps_consumed} exceeds --budget-steps {steps_limit}: a consumption above its ceiling is incoherent"
                );
                return Err(1);
            }
            Some(ScientificBudget {
                steps_limit,
                steps_consumed,
                exhausted: steps_consumed == steps_limit,
                status: "DECLARED".to_string(),
                wall_seconds_limit: None,
                wall_exceeded: None,
            })
        }
        _ => {
            eprintln!(
                "Error: a budget declares its ceiling AND its consumption together (--budget-steps, --budget-consumed); a result without its budget ceiling hides whether it stopped at the limit"
            );
            return Err(1);
        }
    };
    // The wall ceiling is a MEMBER of the budget declaration, not a
    // freestanding knob: it requires the steps pair and a positive, finite
    // value. `wall_exceeded` is set below, once the primary run's wall time
    // has actually been measured (it is DERIVED from the sealed
    // measurement, never a hand-set or pre-run guess).
    if let Some(limit) = budget_wall_seconds {
        if budget.is_none() {
            eprintln!(
                "Error: --budget-wall-seconds requires the budget declaration (--budget-steps, --budget-consumed); the wall ceiling is a member of the budget block, not a freestanding one"
            );
            return Err(1);
        }
        if limit <= 0.0 || !limit.is_finite() {
            eprintln!(
                "Error: --budget-wall-seconds {limit}: must be a positive, finite number of seconds"
            );
            return Err(1);
        }
    }
    // The claim-language emit gate, beside the budget declaration: a
    // budgeted search reports its incumbent, never optimality, so
    // --method / --problem free text may not use the word `optimal`.
    if budget.is_some() {
        let problem_claims_optimal = problem
            .map(|s| s.to_lowercase().contains("optimal"))
            .unwrap_or(false);
        let method_claims_optimal = method
            .map(|s| s.to_lowercase().contains("optimal"))
            .unwrap_or(false);
        if problem_claims_optimal || method_claims_optimal {
            eprintln!(
                "Error: a budgeted search reports the best result it found within its budget, so the problem and method text cannot contain the word `optimal` in any case, including inside a word such as `suboptimal`. Rename the label and run again."
            );
            return Err(1);
        }
    }
    // Canonicalize the declared unit through the dimensional-analysis core
    // BEFORE any compilation work: a malformed or unknown unit is an operator
    // error we report immediately, and the receipt records the CHECKED
    // canonical form rather than an arbitrary free-text string. Only meaningful
    // when emitting a receipt, but validate whenever `--units` is present so a
    // typo is never silently accepted.
    let canonical_units: Option<String> = match units {
        Some(raw) => match buildlang::units::canonicalize_unit(raw) {
            Ok(canon) => Some(canon),
            Err(err) => {
                eprintln!("Invalid --units `{raw}`: {err}");
                return Err(1);
            }
        },
        None => None,
    };
    // Map the CLI invariant name (kebab-case) to the registry invariant the
    // receipt seals and verify re-checks. Reject unknown names early (before
    // compiling) so the error is clear and no work is wasted.
    let invariant_name = match invariant {
        "energy-monotone" => ENERGY_MONOTONE_INVARIANT,
        "conservation" => CONSERVATION_INVARIANT,
        "bounded" => BOUNDED_INVARIANT,
        "energy-identity" => ENERGY_IDENTITY_INVARIANT,
        "relation" => RELATION_INVARIANT,
        "conserved-band" => CONSERVED_BAND_INVARIANT,
        "non-negative" => NON_NEGATIVE_INVARIANT,
        "cross-backend" => CROSS_BACKEND_INVARIANT,
        other => {
            if emit_receipt.is_some() {
                eprintln!(
                    "Unknown --invariant '{other}'. Supported: energy-monotone, conservation, bounded, energy-identity, relation, conserved-band, non-negative, cross-backend"
                );
                return Err(1);
            }
            // Without --emit-receipt the invariant is unused; keep a harmless
            // default so the no-receipt run path is unaffected.
            ENERGY_MONOTONE_INVARIANT
        }
    };

    // `--invariant cross-backend` defines its own column structure (2: the C
    // anchor and the secondary lane), so an unset `--columns` (the CLI
    // default, 1) is silently upgraded; `--mc-executed` similarly forces 3
    // (the invariant scalar plus the witnessed successes/trials counters);
    // anything else is left for the existing column-count gate below to
    // refuse.
    let columns = if invariant_name == CROSS_BACKEND_INVARIANT && columns == 1 {
        2
    } else if mc_executed && columns == 1 {
        3
    } else {
        columns
    };

    // Column structure validation (only meaningful when emitting a receipt),
    // gated on the SAME contract verify re-checks (column_count_matches_invariant)
    // so the two can never drift: the `relation` invariant reads across columns
    // and needs at least two; every single-scalar invariant reads one value per
    // step and rejects a multi-column request rather than silently ignoring it.
    if emit_receipt.is_some()
        && !column_count_matches_invariant(invariant_name, columns, mc_executed)
    {
        if invariant_name == RELATION_INVARIANT {
            eprintln!(
                "--invariant relation needs --columns >= 2 (each row must hold the columns to compare)"
            );
        } else if invariant_name == CROSS_BACKEND_INVARIANT {
            eprintln!(
                "--invariant cross-backend needs --columns 2 (the C anchor and the secondary lane); the invariant defines its own column structure"
            );
        } else if mc_executed {
            eprintln!(
                "--mc-executed needs --columns 3 (the invariant scalar plus the witnessed successes/trials counters); the invariant defines its own column structure"
            );
        } else {
            eprintln!(
                "--columns {columns} is only valid with --invariant relation; the single-scalar invariants read one value per step"
            );
        }
        return Err(1);
    }

    // Default path (no --emit-receipt): inherit stdout via `.status()`, exactly
    // as before -- byte-identical output and exit-code semantics. Receipt path:
    // capture stdout via `.output()` (shared `compile_and_capture_run` helper),
    // echo it (so `run` still shows output), parse the numeric series, check the
    // invariant, seal, and write.
    let Some(receipt_path) = emit_receipt else {
        // No receipt: compile, then run with inherited stdout via `.status()`.
        let CompiledProgram { temp_dir, exe_file } = compile_program_to_exe(
            file,
            stdio_mode,
            None,
            if release { 3 } else { 0 },
            superopt,
            emit_cert,
        )?;
        let status = {
            let mut run_cmd = std::process::Command::new(&exe_file);
            run_cmd.args(args);
            // Same seed transport as the captured path: strip any ambient
            // BUILD_RANDOM_SEED, then set the explicit one. A Random-using
            // program run seedless aborts at its first draw (fail closed in
            // the runtime), so the plain-run path needs no policy re-check.
            run_cmd.env_remove("BUILD_RANDOM_SEED");
            if let Some(seed) = seed {
                run_cmd.env("BUILD_RANDOM_SEED", seed.to_string());
            }
            run_cmd.status().map_err(|e| {
                eprintln!("Failed to run program: {}", e);
                1i32
            })?
        };

        // Clean up temp files
        let _ = std::fs::remove_dir_all(&temp_dir);

        return if status.success() {
            Ok(())
        } else {
            Err(child_exit_code(&status))
        };
    };

    // --cross-backend gates, cheap and CLI-shape-only, checked before any
    // toolchain probing so a malformed invocation fails fast: the value must
    // be one v0 supports, the pairing with the invariant is a strict
    // biconditional (both directions refused), and --seed / --mc-* can never
    // combine with it (Monte Carlo requires Random, which cross-backend
    // refuses anyway a few lines down once the effect policy is derived).
    if let Some(target) = cross_backend {
        if target != "rust" {
            eprintln!("Unsupported --cross-backend target '{target}'. v0 supports: rust");
            return Err(1);
        }
    }
    let cross_backend_paired =
        cross_backend.is_some() == (invariant_name == CROSS_BACKEND_INVARIANT);
    if !cross_backend_paired {
        if cross_backend.is_some() {
            eprintln!(
                "--cross-backend requires --invariant cross-backend (the cross-backend receipt IS the pairing)"
            );
        } else {
            eprintln!(
                "--invariant cross-backend requires --cross-backend <TARGET> (v0 supports rust)"
            );
        }
        return Err(1);
    }
    if cross_backend.is_some() {
        if seed.is_some() {
            eprintln!(
                "--cross-backend does not support --seed (the Rust validation lane has no seeded PRNG builtin, so a Random-observing stream could not agree across backends)"
            );
            return Err(1);
        }
        // This transitively refuses --cross-backend --mc-executed too:
        // --mc-executed requires mc_flag_count == 3 (checked above), which
        // this arm already refuses whenever any mc flag is present.
        if mc_flag_count > 0 {
            eprintln!(
                "--cross-backend does not support --mc-* (Monte Carlo requires the Random capability, which --cross-backend already refuses)"
            );
            return Err(1);
        }
    }

    // --emit-receipt path: probe the toolchain FIRST (its identity is sealed
    // into the receipt's compiler_branch block; without a C compiler the
    // compile below would fail anyway, but the receipt must not be emitted
    // with fabricated toolchain facts), then compile + run + capture via the
    // shared helper so the emitted series is observed through the exact path
    // `receipt verify` re-runs.
    let Some(mut toolchain) = probe_c_toolchain(true) else {
        eprintln!(
            "Error: could not establish toolchain facts (no C compiler available, or the buildc binary could not be hashed); cannot emit a scientific-runtime receipt"
        );
        return Err(1);
    };

    // Probe rustc beside the C toolchain probe, BEFORE the primary run: a
    // missing rustc refuses here so no compile/run work is wasted on a
    // cross-backend request that cannot complete.
    let rustc_probe = if cross_backend.is_some() {
        match probe_rustc_toolchain() {
            Some(probe) => Some(probe),
            None => {
                eprintln!(
                    "Error: rustc not found; install the Rust toolchain (https://rustup.rs) to use --cross-backend rust"
                );
                return Err(1);
            }
        }
    } else {
        None
    };

    // Derive the effect/capability facts BEFORE running: the seed pairing is
    // an operator-level contract checked up front (fail closed), not a
    // runtime trap discovered mid-capture. A Random-using program requires a
    // sealed seed (an unseeded stream cannot be re-derived by verify), and a
    // seed on a program with no Random capability is a knob nothing reads,
    // which a receipt must not seal as if it were witnessed.
    let outcome = run_check(file)?;
    let effect_policy = derive_effect_policy(&outcome);

    // The propose/dispose admission rule, checked before any other gate: a
    // Model-observing program cannot emit a scientific receipt outright.
    // Models propose; oracles dispose. This is not a seed-style pairing
    // (there is no flag that would make a Model program admissible), so it
    // short-circuits ahead of the seed gates rather than joining them.
    let uses_model = effect_policy
        .observed_capabilities
        .iter()
        .any(|cap| cap == "Model");
    if uses_model {
        eprintln!(
            "Error: this program uses the Model capability, so it cannot emit a scientific receipt. Run the model as a proposer, then check its output with a model-free oracled kernel."
        );
        return Err(1);
    }

    let uses_random = effect_policy
        .observed_capabilities
        .iter()
        .any(|cap| cap == "Random");
    if cross_backend.is_some() && uses_random {
        eprintln!(
            "Error: --cross-backend refuses a Random-observing kernel: the Rust lane has no seeded PRNG builtin, so the streams could not agree"
        );
        return Err(1);
    }
    if uses_random && seed.is_none() {
        eprintln!(
            "Error: this program observes the Random capability; a receipt requires an explicit seed (`--seed N`), which is sealed so `receipt verify` re-runs the same stream"
        );
        return Err(1);
    }
    if !uses_random && seed.is_some() {
        eprintln!(
            "Error: --seed was given but the program observes no Random capability (nothing draws from a seed; refusing to seal an unconsumed knob)"
        );
        return Err(1);
    }
    if monte_carlo.is_some() && !uses_random {
        eprintln!(
            "Error: --mc-* flags declare a Monte Carlo estimate, but the program observes no Random capability (nothing samples; refusing to seal an MC block no stream backs)"
        );
        return Err(1);
    }

    let captured =
        compile_and_capture_run(file, args, stdio_mode, Some(&toolchain.c_compiler), seed)?;
    toolchain.program_executable_digest = captured.executable_digest.clone();

    // The wall ceiling's exceeded flag is DERIVED here, from the SEALED
    // measurement just captured, never from a re-run's re-measured time (see
    // `evaluate_scientific_runtime_receipt`'s wall contract, which re-checks
    // exactly this derivation from the two sealed numbers).
    if let Some(limit) = budget_wall_seconds {
        if let Some(b) = budget.as_mut() {
            b.wall_seconds_limit = Some(limit);
            b.wall_exceeded = Some(captured.wall_seconds > limit);
        }
    }

    // Seal the raw stdout bytes (the pass-0122 runtime_branch output hash):
    // computed over the EXACT captured bytes, before any parsing.
    let raw_stdout_digest = ScientificDigest {
        algorithm: "sha256".to_string(),
        hex: source_digest_hex(&captured.stdout_bytes),
    };

    // Echo the captured streams so `run --emit-receipt` still shows program
    // output. stdout goes to the real stdout ONLY when the receipt is written
    // to a file; when the receipt itself is written to stdout ('-') we route
    // the echoed program output to stderr to keep stdout pure JSON.
    let captured_stdout = captured.stdout;
    let receipt_to_stdout = receipt_path == Path::new("-");
    {
        use std::io::Write as _;
        if receipt_to_stdout {
            let _ = std::io::stderr().write_all(&captured.stdout_bytes);
        } else {
            let _ = std::io::stdout().write_all(&captured.stdout_bytes);
        }
        let _ = std::io::stderr().write_all(&captured.stderr_bytes);
    }

    let exit_code = captured.exit_code;

    // Parse the captured stdout into an f64 series. `token.parse::<f64>()`
    // accepts BOTH the C `%g` plain-decimal (`0.530827`) and scientific
    // (`1.59908e+28`) forms the backend emits. A non-finite (inf/NaN) value
    // marks the run as diverged -> UNVERIFIABLE, and only the finite prefix is
    // retained so the receipt always serializes cleanly.
    let parsed = parse_numeric_series(&captured_stdout);
    let series_parsed = parsed.any_parsed;
    let diverged = parsed.diverged;
    let primary_series = parsed.series;

    // The secondary (cross-backend) pipeline: emit the SAME resolved source
    // through the Rust backend, compile it with rustc, run it with the same
    // trailing args (no seed is ever set here, since --cross-backend already
    // refused a Random-observing kernel), and capture its stdout. The
    // secondary's stdout is never echoed (primary-only echo, above).
    let (series, column_count, cross_backend_block) = if let Some(target) = cross_backend {
        let rustc = rustc_probe
            .as_ref()
            .expect("rustc_probe is Some whenever cross_backend is Some");
        let secondary = compile_and_capture_rust_run(file, args, &rustc.path)?;
        let secondary_parsed = parse_numeric_series(&secondary.stdout);
        if diverged
            || secondary_parsed.diverged
            || primary_series.is_empty()
            || secondary_parsed.series.is_empty()
            || primary_series.len() != secondary_parsed.series.len()
        {
            eprintln!(
                "Error: cross-backend series mismatch: the C anchor produced {} values (diverged={}), the Rust lane produced {} values (diverged={})",
                primary_series.len(),
                diverged,
                secondary_parsed.series.len(),
                secondary_parsed.diverged
            );
            return Err(1);
        }
        let mut interleaved = Vec::with_capacity(primary_series.len() * 2);
        for (c, r) in primary_series.iter().zip(secondary_parsed.series.iter()) {
            interleaved.push(*c);
            interleaved.push(*r);
        }
        let block = ScientificCrossBackend {
            secondary_target: target.to_string(),
            secondary_toolchain_version: rustc.version_line.clone(),
            secondary_toolchain_digest: rustc.version_output_digest.clone(),
            secondary_executable_digest: secondary.executable_digest.clone(),
            secondary_raw_stdout_digest: ScientificDigest {
                algorithm: "sha256".to_string(),
                hex: source_digest_hex(&secondary.stdout_bytes),
            },
            secondary_exit_code: secondary.exit_code,
            status: "EXECUTED".to_string(),
        };
        (interleaved, 2usize, Some(block))
    } else {
        (primary_series, columns, None)
    };

    // --mc-executed finalization: the early `monte_carlo` block could only
    // build the DECLARED shape (whether it is EXECUTED-and-coherent was
    // unknown until the real series existed). Recompute now, fail closed:
    // an incoherent EXECUTED block never reaches
    // `build_scientific_runtime_receipt` (never gets sealed).
    let monte_carlo = if mc_executed {
        let mc = monte_carlo.expect("mc_executed implies mc_flag_count == 3, checked above");
        let computed = compute_mc_executed(&series, column_count, mc.samples, &mc.interval_method)
            .map_err(|reason| {
                eprintln!(
                    "Error: --mc-executed refuses to seal an incoherent EXECUTED block: {reason}"
                );
                1i32
            })?;
        Some(ScientificMonteCarlo {
            status: "EXECUTED".to_string(),
            estimate: Some(computed.estimate),
            interval_low: Some(computed.interval_low),
            interval_high: Some(computed.interval_high),
            n_effective: Some(computed.n_effective),
            successes: Some(computed.successes),
            ..mc
        })
    } else {
        monte_carlo
    };

    let os = std::env::consts::OS.to_string();
    let mut flags = vec![format!("invariant={invariant}"), format!("metric={metric}")];
    if !stdio_mode.is_native() {
        flags.push(format!("stdio-mode={stdio_mode}"));
    }
    if negative_fixture {
        flags.push("negative-fixture".to_string());
    }

    let inputs = ScientificReceiptInputs {
        source_path: file,
        compiler_version: buildlang::VERSION,
        language_version: outcome.language_version.clone(),
        source_digest: ScientificDigest {
            algorithm: outcome.source_digest.algorithm.to_string(),
            hex: outcome.source_digest.hex.clone(),
        },
        input_graph_digest: ScientificDigest {
            algorithm: outcome.input_graph_digest.algorithm.to_string(),
            hex: outcome.input_graph_digest.hex.clone(),
        },
        target: "c",
        stdio_mode: if stdio_mode.is_native() {
            None
        } else {
            Some(stdio_mode.as_str())
        },
        os: &os,
        exit_code,
        wall_seconds: Some(captured.wall_seconds),
        toolchain,
        effect_policy,
        method_description: method.map(str::to_string),
        raw_stdout_digest,
        series,
        series_parsed,
        diverged,
        args: args.to_vec(),
        seed_value: seed,
        monte_carlo,
        budget,
        cross_backend: cross_backend_block,
        invariant_name: invariant_name.to_string(),
        metric: metric.to_string(),
        units: canonical_units.clone(),
        column_count,
        problem_label: problem.map(str::to_string),
        negative_fixture,
        flags,
    };

    let receipt = build_scientific_runtime_receipt(inputs);
    write_scientific_runtime_receipt(receipt_path, &receipt)?;

    // Exit-code semantics: emitting the receipt is the success signal. A
    // program may exit nonzero (or, as a negative fixture, exit 0 while
    // printing an increasing series); either way the receipt is written and
    // records the observed exit_code and verdict. We return Ok so the emit
    // succeeds; the receipt's receipt_status carries the PASS/FAIL verdict.
    Ok(())
}

fn write_scientific_runtime_receipt(
    path: &Path,
    receipt: &ScientificRuntimeReceipt,
) -> Result<(), i32> {
    let json = serde_json::to_string_pretty(receipt).map_err(|err| {
        eprintln!("Error serializing scientific-runtime receipt: {}", err);
        1
    })?;
    if path == Path::new("-") {
        println!("{}", json);
        Ok(())
    } else {
        std::fs::write(path, format!("{}\n", json)).map_err(|err| {
            eprintln!(
                "Error writing scientific-runtime receipt '{}': {}",
                path.display(),
                err
            );
            1
        })
    }
}

fn cmd_test(
    directory: &PathBuf,
    filter: Option<&str>,
    verbose: bool,
    no_fail_fast: bool,
) -> Result<(), i32> {
    // Discover .bld test files
    let entries: Vec<_> = match std::fs::read_dir(directory) {
        Ok(dir) => dir
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.path()
                    .extension()
                    .map(|ext| ext == "bld")
                    .unwrap_or(false)
            })
            .collect(),
        Err(e) => {
            eprintln!(
                "Error reading test directory '{}': {}",
                directory.display(),
                e
            );
            return Err(1);
        }
    };

    let mut tests: Vec<PathBuf> = entries.iter().map(|e| e.path()).collect();
    tests.sort();

    // Apply filter
    if let Some(pattern) = filter {
        tests.retain(|t| {
            t.file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.contains(pattern))
                .unwrap_or(false)
        });
    }

    // Only include tests that have .expected files
    let test_pairs: Vec<(PathBuf, PathBuf)> = tests
        .iter()
        .filter_map(|build_file| {
            let expected = build_file.with_extension("expected");
            if expected.exists() {
                Some((build_file.clone(), expected))
            } else {
                None
            }
        })
        .collect();

    let total = test_pairs.len();
    let skipped = tests.len() - total;
    if total == 0 {
        println!(
            "No tests found with .expected files in '{}'",
            directory.display()
        );
        return Ok(());
    }

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut errors = 0usize;
    let mut failures: Vec<String> = Vec::new();

    println!("running {} tests\n", total);

    for (build_file, expected_file) in &test_pairs {
        let name = build_file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("???");

        // --- Compile and capture output ---
        let result = (|| -> Result<String, String> {
            let source = std::fs::read_to_string(build_file).map_err(|e| format!("read: {}", e))?;
            let source = resolve_imports(&source, build_file).map_err(|_| "import".to_string())?;
            let run_base = build_file.parent().unwrap_or(Path::new("."));
            let source =
                preprocess_includes(&source, run_base).map_err(|_| "include".to_string())?;

            let source_file = SourceFile::new(build_file.to_string_lossy(), source);
            let mut lexer = Lexer::new(&source_file);
            let tokens = lexer.tokenize().map_err(|e| format!("lex: {}", e))?;
            let mut parser = Parser::new(&source_file, tokens);
            let mut ast = parser.parse().map_err(|e| format!("parse: {}", e))?;
            // A recovered (truncated) AST would run tests against dropped code and
            // could report a false pass, so treat any recovered parse error as a
            // test error rather than compile the remainder.
            if !parser.errors().is_empty() {
                return Err(format!("parse: {} error(s)", parser.errors().len()));
            }

            let source_dir = build_file.parent().unwrap_or(Path::new("."));
            let _ = resolve_modules(&mut ast, source_dir, Some(build_file.as_path()));

            let mut ctx = TypeContext::new();
            let mut checker = TypeChecker::new(&mut ctx);
            checker.set_source_file(&source_file);
            checker.set_source_dir(source_dir.to_path_buf());
            checker.check_module(&ast);
            if checker.has_errors() {
                let errs: Vec<_> = checker.errors().iter().map(|e| e.to_string()).collect();
                return Err(format!("type: {}", errs.join("; ")));
            }

            let mut codegen =
                CodeGenerator::with_source(&ctx, Target::C, Arc::from(source_file.source()));
            let output = codegen
                .generate(&ast)
                .map_err(|e| format!("codegen: {}", e))?;
            if !codegen.linear_errors().is_empty() {
                let errs: Vec<_> = codegen
                    .linear_errors()
                    .iter()
                    .map(|e| e.to_string())
                    .collect();
                return Err(format!("linear: {}", errs.join("; ")));
            }

            // Use a unique temp directory per test to avoid MSVC bat conflicts
            let test_dir = std::env::temp_dir().join(format!("buildtest_{}", name));
            let _ = std::fs::create_dir_all(&test_dir);
            let c_file = test_dir.join("main.c");
            let exe_file = test_dir.join(if cfg!(windows) { "main.exe" } else { "main" });

            std::fs::write(&c_file, &output.data).map_err(|e| format!("write: {}", e))?;

            let compiler = find_c_compiler().ok_or_else(|| "no C compiler".to_string())?;
            invoke_c_compiler(&compiler, &c_file, &exe_file, 0, &output.link_libraries)
                .map_err(|_| "cc".to_string())?;

            // MSVC bat outputs temp.exe in the c_file directory
            if !exe_file.exists() {
                let alt = test_dir.join("temp.exe");
                if alt.exists() {
                    let _ = std::fs::rename(&alt, &exe_file);
                }
            }
            if !exe_file.exists() {
                return Err("exe not created (link failed)".to_string());
            }

            let run_output = std::process::Command::new(&exe_file)
                .output()
                .map_err(|e| format!("run: {}", e))?;

            let _ = std::fs::remove_dir_all(&test_dir);

            let stdout = String::from_utf8_lossy(&run_output.stdout).replace("\r\n", "\n");
            Ok(stdout)
        })();

        match result {
            Ok(actual) => {
                let expected = std::fs::read_to_string(expected_file)
                    .unwrap_or_default()
                    .replace("\r\n", "\n");

                if actual.trim_end() == expected.trim_end() {
                    passed += 1;
                    println!("test {} ... \x1b[32mok\x1b[0m", name);
                    if verbose {
                        for line in actual.lines() {
                            println!("  {}", line);
                        }
                    }
                } else {
                    failed += 1;
                    println!("test {} ... \x1b[31mFAILED\x1b[0m", name);
                    failures.push(format!(
                        "---- {} ----\nexpected:\n{}\nactual:\n{}\n",
                        name,
                        expected.trim_end(),
                        actual.trim_end()
                    ));
                    if !no_fail_fast {
                        break;
                    }
                }
            }
            Err(stage) => {
                errors += 1;
                println!("test {} ... \x1b[33mERROR\x1b[0m ({})", name, stage);
                if !no_fail_fast {
                    break;
                }
            }
        }
    }

    // Summary
    println!();
    if !failures.is_empty() {
        println!("failures:\n");
        for f in &failures {
            println!("{}", f);
        }
    }

    let status = if failed == 0 && errors == 0 {
        "\x1b[32mok\x1b[0m"
    } else {
        "\x1b[31mFAILED\x1b[0m"
    };
    println!(
        "test result: {}. {} passed; {} failed; {} errors; {} skipped\n",
        status, passed, failed, errors, skipped
    );

    if failed > 0 || errors > 0 {
        Err(1)
    } else {
        Ok(())
    }
}

fn cmd_lint(file: &PathBuf) -> Result<(), i32> {
    if file.is_dir() {
        let input = pkg_check::load(file).map_err(|_| 1)?;
        let shown = file.display().to_string();
        let base = file.join("src");
        return lint_unit(&shown, &base, None, input.source, Some(&input.line_map));
    }
    let source = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("Error reading file '{}': {}", file.display(), e);
        1
    })?;

    let source = resolve_imports(&source, file)?;
    let base = file.parent().unwrap_or(Path::new("."));
    let source = preprocess_includes(&source, base)?;
    lint_unit(
        &file.display().to_string(),
        base,
        Some(file.as_path()),
        source,
        None,
    )
}

/// Lint one unit: a file, or the joined text of a package. With `origins`
/// every finding names the file and line it was copied from, and style
/// findings are reported for the package's own files only (a dependency's
/// style is its own business; its errors are still errors).
fn lint_unit(
    shown: &str,
    base: &Path,
    entry: Option<&Path>,
    source: String,
    origins: Option<&buildlang::pkg::local::linemap::LineMap>,
) -> Result<(), i32> {
    // `(file, line, report style findings here)` for a 1-based line of `source`.
    let place = |line: usize| -> Option<(String, usize, bool)> {
        match origins {
            Some(map) => pkg_check::place(map, line),
            None => Some((shown.to_string(), line, true)),
        }
    };
    let source_file = SourceFile::new(shown, source.clone());

    // Lex
    let mut lexer = Lexer::new(&source_file);
    let tokens = lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error: {}", e);
        if origins.is_some() {
            let pos = source_file.lookup_position(e.span.start);
            if let Some((file, line, _)) = place(pos.line as usize) {
                eprintln!("  at {}:{}:{}", file, line, pos.column);
            }
        }
        1
    })?;

    // Parse
    let mut parser = Parser::new(&source_file, tokens);
    let mut ast = parser.parse().map_err(|e| {
        eprintln!("Parse error: {}", e);
        1
    })?;

    resolve_modules(&mut ast, base, entry)?;

    // Type check
    let mut ctx = TypeContext::new();
    let mut checker = TypeChecker::new(&mut ctx);
    checker.set_source_file(&source_file);
    checker.set_source_dir(base.to_path_buf());
    checker.check_module(&ast);

    let mut warnings = 0u32;
    let mut errors = 0u32;

    // Report type errors
    let mut type_errors = checker.errors().to_vec();
    if let Some(map) = origins {
        buildlang::types::package_duplicates::rewrite(&ast, &source_file, map, &mut type_errors);
    }
    for err in &type_errors {
        let span = err.span;
        let pos = source_file.lookup_position(span.start);
        let (at_file, at_line) = match place(pos.line as usize) {
            Some((file, line, _)) => (file, line),
            None => (shown.to_string(), pos.line as usize),
        };
        eprintln!(
            "\x1b[31merror\x1b[0m: {} ({}:{}:{})",
            err, at_file, at_line, pos.column
        );
        errors += 1;
    }

    // Report parse errors
    for err in parser.errors() {
        if origins.is_some() {
            let pos = source_file.lookup_position(err.span.start);
            let (at_file, at_line) = match place(pos.line as usize) {
                Some((file, line, _)) => (file, line),
                None => (shown.to_string(), pos.line as usize),
            };
            eprintln!(
                "\x1b[31merror\x1b[0m: {} ({}:{}:{})",
                err.message(),
                at_file,
                at_line,
                pos.column
            );
        } else {
            eprintln!("\x1b[31merror\x1b[0m: {} ({})", err, shown);
        }
        errors += 1;
    }

    // Lint checks: style warnings
    for (line_num, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        let Some((at_file, line_num, own)) = place(line_num + 1) else {
            continue;
        };
        if !own {
            continue;
        }

        // Trailing whitespace
        if line.trim_end().len() < line.len() {
            eprintln!(
                "\x1b[33mwarning\x1b[0m: trailing whitespace ({}:{})",
                at_file, line_num
            );
            warnings += 1;
        }

        // TODO/FIXME markers
        if trimmed.contains("TODO") || trimmed.contains("FIXME") || trimmed.contains("HACK") {
            eprintln!(
                "\x1b[33mwarning\x1b[0m: {} ({}:{})",
                if trimmed.contains("TODO") {
                    "TODO marker"
                } else if trimmed.contains("FIXME") {
                    "FIXME marker"
                } else {
                    "HACK marker"
                },
                at_file,
                line_num
            );
            warnings += 1;
        }

        // Lines > 120 chars
        if line.len() > 120 {
            eprintln!(
                "\x1b[33mwarning\x1b[0m: line exceeds 120 characters ({} chars) ({}:{})",
                line.len(),
                at_file,
                line_num
            );
            warnings += 1;
        }
    }

    // Summary
    if errors == 0 && warnings == 0 {
        println!("No issues found in '{}'", shown);
    } else {
        println!(
            "{} error(s), {} warning(s) in '{}'",
            errors, warnings, shown
        );
    }

    if errors > 0 {
        Err(1)
    } else {
        Ok(())
    }
}

fn cmd_repl() -> Result<(), i32> {
    println!("BuildLang REPL v{}", buildlang::VERSION);
    println!("Type :help for help, :quit to exit");
    println!();

    let mut ctx = TypeContext::new();
    let mut history: Vec<String> = Vec::new();

    loop {
        use std::io::{self, Write};

        print!(">>> ");
        io::stdout().flush().unwrap();

        let mut input = String::new();
        if io::stdin().read_line(&mut input).is_err() {
            break;
        }

        let input = input.trim();
        if input.is_empty() {
            continue;
        }

        history.push(input.to_string());

        if input.starts_with(':') {
            match input {
                ":quit" | ":q" | ":exit" => break,
                ":help" | ":h" => {
                    println!("Commands:");
                    println!("  :quit, :q      - Exit the REPL");
                    println!("  :help, :h      - Show this help");
                    println!("  :tokens <expr> - Show tokens for expression");
                    println!("  :ast <expr>    - Show AST for expression");
                    println!("  :type <expr>   - Show type of expression");
                    println!("  :history       - Show command history");
                    println!("  :clear         - Clear the screen");
                    println!();
                    println!("Or enter BuildLang code to parse and analyze.");
                }
                ":history" => {
                    for (i, cmd) in history.iter().enumerate() {
                        println!("{:4}: {}", i + 1, cmd);
                    }
                }
                ":clear" => {
                    print!("\x1B[2J\x1B[1;1H");
                    io::stdout().flush().unwrap();
                }
                cmd if cmd.starts_with(":tokens ") => {
                    let expr = &cmd[8..];
                    let file = SourceFile::anonymous(expr);
                    let mut lexer = Lexer::new(&file);
                    match lexer.tokenize() {
                        Ok(tokens) => {
                            for token in tokens {
                                if !token.is_eof() {
                                    println!("  {:?}", token);
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("Error: {}", e);
                        }
                    }
                }
                cmd if cmd.starts_with(":ast ") => {
                    let expr = &cmd[5..];
                    // Wrap in a function to make it parseable
                    let wrapped = format!("fn __repl__() {{ {} }}", expr);
                    let file = SourceFile::anonymous(wrapped.clone());
                    let mut lexer = Lexer::new(&file);
                    match lexer.tokenize() {
                        Ok(tokens) => {
                            let mut parser = Parser::new(&file, tokens);
                            match parser.parse() {
                                Ok(ast) => {
                                    println!("AST:");
                                    for item in &ast.items {
                                        println!("  {:?}", item);
                                    }
                                }
                                Err(e) => {
                                    eprintln!("Parse error: {}", e);
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("Lexer error: {}", e);
                        }
                    }
                }
                cmd if cmd.starts_with(":type ") => {
                    let expr = &cmd[6..];
                    let wrapped = format!("fn __repl__() {{ {} }}", expr);
                    let file = SourceFile::anonymous(wrapped.clone());
                    let mut lexer = Lexer::new(&file);
                    match lexer.tokenize() {
                        Ok(tokens) => {
                            let mut parser = Parser::new(&file, tokens);
                            match parser.parse() {
                                Ok(ast) => {
                                    let mut checker = TypeChecker::new(&mut ctx);
                                    checker.set_source_file(&file);
                                    checker.check_module(&ast);
                                    if checker.has_errors() {
                                        for err in checker.errors() {
                                            eprintln!("Type error: {}", err);
                                        }
                                    } else {
                                        println!("Type check passed!");
                                    }
                                }
                                Err(e) => {
                                    eprintln!("Parse error: {}", e);
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("Lexer error: {}", e);
                        }
                    }
                }
                _ => {
                    eprintln!("Unknown command: {}", input);
                    eprintln!("Type :help for available commands");
                }
            }
            continue;
        }

        // Parse as a module item or expression
        let file = SourceFile::anonymous(input);
        let mut lexer = Lexer::new(&file);

        match lexer.tokenize() {
            Ok(tokens) => {
                println!("Tokens: {}", tokens.len());

                // Try to parse
                let mut parser = Parser::new(&file, tokens.clone());
                match parser.parse() {
                    Ok(ast) => {
                        println!("Parsed {} item(s)", ast.items.len());
                        for item in &ast.items {
                            println!("  - {}", item_kind_name(&item.kind));
                        }

                        // Type check
                        let mut checker = TypeChecker::new(&mut ctx);
                        checker.set_source_file(&file);
                        checker.check_module(&ast);
                        if checker.has_errors() {
                            println!("Type errors:");
                            for err in checker.errors() {
                                println!("  {}", err);
                            }
                        } else {
                            println!("Type check: OK");
                        }
                    }
                    Err(e) => {
                        // Show tokens on parse failure
                        println!("Tokens:");
                        for token in &tokens {
                            if !token.is_eof() {
                                print!("{} ", token.kind);
                            }
                        }
                        println!();
                        eprintln!("Parse error: {}", e);
                    }
                }
            }
            Err(e) => {
                eprintln!("Lexer error: {}", e);
            }
        }
    }

    println!("\nGoodbye!");
    Ok(())
}

// =============================================================================
// LSP COMMAND
// =============================================================================

fn cmd_lsp() -> Result<(), i32> {
    eprintln!(
        "BuildLang LSP server v{} starting on stdio...",
        buildlang::VERSION
    );

    match buildlang::lsp::run_server() {
        Ok(()) => {
            eprintln!("LSP server shut down cleanly.");
            Ok(())
        }
        Err(e) => {
            eprintln!("LSP server error: {}", e);
            Err(1)
        }
    }
}

fn cmd_fmt(file: &PathBuf, check: bool, write: bool) -> Result<(), i32> {
    let source = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("Error reading '{}': {}", file.display(), e);
        1
    })?;

    let formatter = buildlang::fmt::Formatter::default_formatter();
    let formatted = formatter.format_str(&source).map_err(|e| {
        eprintln!("Format error: {}", e);
        1
    })?;

    if check {
        if source != formatted {
            eprintln!("{} would be reformatted", file.display());
            return Err(1);
        }
        println!("{}: OK", file.display());
        return Ok(());
    }

    if write {
        std::fs::write(file, &formatted).map_err(|e| {
            eprintln!("Error writing '{}': {}", file.display(), e);
            1
        })?;
        println!("Formatted {}", file.display());
    } else {
        print!("{}", formatted);
    }
    Ok(())
}

// =============================================================================
// LOCAL PACKAGE REGISTRY
// =============================================================================

/// An entry in the local registry index (registry/index.json).
#[derive(Debug, serde::Deserialize)]
struct LocalRegistryEntry {
    #[allow(dead_code)]
    version: String,
    #[allow(dead_code)]
    #[serde(default)]
    description: String,
}

/// Top-level shape of registry/index.json.
#[derive(Debug, serde::Deserialize)]
struct LocalRegistryIndex {
    packages: HashMap<String, LocalRegistryEntry>,
}

/// Load the local file-based package registry.
///
/// Searches for `registry/index.json` relative to the compiler executable, then
/// falls back to the compile-time `CARGO_MANIFEST_DIR` path (good for `cargo run`).
fn load_local_registry_index() -> HashMap<String, LocalRegistryEntry> {
    // Try relative to the running executable first
    let candidates: Vec<std::path::PathBuf> = vec![
        // Works when invoked via `cargo run` from compiler/
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .join("registry")
            .join("index.json"),
        // Works for an installed binary next to a registry/ sibling
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("../registry/index.json")))
            .unwrap_or_default(),
    ];

    for path in &candidates {
        if let Ok(data) = std::fs::read_to_string(path) {
            if let Ok(index) = serde_json::from_str::<LocalRegistryIndex>(&data) {
                return index.packages;
            }
        }
    }
    HashMap::new()
}

// =============================================================================
// MODULE RESOLUTION
// =============================================================================

/// Resolve `mod foo;` declarations by loading and parsing external module files.
///
/// For each `mod foo;` (a mod declaration with no body), this function:
/// 1. Looks for `foo.bld` in the same directory, or `foo/mod.bld`
/// 2. Parses that file
/// 3. Recursively resolves sub-module declarations
/// 4. Collects all item names defined in the module
/// 5. Prefixes each definition with `foo_` (functions, structs, enums)
/// 6. Renames intra-module references in function bodies
/// 7. Appends the prefixed items into the main AST
///
/// Multi-segment paths like `foo::bar::baz()` resolve to `foo_bar_baz`
/// during lowering since lower_path joins segments with `_`.
/// Find the stdlib directory. Searches:
/// 1. `stdlib/` relative to the compiler executable
/// 2. `../stdlib/` relative to the compiler executable (for dev builds)
/// 3. `BUILDLANG_STDLIB` environment variable
/// 4. the copy compiled into `buildc`, written to a versioned temp directory
fn find_stdlib_path() -> Option<PathBuf> {
    // Check env var first
    if let Ok(path) = std::env::var("BUILDLANG_STDLIB") {
        let p = PathBuf::from(path);
        if p.is_dir() {
            return Some(p);
        }
    }
    // Relative to the compiler executable
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // stdlib/ next to the executable
            let candidate = exe_dir.join("stdlib");
            if candidate.is_dir() {
                return Some(candidate);
            }
            // ../stdlib/ (dev layout: compiler/target/release/buildc → ../../stdlib)
            for ancestor in exe_dir.ancestors().skip(1).take(4) {
                let candidate = ancestor.join("stdlib");
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    stdlib_embed::materialize()
}

/// Merge the module files of `ast` into it. `entry` is the file `ast` was
/// parsed from. With an entry, a `use` of a module file loads that file too;
/// without one (the joined text of a package, which already holds every file
/// of the package) only `mod NAME;` loads a file.
fn resolve_modules(ast: &mut Module, source_dir: &Path, entry: Option<&Path>) -> Result<(), i32> {
    let mut ledger = None;
    let mut visiting = HashSet::new();
    let mut loaded = start_resolution(entry, &mut visiting);
    resolve_modules_with_prefix(
        ast,
        source_dir,
        "",
        &mut ledger,
        &mut visiting,
        &mut loaded,
        true,
    )
}

fn resolve_modules_recording_inputs(
    ast: &mut Module,
    source_dir: &Path,
    entry: Option<&Path>,
    ledger: &mut InputDigestLedger,
) -> Result<(), i32> {
    let mut ledger = Some(ledger);
    let mut visiting = HashSet::new();
    let mut loaded = start_resolution(entry, &mut visiting);
    resolve_modules_with_prefix(
        ast,
        source_dir,
        "",
        &mut ledger,
        &mut visiting,
        &mut loaded,
        true,
    )
}

/// The entry file is on the resolution stack from the start, so an import
/// that leads back to it is never merged into itself.
fn start_resolution(entry: Option<&Path>, visiting: &mut HashSet<PathBuf>) -> LoadedModules {
    let mut loaded = LoadedModules::default();
    if let Some(entry) = entry {
        visiting.insert(std::fs::canonicalize(entry).unwrap_or_else(|_| entry.to_path_buf()));
        loaded.merge_uses = true;
    }
    loaded
}

/// Every module file merged so far, by canonical path, and every function
/// name the merge produced.
///
/// A file is merged once. `mod geom;` in two files used to merge `geom.bld`
/// twice: its structs were then defined twice, and its functions got one
/// name per loader (`geom_area` and `use2_geom_area`). A second `mod` of a
/// merged file now only teaches the declaring file the names.
#[derive(Default)]
struct LoadedModules {
    /// Canonical path to the module's prefix and the bare names of its
    /// functions (for modules that have been fully merged).
    files: HashMap<PathBuf, (String, Vec<String>)>,
    /// Spans `(start, end)` of top-level items already merged from each module
    /// file, so a selective import followed by another selective or glob import
    /// of the same file never emits duplicate definitions.
    merged_item_spans: HashMap<PathBuf, HashSet<(u32, u32)>>,
    /// Function names that are already final (`geom_area`). A parent module
    /// that merges them again must not prefix them a second time.
    final_names: HashSet<String>,
    /// Whether a `use` of a module file loads the file.
    merge_uses: bool,
}

/// What asked for a module file.
enum ModuleAsk {
    /// `mod NAME;`: every function of the module is callable by its bare name.
    Mod,
    /// `use` paths: the names they import are callable.
    Use {
        glob: bool,
        /// `(item, local name)`.
        names: Vec<(String, String)>,
    },
}

/// One module file to merge.
struct ModuleLoad {
    name: String,
    file: PathBuf,
    sub_source_dir: PathBuf,
    full_prefix: String,
    child_prefix: String,
    ask: ModuleAsk,
}

/// Resolve modules with a prefix for nested module support.
///
/// `prefix` is the chain of directory modules above `source_dir`. A module's
/// functions are named after the module's own path, whatever file declares
/// it: `geom.bld` beside the entry file gives `geom_area` (what the path call
/// `geom::area` lowers to), `sub/mod.bld` gives `sub_`, `sub/x.bld` declared
/// by it gives `sub_x_`, and a standard library module gives its own name.
///
/// `visiting` holds the canonical paths of the module files on the current
/// resolution stack. It turns an import cycle -- including a `mod NAME;` in a
/// file that resolves back to a file already being resolved -- into a
/// fail-closed diagnostic instead of unbounded recursion.
fn resolve_modules_with_prefix(
    ast: &mut Module,
    source_dir: &Path,
    prefix: &str,
    ledger: &mut Option<&mut InputDigestLedger>,
    visiting: &mut HashSet<PathBuf>,
    loaded: &mut LoadedModules,
    is_entry: bool,
) -> Result<(), i32> {
    // Collect module names from `mod foo;` declarations (content == None).
    //
    // A file-level `module NAME` header is skipped here: it names the module
    // the file provides, it is not a request to load `NAME.bld`. Loading it
    // would read the declaring file itself whenever the file is named after
    // its module (e.g. `benchmarks.bld` declaring `module benchmarks`), which
    // recurses forever.
    let mod_names: Vec<String> = ast
        .items
        .iter()
        .filter_map(|item| {
            if let ItemKind::Mod(ref m) = item.kind {
                if m.content.is_none() && !m.is_file_module {
                    return Some(m.name.name.to_string());
                }
            }
            None
        })
        .collect();

    let mut loads: Vec<ModuleLoad> = Vec::new();
    for mod_name in &mod_names {
        // Look for foo.bld or foo/mod.bld
        let mod_file = source_dir.join(format!("{}.bld", mod_name));
        let mod_dir_file = source_dir.join(mod_name).join("mod.bld");

        // Search order: source directory → stdlib directory → skip
        let stdlib_file = find_stdlib_path().map(|p| p.join(format!("{}.bld", mod_name)));

        // `child_prefix` is the prefix handed to the module's own `mod`
        // declarations: the directory chain it sits in.
        let own_prefix = if prefix.is_empty() {
            mod_name.clone()
        } else {
            format!("{}_{}", prefix, mod_name)
        };
        let (file, sub_source_dir, full_prefix, child_prefix) = if mod_file.exists() {
            (
                mod_file,
                source_dir.to_path_buf(),
                own_prefix,
                prefix.to_string(),
            )
        } else if mod_dir_file.exists() {
            (
                mod_dir_file,
                source_dir.join(mod_name),
                own_prefix.clone(),
                own_prefix,
            )
        } else if let Some(ref sf) = stdlib_file {
            if sf.exists() {
                (
                    sf.clone(),
                    sf.parent().unwrap_or(Path::new(".")).to_path_buf(),
                    mod_name.clone(),
                    String::new(),
                )
            } else {
                continue;
            }
        } else {
            continue;
        };
        loads.push(ModuleLoad {
            name: mod_name.clone(),
            file,
            sub_source_dir,
            full_prefix,
            child_prefix,
            ask: ModuleAsk::Mod,
        });
    }

    // A `use` of a module file loads the file, as `mod` does.
    let mut satisfied_uses: Vec<usize> = Vec::new();
    if loaded.merge_uses {
        let stdlib = find_stdlib_path();
        let found = use_merge::collect(ast, source_dir, stdlib.as_deref());
        satisfied_uses = found.satisfied_items;
        for request in found.requests {
            loads.push(ModuleLoad {
                name: request.name,
                file: request.file,
                sub_source_dir: request.sub_source_dir,
                full_prefix: request.full_prefix,
                child_prefix: request.child_prefix,
                ask: ModuleAsk::Use {
                    glob: request.glob,
                    names: request.names,
                },
            });
        }
    }

    if loads.is_empty() {
        return Ok(());
    }

    // Functions and types this file defines itself. A name imported by `use`
    // (or pulled in transitively as a private helper of a selective import)
    // never replaces or collides with one of them.
    let own_fn_names: HashSet<String> = ast
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Function(f) => Some(f.name.name.to_string()),
            _ => None,
        })
        .collect();
    let own_type_names: HashSet<String> = ast
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Struct(s) => Some(s.name.name.to_string()),
            ItemKind::Enum(e) => Some(e.name.name.to_string()),
            ItemKind::TypeAlias(t) => Some(t.name.name.to_string()),
            ItemKind::Trait(t) => Some(t.name.name.to_string()),
            _ => None,
        })
        .collect();

    let mut new_items: Vec<ast::Item> = Vec::new();
    // Bare function name to its final name, for every module this file declares.
    let mut imported_fns: HashMap<String, String> = HashMap::new();
    let mut every_use_merged = true;

    for load in &loads {
        // Canonicalize so the same file reached by two spellings compares equal.
        let module_key = std::fs::canonicalize(&load.file).unwrap_or_else(|_| load.file.clone());
        if visiting.contains(&module_key) {
            if matches!(load.ask, ModuleAsk::Use { .. }) {
                // Two files that import each other, or a file that imports
                // from itself: the file is being merged further up the stack
                // and is not merged a second time.
                every_use_merged = false;
                continue;
            }
            // Fail-closed cycle guard: a `mod` import cycle (a->b->a, or a
            // file importing itself) would recurse forever.
            eprintln!(
                "error: module import cycle detected at '{}' (module '{}' is already being resolved)",
                load.file.display(),
                load.name
            );
            return Err(1);
        }

        // Merged already, by this file or another: only the names are new here.
        let (merged_prefix, fns) = match loaded.files.get(&module_key) {
            Some(merged) => merged.clone(),
            None => {
                let fns =
                    merge_module_file(load, &module_key, ledger, visiting, loaded, &mut new_items)?;
                (load.full_prefix.clone(), fns)
            }
        };
        match &load.ask {
            ModuleAsk::Mod => {
                for bare in &fns {
                    imported_fns.insert(bare.clone(), format!("{}_{}", merged_prefix, bare));
                }
            }
            ModuleAsk::Use { glob, names } => {
                if *glob {
                    for bare in &fns {
                        if !own_fn_names.contains(bare) {
                            imported_fns
                                .insert(bare.clone(), format!("{}_{}", merged_prefix, bare));
                        }
                    }
                }
                for (item, local_name) in names {
                    if fns.contains(item) && !own_fn_names.contains(local_name) {
                        imported_fns
                            .insert(local_name.clone(), format!("{}_{}", merged_prefix, item));
                    }
                }
            }
        }
    }

    // A module file's `use` lines that named merged files have done their
    // work. Left in, the checker would look their paths up again from the
    // folder of the file that imports the module.
    if !is_entry && every_use_merged {
        for index in satisfied_uses.iter().rev() {
            ast.items.remove(*index);
        }
    }

    let mut own_impl_methods: HashMap<String, HashSet<String>> = HashMap::new();
    for item in &ast.items {
        if let ItemKind::Impl(imp) = &item.kind {
            if imp.trait_ref.is_none() {
                if let ast::TypeKind::Path(p) = &imp.self_ty.kind {
                    if let Some(id) = p.last_ident() {
                        let entry = own_impl_methods.entry(id.name.to_string()).or_default();
                        for impl_item in &imp.items {
                            if let ast::ImplItemKind::Function(f) = &impl_item.kind {
                                entry.insert(f.name.name.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    // Append module items to the main AST, dropping unrequested transitive
    // helper types that would collide with types defined in this file, and
    // filtering out colliding methods from merged impl blocks while preserving
    // non-conflicting methods needed by merged items.
    let mut filtered_items = Vec::with_capacity(new_items.len());
    for mut item in new_items {
        let keep = match &mut item.kind {
            ItemKind::Struct(s) => !own_type_names.contains(s.name.name.as_ref()),
            ItemKind::Enum(e) => !own_type_names.contains(e.name.name.as_ref()),
            ItemKind::TypeAlias(t) => !own_type_names.contains(t.name.name.as_ref()),
            ItemKind::Trait(t) => !own_type_names.contains(t.name.name.as_ref()),
            ItemKind::Impl(imp) if imp.trait_ref.is_none() => {
                let self_name = match &imp.self_ty.kind {
                    ast::TypeKind::Path(p) => p.last_ident().map(|i| i.name.as_ref()),
                    _ => None,
                };
                if let Some(n) = self_name {
                    if own_type_names.contains(n) {
                        if let Some(existing) = own_impl_methods.get(n) {
                            imp.items.retain(|impl_item| match &impl_item.kind {
                                ast::ImplItemKind::Function(f) => {
                                    !existing.contains(f.name.name.as_ref())
                                }
                                _ => true,
                            });
                        }
                        !imp.items.is_empty()
                    } else {
                        true
                    }
                } else {
                    true
                }
            }
            _ => true,
        };
        if keep {
            filtered_items.push(item);
        }
    }
    ast.items.extend(filtered_items);

    // Rewrite calls in the main program's existing functions and methods to
    // use prefixed names
    if !imported_fns.is_empty() {
        for item in &mut ast.items {
            match &mut item.kind {
                ItemKind::Function(f) => {
                    let mut param_names = HashSet::new();
                    for p in &f.sig.params {
                        collect_pattern_names(&p.pattern, &mut param_names);
                    }
                    if let Some(ref mut body) = f.body {
                        rewrite_imported_calls(body, &imported_fns, param_names);
                    }
                }
                ItemKind::Impl(imp) => {
                    for_each_method_body(
                        imp,
                        &mut |body: &mut ast::Block, param_names: HashSet<Arc<str>>| {
                            rewrite_imported_calls(body, &imported_fns, param_names);
                        },
                    );
                }
                _ => {}
            }
        }
    }

    Ok(())
}

/// Retain only the items needed by a selective import (`use m::{A, B}`) plus
/// the transitive closure of items in the same module they reference.
fn prune_selective_module_items(
    items: &mut Vec<ast::Item>,
    names: &[(String, String)],
    source: &str,
) {
    if names.is_empty() {
        return;
    }
    let slice_mentions_any = |slice: &str, set: &HashSet<String>| -> bool {
        let bytes = slice.as_bytes();
        let mut pos = 0;
        while pos < bytes.len() {
            if bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'_' {
                let wstart = pos;
                pos += 1;
                while pos < bytes.len()
                    && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_')
                {
                    pos += 1;
                }
                if set.contains(&slice[wstart..pos]) {
                    return true;
                }
            } else {
                pos += 1;
            }
        }
        false
    };
    let mut defined: HashSet<String> = HashSet::new();
    let mut mod_names: HashSet<String> = HashSet::new();
    for item in items.iter() {
        if let ItemKind::Mod(m) = &item.kind {
            if m.content.is_some() {
                mod_names.insert(m.name.name.to_string());
            }
        } else if let Some(id) = item.name() {
            defined.insert(id.name.to_string());
        } else if let ItemKind::ExternBlock(eb) = &item.kind {
            for ext_item in &eb.items {
                if let ast::ForeignItemKind::Fn(f) = &ext_item.kind {
                    defined.insert(f.name.name.to_string());
                }
            }
        }
    }
    let mut needed: HashSet<String> = names.iter().map(|(orig, _)| orig.clone()).collect();
    let mut kept = vec![false; items.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (idx, item) in items.iter().enumerate() {
            if kept[idx] {
                continue;
            }
            let should_keep = match &item.kind {
                ItemKind::Use(_) => false,
                ItemKind::Mod(m) => m.content.is_some() && needed.contains(m.name.name.as_ref()),
                ItemKind::Impl(imp) => {
                    let self_name = match &imp.self_ty.kind {
                        ast::TypeKind::Path(p) => p.last_ident().map(|i| i.name.as_ref()),
                        _ => None,
                    };
                    let self_hit = self_name.is_some_and(|n| needed.contains(n));
                    let self_is_external = self_name.is_none_or(|n| !defined.contains(n));
                    let header_hit = if self_is_external && imp.trait_ref.is_some() {
                        let start = item.span.start.0 as usize;
                        let end = (item.span.end.0 as usize).min(source.len());
                        if start < end {
                            let raw = &source[start..end];
                            let header = raw.split('{').next().unwrap_or(raw);
                            slice_mentions_any(header, &needed)
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    self_hit || header_hit
                }
                ItemKind::ExternBlock(eb) => eb.items.iter().any(|ext_item| {
                    matches!(
                        &ext_item.kind,
                        ast::ForeignItemKind::Fn(f) if needed.contains(f.name.name.as_ref())
                    )
                }),
                _ => item
                    .name()
                    .is_some_and(|id| needed.contains(id.name.as_ref())),
            };
            if should_keep {
                kept[idx] = true;
                changed = true;
                if matches!(item.kind, ItemKind::Mod(_)) {
                    continue;
                }
                let start = item.span.start.0 as usize;
                let end = (item.span.end.0 as usize).min(source.len());
                if start < end {
                    let slice = &source[start..end];
                    let bytes = slice.as_bytes();
                    let mut pos = 0;
                    while pos < bytes.len() {
                        if bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'_' {
                            let wstart = pos;
                            pos += 1;
                            while pos < bytes.len()
                                && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_')
                            {
                                pos += 1;
                            }
                            let word = &slice[wstart..pos];
                            if defined.contains(word) && needed.insert(word.to_string()) {
                                changed = true;
                            } else if mod_names.contains(word)
                                && slice.as_bytes().get(pos..pos + 2) == Some(b"::")
                                && needed.insert(word.to_string())
                            {
                                changed = true;
                            }
                        } else {
                            pos += 1;
                        }
                    }
                }
            }
        }
    }
    // Retain `use` declarations from a selectively imported module only when
    // at least one kept non-`Use` item references an imported leaf name (or
    // when the `use` is a glob). This prevents unrelated `use` statements in
    // large library roots from leaking into selective importers.
    let mut kept_words: HashSet<String> = HashSet::new();
    for (idx, item) in items.iter().enumerate() {
        if !kept[idx] || matches!(item.kind, ItemKind::Use(_)) {
            continue;
        }
        let start = item.span.start.0 as usize;
        let end = (item.span.end.0 as usize).min(source.len());
        if start < end {
            let slice = &source[start..end];
            let bytes = slice.as_bytes();
            let mut pos = 0;
            while pos < bytes.len() {
                if bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'_' {
                    let wstart = pos;
                    pos += 1;
                    while pos < bytes.len()
                        && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_')
                    {
                        pos += 1;
                    }
                    kept_words.insert(slice[wstart..pos].to_string());
                } else {
                    pos += 1;
                }
            }
        }
    }
    if kept_words.is_empty() {
        items.clear();
        return;
    }
    fn use_tree_referenced(tree: &ast::UseTree, kept_words: &HashSet<String>) -> bool {
        match &tree.kind {
            ast::UseTreeKind::Glob(_) => true,
            ast::UseTreeKind::Simple { path, rename } => {
                if let Some(alias) = rename {
                    kept_words.contains(alias.name.as_ref())
                } else {
                    path.segments
                        .last()
                        .is_some_and(|seg| kept_words.contains(seg.ident.name.as_ref()))
                }
            }
            ast::UseTreeKind::Nested { trees, .. } => {
                trees.iter().any(|c| use_tree_referenced(c, kept_words))
            }
        }
    }
    for (idx, item) in items.iter().enumerate() {
        if let ItemKind::Use(u) = &item.kind {
            if use_tree_referenced(&u.tree, &kept_words) {
                kept[idx] = true;
            }
        }
    }
    let mut keep_iter = kept.into_iter();
    items.retain(|_| keep_iter.next().unwrap_or(false));
}

/// Call `visit` with the body and the parameter names of every method of an
/// impl block.
fn for_each_method_body(
    imp: &mut ast::ImplDef,
    visit: &mut dyn FnMut(&mut ast::Block, HashSet<Arc<str>>),
) {
    for impl_item in &mut imp.items {
        if let ast::ImplItemKind::Function(f) = &mut impl_item.kind {
            let mut param_names = HashSet::new();
            for p in &f.sig.params {
                collect_pattern_names(&p.pattern, &mut param_names);
            }
            if let Some(ref mut body) = f.body {
                visit(&mut **body, param_names);
            }
        }
    }
}

/// Read, parse and merge one module file into `new_items`. Returns the bare
/// names of the functions the module defines.
fn merge_module_file(
    load: &ModuleLoad,
    module_key: &Path,
    ledger: &mut Option<&mut InputDigestLedger>,
    visiting: &mut HashSet<PathBuf>,
    loaded: &mut LoadedModules,
    new_items: &mut Vec<ast::Item>,
) -> Result<Vec<String>, i32> {
    let actual_file = &load.file;
    let mod_name = &load.name;
    let full_prefix = &load.full_prefix;
    visiting.insert(module_key.to_path_buf());

    // Read and parse the module file
    let mod_bytes = std::fs::read(actual_file).map_err(|e| {
        eprintln!(
            "Error reading module file '{}': {}",
            actual_file.display(),
            e
        );
        1
    })?;
    if let Some(ledger) = ledger.as_deref_mut() {
        ledger.record("module", actual_file, &mod_bytes);
    }
    let mod_source = String::from_utf8(mod_bytes).map_err(|e| {
        eprintln!(
            "Error reading module file '{}': {}",
            actual_file.display(),
            e
        );
        1
    })?;

    let mod_source_file = SourceFile::new(actual_file.to_string_lossy(), mod_source);
    let mut mod_lexer = Lexer::new(&mod_source_file);
    let mod_tokens = mod_lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error in module '{}': {}", mod_name, e);
        1
    })?;

    let mut mod_parser = Parser::new(&mod_source_file, mod_tokens);
    let mut mod_ast = mod_parser.parse().map_err(|e| {
        eprintln!("Parse error in module '{}': {}", mod_name, e);
        for err in mod_parser.errors() {
            eprintln!("  {}", err);
        }
        1
    })?;
    report_parse_errors(actual_file, &mod_source_file, mod_parser.errors())?;

    // Collect all bare top-level function names in the module before selective
    // pruning / span deduplication so intra-module call rewriting and sibling
    // callers still see functions merged by an earlier selective import.
    let all_mod_fns: HashSet<String> = mod_ast
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Function(f) if f.sig.abi.is_none() => Some(f.name.name.to_string()),
            _ => None,
        })
        .collect();

    // For selective imports (`use m::{A, B}` without `*`), retain only the
    // requested items and the transitive closure of module items they reference.
    if let ModuleAsk::Use { glob: false, names } = &load.ask {
        prune_selective_module_items(&mut mod_ast.items, names, mod_source_file.source());
    }

    // Deduplicate against items already merged from this module file by an
    // earlier selective import (never drop `use` items so sub-module resolution
    // still runs cleanly).
    {
        let seen_spans = loaded
            .merged_item_spans
            .entry(module_key.to_path_buf())
            .or_default();
        mod_ast.items.retain(|item| {
            if matches!(item.kind, ItemKind::Use(_)) {
                return true;
            }
            seen_spans.insert((item.span.start.0, item.span.end.0))
        });
    }

    // Recursively resolve sub-modules within this module
    resolve_modules_with_prefix(
        &mut mod_ast,
        &load.sub_source_dir,
        &load.child_prefix,
        ledger,
        visiting,
        loaded,
        false,
    )?;
    // Done with this module's subtree; drop it from the stack so a sibling
    // branch may legitimately include the same module again (a diamond is
    // not a cycle).
    visiting.remove(module_key);

    // Collect names defined in this module (for intra-module rewriting).
    // Functions merged in from the module's own sub-modules carry their
    // final names already and are left as they are. So does a function with
    // a foreign ABI (`extern "C" fn`): its name is the symbol C code links
    // against, so `kern.bld` exporting `fk_area` must emit `fk_area`, not
    // `kern_fk_area`. A path call `kern::fk_area(..)` finds it through the
    // lowerer's `c_abi_fns`.
    let mut mod_defined: std::collections::HashSet<String> = mod_ast
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Function(f)
                if !loaded.final_names.contains(f.name.name.as_ref()) && f.sig.abi.is_none() =>
            {
                Some(f.name.name.to_string())
            }
            _ => None,
        })
        .collect();
    for bare in &all_mod_fns {
        if loaded
            .final_names
            .contains(&format!("{}_{}", full_prefix, bare))
        {
            mod_defined.insert(bare.clone());
        }
    }
    let mut own_fns: Vec<String> = mod_defined.iter().cloned().collect();
    own_fns.sort();
    for bare in &own_fns {
        loaded
            .final_names
            .insert(format!("{}_{}", full_prefix, bare));
    }
    if !matches!(load.ask, ModuleAsk::Use { glob: false, .. }) {
        loaded.files.insert(
            module_key.to_path_buf(),
            (full_prefix.clone(), own_fns.clone()),
        );
    }

    // Merge module items with name prefixing.
    // Functions are prefixed: `add` → `math_helpers_add`
    // This matches how lower_path joins path segments with `_`:
    // `math_helpers::add(...)` emits a call to `math_helpers_add`.
    for mut item in mod_ast.items {
        // Dependency test suites (`#[cfg(test)]`) are not part of a module's
        // public API when imported into another file.
        let is_cfg_test = item.attrs.iter().any(|attr| {
            attr.path
                .last_ident()
                .is_some_and(|id| id.name.as_ref() == "cfg")
                && matches!(
                    &attr.args,
                    buildlang::ast::AttrArgs::Delimited(tokens)
                        if tokens.iter().any(|tt| matches!(
                            tt,
                            buildlang::ast::TokenTree::Token(t)
                                if mod_source_file.source().get(t.span.start.0 as usize..t.span.end.0 as usize)
                                    == Some("test")
                        ))
                )
        });
        if is_cfg_test {
            continue;
        }
        // A method that calls a function of its own module by bare name
        // reaches the prefixed function, as a function of the module does.
        if let ItemKind::Impl(imp) = &mut item.kind {
            for_each_method_body(
                imp,
                &mut |body: &mut ast::Block, param_names: HashSet<Arc<str>>| {
                    rewrite_intra_module_calls(body, &mod_defined, full_prefix, param_names);
                },
            );
        }
        match item.kind {
            ItemKind::Function(f) if !mod_defined.contains(f.name.name.as_ref()) => {
                // A sub-module's function: named and rewritten already.
                new_items.push(ast::Item::new(
                    ItemKind::Function(f),
                    Visibility::default(),
                    Vec::new(),
                    Span::dummy(),
                ));
            }
            ItemKind::Function(f) => {
                let mut prefixed_fn = *f;
                let original_name = prefixed_fn.name.name.to_string();
                prefixed_fn.name = ast::Ident {
                    name: Arc::from(format!("{}_{}", full_prefix, original_name)),
                    span: prefixed_fn.name.span,
                };
                // Rewrite intra-module calls in the function body:
                // if this function calls `helper()` and `helper` is defined
                // in the same module, rewrite to `math_helpers_helper()`.
                // Seed the shadow scope with this function's parameter names
                // first so a parameter shadowing a sibling module function is
                // not rewritten.
                let mut param_names = HashSet::new();
                for p in &prefixed_fn.sig.params {
                    collect_pattern_names(&p.pattern, &mut param_names);
                }
                if let Some(ref mut body) = prefixed_fn.body {
                    rewrite_intra_module_calls(body, &mod_defined, full_prefix, param_names);
                }
                new_items.push(ast::Item::new(
                    ItemKind::Function(Box::new(prefixed_fn)),
                    Visibility::default(),
                    Vec::new(),
                    Span::dummy(),
                ));
            }
            _ => {
                new_items.push(item);
            }
        }
    }
    Ok(own_fns)
}

/// Names bound by a pattern (function params, `let`, closure params, loop and
/// match patterns). Used by the module-call rewriter to detect when a callee
/// identifier is actually a shadowing local/parameter rather than a free
/// reference to a module function. Over-collecting is the safe direction (it
/// only ever suppresses a rewrite, turning a would-be silent miscompile into
/// either correct resolution or a loud name error); under-collecting is the
/// dangerous direction, so every binding pattern kind is covered.
fn collect_pattern_names(pat: &ast::Pattern, out: &mut HashSet<Arc<str>>) {
    use ast::PatternKind as P;
    match &pat.kind {
        P::Ident {
            name, subpattern, ..
        }
        | P::RefBind {
            name, subpattern, ..
        } => {
            out.insert(name.name.clone());
            if let Some(sub) = subpattern {
                collect_pattern_names(sub, out);
            }
        }
        P::Tuple(pats) | P::Slice(pats) | P::Or(pats) => {
            for p in pats {
                collect_pattern_names(p, out);
            }
        }
        P::TupleStruct { patterns, .. } => {
            for p in patterns {
                collect_pattern_names(p, out);
            }
        }
        P::Struct { fields, .. } => {
            for f in fields {
                collect_pattern_names(&f.pattern, out);
            }
        }
        P::Ref { pattern, .. } | P::Box(pattern) | P::Paren(pattern) => {
            collect_pattern_names(pattern, out);
        }
        P::Wildcard
        | P::Rest
        | P::Literal(_)
        | P::Path(_)
        | P::Range { .. }
        | P::Macro { .. }
        | P::Error => {}
    }
}

/// A lexical shadow tracker for the module-call rewriter: a stack of scope
/// frames, each holding the names bound in that scope. A callee identifier that
/// is bound in ANY live frame is a local/parameter shadowing a module function
/// of the same name, so it must NOT be prefix-rewritten. Without this, the
/// rewriter renamed a call purely by name-set membership and silently
/// retargeted a fn-pointer parameter (e.g. `fn run(square: fn(i32)->i32) {
/// square(x) }`) to a same-named module function -- a wrong-callee miscompile.
#[derive(Default)]
struct ShadowScope {
    frames: Vec<HashSet<Arc<str>>>,
}

impl ShadowScope {
    fn push(&mut self, names: HashSet<Arc<str>>) {
        self.frames.push(names);
    }

    fn push_empty(&mut self) {
        self.frames.push(HashSet::new());
    }

    fn pop(&mut self) {
        self.frames.pop();
    }

    /// Add a name to the current (innermost) frame, e.g. for a `let` binding as
    /// the walk passes it.
    fn bind(&mut self, name: Arc<str>) {
        if let Some(top) = self.frames.last_mut() {
            top.insert(name);
        }
    }

    fn is_bound(&self, name: &str) -> bool {
        self.frames.iter().any(|frame| frame.contains(name))
    }
}

/// Collect the names a pattern binds into a fresh scope frame.
fn scope_frame_for_pattern(pat: &ast::Pattern) -> HashSet<Arc<str>> {
    let mut names = HashSet::new();
    collect_pattern_names(pat, &mut names);
    names
}

/// Rewrite calls to module-local functions within a function body. `param_names`
/// seeds the shadow scope with the function's parameter names so a parameter
/// that shadows a sibling module function is left as the parameter reference.
fn rewrite_intra_module_calls(
    body: &mut ast::Block,
    mod_defined: &HashSet<String>,
    prefix: &str,
    param_names: HashSet<Arc<str>>,
) {
    let mut scope = ShadowScope::default();
    scope.push(param_names);
    walk_calls_in_block(body, &mut scope, &mut |ident: &mut ast::Ident| {
        if mod_defined.contains(ident.name.as_ref()) {
            ident.name = Arc::from(format!("{}_{}", prefix, ident.name));
        }
    });
}

/// Walk EVERY call expression reachable from a block and apply `rename` to each
/// call's callee identifier that is NOT shadowed by a local/parameter binding.
/// This is the single, EXHAUSTIVE structural walk shared by both intra-module
/// prefixing and main-program imported-call rewriting. Using one exhaustive
/// walker (rather than two ad-hoc walkers that each descended into only a
/// handful of contexts and drifted apart) is what fixes bare module calls
/// failing to resolve inside loop bodies, match arms, method-call arguments,
/// and other previously un-walked contexts. The match is exhaustive on purpose:
/// a new `ExprKind` variant forces this walker to be updated instead of
/// silently regressing.
///
/// `scope` tracks the lexical bindings in force at each call site (function
/// params, `let`, closure params, and loop/match patterns), so a callee that
/// names a parameter or local is never mistaken for a free module-function
/// reference and mis-rewritten. Calls inside a formatting or assert macro's
/// arguments are renamed through the source-position table in the lexer,
/// because those arguments are re-parsed from tokens later.
fn walk_calls_in_block(
    block: &mut ast::Block,
    scope: &mut ShadowScope,
    rename: &mut dyn FnMut(&mut ast::Ident),
) {
    scope.push_empty();
    for stmt in &mut block.stmts {
        match &mut stmt.kind {
            ast::StmtKind::Expr(expr) | ast::StmtKind::Semi(expr) => {
                walk_calls_in_expr(expr, scope, rename);
            }
            ast::StmtKind::Local(local) => {
                // The RHS is evaluated in the OUTER scope (the binding is not yet
                // in force), so walk it before binding the pattern's names. The
                // let-else diverge block is also walked here, also pre-binding
                // (the let-else bindings are not in force in the else block).
                // NOTE: let-else is currently REJECTED by the type checker
                // (UnsupportedConstruct) because codegen cannot lower it; the
                // walk keeps the rewriter exhaustive so module calls in the
                // else block resolve correctly once lowering lands.
                if let Some(ref mut init) = local.init {
                    walk_calls_in_expr(&mut init.expr, scope, rename);
                    if let Some(ref mut diverge) = init.diverge {
                        walk_calls_in_expr(diverge, scope, rename);
                    }
                }
                let mut names = HashSet::new();
                collect_pattern_names(&local.pattern, &mut names);
                for n in names {
                    scope.bind(n);
                }
            }
            ast::StmtKind::Item(_) | ast::StmtKind::Empty | ast::StmtKind::Macro { .. } => {}
        }
    }
    scope.pop();
}

fn walk_calls_in_expr(
    expr: &mut ast::Expr,
    scope: &mut ShadowScope,
    rename: &mut dyn FnMut(&mut ast::Ident),
) {
    use ast::ExprKind as E;
    match &mut expr.kind {
        E::Call { func, args } => {
            if let E::Ident(ref mut ident) = func.kind {
                // Only rewrite a free reference to a module function. A callee
                // that names a bound local/parameter shadows the module function
                // and must be left alone (else a fn-pointer param call silently
                // retargets to the module function).
                if !scope.is_bound(ident.name.as_ref()) {
                    rename(ident);
                }
            }
            walk_calls_in_expr(func, scope, rename);
            for arg in args {
                walk_calls_in_expr(arg, scope, rename);
            }
        }
        E::MethodCall { receiver, args, .. } => {
            walk_calls_in_expr(receiver, scope, rename);
            for arg in args {
                walk_calls_in_expr(arg, scope, rename);
            }
        }
        E::Binary { left, right, .. } => {
            walk_calls_in_expr(left, scope, rename);
            walk_calls_in_expr(right, scope, rename);
        }
        E::Assign { target, value, .. } => {
            walk_calls_in_expr(target, scope, rename);
            walk_calls_in_expr(value, scope, rename);
        }
        E::Index { expr: e, index } => {
            walk_calls_in_expr(e, scope, rename);
            walk_calls_in_expr(index, scope, rename);
        }
        E::Unary { expr: e, .. }
        | E::Deref(e)
        | E::Ref { expr: e, .. }
        | E::Field { expr: e, .. }
        | E::TupleField { expr: e, .. }
        | E::Cast { expr: e, .. }
        | E::TypeAscription { expr: e, .. }
        | E::AIInfer { expr: e, .. }
        | E::Try(e)
        | E::Await(e)
        | E::Paren(e) => {
            walk_calls_in_expr(e, scope, rename);
        }
        E::Closure { params, body, .. } => {
            // Closure parameters shadow within the closure body only.
            let mut names = HashSet::new();
            for p in params {
                collect_pattern_names(&p.pattern, &mut names);
            }
            scope.push(names);
            walk_calls_in_expr(body, scope, rename);
            scope.pop();
        }
        E::Array(items) | E::Tuple(items) => {
            for it in items {
                walk_calls_in_expr(it, scope, rename);
            }
        }
        E::ArrayRepeat { element, count } => {
            walk_calls_in_expr(element, scope, rename);
            walk_calls_in_expr(count, scope, rename);
        }
        E::Struct { fields, rest, .. } => {
            for f in fields {
                if let Some(ref mut v) = f.value {
                    walk_calls_in_expr(v, scope, rename);
                }
            }
            if let Some(ref mut r) = rest {
                walk_calls_in_expr(r, scope, rename);
            }
        }
        E::If {
            condition,
            then_branch,
            else_branch,
        } => {
            walk_calls_in_expr(condition, scope, rename);
            walk_calls_in_block(then_branch, scope, rename);
            if let Some(ref mut eb) = else_branch {
                walk_calls_in_expr(eb, scope, rename);
            }
        }
        E::IfLet {
            pattern,
            expr: e,
            then_branch,
            else_branch,
        } => {
            walk_calls_in_expr(e, scope, rename);
            // Pattern bindings are in force only in the `then` branch.
            scope.push(scope_frame_for_pattern(pattern));
            walk_calls_in_block(then_branch, scope, rename);
            scope.pop();
            if let Some(ref mut eb) = else_branch {
                walk_calls_in_expr(eb, scope, rename);
            }
        }
        E::Match { scrutinee, arms } => {
            walk_calls_in_expr(scrutinee, scope, rename);
            for arm in arms {
                // Arm-pattern bindings are in force in the guard and body.
                scope.push(scope_frame_for_pattern(&arm.pattern));
                if let Some(ref mut g) = arm.guard {
                    walk_calls_in_expr(g, scope, rename);
                }
                walk_calls_in_expr(&mut arm.body, scope, rename);
                scope.pop();
            }
        }
        E::While {
            condition, body, ..
        } => {
            walk_calls_in_expr(condition, scope, rename);
            walk_calls_in_block(body, scope, rename);
        }
        E::WhileLet {
            pattern,
            expr: e,
            body,
            ..
        } => {
            walk_calls_in_expr(e, scope, rename);
            scope.push(scope_frame_for_pattern(pattern));
            walk_calls_in_block(body, scope, rename);
            scope.pop();
        }
        E::For {
            pattern,
            iter,
            body,
            ..
        } => {
            walk_calls_in_expr(iter, scope, rename);
            scope.push(scope_frame_for_pattern(pattern));
            walk_calls_in_block(body, scope, rename);
            scope.pop();
        }
        E::Loop { body, .. } | E::Unsafe(body) | E::Async { body, .. } => {
            walk_calls_in_block(body, scope, rename);
        }
        E::Handle { handlers, body, .. } => {
            for h in handlers {
                // Handler operation params shadow within that handler body.
                let mut names = HashSet::new();
                for p in &h.params {
                    collect_pattern_names(&p.pattern, &mut names);
                }
                scope.push(names);
                walk_calls_in_expr(&mut h.body, scope, rename);
                scope.pop();
            }
            walk_calls_in_block(body, scope, rename);
        }
        E::Block(block) => {
            walk_calls_in_block(block, scope, rename);
        }
        E::Return(opt) | E::Resume(opt) => {
            if let Some(ref mut e) = opt {
                walk_calls_in_expr(e, scope, rename);
            }
        }
        E::Break { value, .. } => {
            if let Some(ref mut e) = value {
                walk_calls_in_expr(e, scope, rename);
            }
        }
        E::Range { start, end, .. } => {
            if let Some(ref mut s) = start {
                walk_calls_in_expr(s, scope, rename);
            }
            if let Some(ref mut en) = end {
                walk_calls_in_expr(en, scope, rename);
            }
        }
        E::AIQuery { prompt, options } => {
            walk_calls_in_expr(prompt, scope, rename);
            for (_, e) in options {
                walk_calls_in_expr(e, scope, rename);
            }
        }
        E::Perform { args, .. } => {
            for arg in args {
                walk_calls_in_expr(arg, scope, rename);
            }
        }
        // Leaves and un-rewritable contexts: identifiers/paths/literals hold no
        // nested calls; `break`/`continue` labels are not exprs; macro argument
        // tokens are unstructured and cannot be structurally rewritten here.
        E::Macro { path, tokens, .. } => {
            // Macro arguments stay raw tokens until the checker and the
            // lowering re-parse them. Parse them here, rename their calls
            // with the same scope, and record each new name by its source
            // position so both re-parses pick it up.
            let name = path
                .segments
                .last()
                .map(|s| s.ident.name.clone())
                .unwrap_or_else(|| Arc::from(""));
            let mut args = buildlang::types::macro_call_arg_exprs(&name, tokens);
            for arg in &mut args {
                walk_calls_in_expr(arg, scope, &mut |ident: &mut ast::Ident| {
                    let before = ident.name.clone();
                    rename(ident);
                    if ident.name != before {
                        buildlang::lexer::register_macro_ident_rename(
                            ident.span,
                            ident.name.clone(),
                        );
                    }
                });
            }
        }
        // Leaves: identifiers, paths and literals hold no nested calls;
        // `break`/`continue` labels are not exprs.
        E::Literal(_) | E::Ident(_) | E::Path(_) | E::Continue { .. } | E::Error => {}
    }
}

/// Rewrite bare function calls in the main program to use module-prefixed names.
/// E.g., `i32_min(a, b)` → `core_i32_min(a, b)` when `core.bld` defines `i32_min`.
/// `param_names` seeds the shadow scope so a fn-pointer parameter that shadows an
/// imported function name stays a reference to the parameter.
fn rewrite_imported_calls(
    body: &mut ast::Block,
    imported: &HashMap<String, String>,
    param_names: HashSet<Arc<str>>,
) {
    let mut scope = ShadowScope::default();
    scope.push(param_names);
    walk_calls_in_block(body, &mut scope, &mut |ident: &mut ast::Ident| {
        if let Some(prefixed) = imported.get(ident.name.as_ref()) {
            ident.name = Arc::from(prefixed.as_str());
        }
    });
}

/// Append the WebAssembly math prelude (`wasm_detmath.bld`): BuildLang ports
/// of the portable transcendentals, so `sin`, `pow`, `atan2` and the rest
/// compile for the browser. The backend drops every prelude function the
/// program never reaches.
fn with_wasm_detmath(source: String) -> String {
    format!(
        "{source}\n\n{}",
        buildlang::codegen::backend::wasm::DETMATH_PRELUDE
    )
}

#[allow(clippy::too_many_arguments)]
fn cmd_compile(
    input: &PathBuf,
    output: Option<&std::path::Path>,
    opt_level: u8,
    debug: bool,
    target_override: Option<&str>,
    entry: Option<&str>,
    shader_model_str: &str,
    stdio_mode: StdioMode,
    superopt: bool,
    emit_cert: Option<&Path>,
    emit_gpu_cert: Option<&Path>,
    subgroup_strict_bit_exact: bool,
    native_cpu: bool,
    strict_ownership: bool,
) -> Result<(), i32> {
    // Read source file
    let source = std::fs::read_to_string(input).map_err(|e| {
        eprintln!("Error reading file '{}': {}", input.display(), e);
        1
    })?;

    // Resolve `// import <pkg>` and `use <pkg>;` directives
    let source = resolve_imports(&source, input)?;

    // Expand `include!("path")` directives
    let base_dir = input.parent().unwrap_or(Path::new("."));
    let source = preprocess_includes(&source, base_dir)?;

    // `--target wasm` (or a `.wasm`/`.wat` output) appends the BuildLang math
    // prelude, so math builtins have a WebAssembly implementation.
    let wasm_requested = match target_override {
        Some(t) => parse_codegen_target(t)
            .map(|t| t == Target::Wasm)
            .unwrap_or(false),
        None => {
            output
                .and_then(|p| p.extension())
                .and_then(|e| e.to_str())
                .and_then(target_from_extension)
                == Some(Target::Wasm)
        }
    };
    let source = if wasm_requested {
        with_wasm_detmath(source)
    } else {
        source
    };

    let source_file = SourceFile::new(input.to_string_lossy(), source);

    // Tokenize
    let mut lexer = Lexer::new(&source_file);
    let tokens = lexer.tokenize().map_err(|e| {
        eprintln!("Lexer error: {}", e);
        1
    })?;

    // Parse
    let mut parser = Parser::new(&source_file, tokens);
    let mut ast = parser.parse().map_err(|e| {
        eprintln!("Parse error: {}", e);
        for err in parser.errors() {
            eprintln!("  {}", err);
        }
        1
    })?;

    report_parse_errors(input, &source_file, parser.errors())?;

    // Resolve `mod foo;` declarations - load and merge external module files
    let source_dir = input.parent().unwrap_or(Path::new("."));
    resolve_modules(&mut ast, source_dir, Some(input.as_path()))?;

    // Type check
    let mut ctx = TypeContext::new();
    let mut checker = TypeChecker::new(&mut ctx);
    checker.set_source_file(&source_file);
    checker.set_source_dir(source_dir.to_path_buf());
    checker.check_module(&ast);

    if checker.has_errors() {
        for err in checker.errors() {
            // Show error with source location: file:line:col
            let line = source_file.lookup_line(err.span.start);
            let line_start = source_file.line_start(line).unwrap_or(err.span.start);
            let col = err.span.start.0.saturating_sub(line_start.0) as usize;
            eprintln!(
                "error[{}:{}:{}]: {}",
                input.display(),
                line + 1,
                col + 1,
                err.error
            );

            // Show the source line with an underline
            if let Some(src_line) = source_file.source().lines().nth(line) {
                eprintln!("  {} | {}", line + 1, src_line);
                let padding = format!("{}", line + 1).len();
                let underline_pos = col;
                let underline_len =
                    (err.span.end.0.saturating_sub(err.span.start.0) as usize).max(1);
                eprintln!(
                    "  {} | {}{}",
                    " ".repeat(padding),
                    " ".repeat(underline_pos),
                    "^".repeat(underline_len.min(src_line.len().saturating_sub(underline_pos)))
                );
            }

            if let Some(help) = &err.help {
                eprintln!("  help: {}", help);
            }
            for note in &err.notes {
                eprintln!("  note: {}", note);
            }
        }
        return Err(1);
    }

    // Select target: explicit --target flag > output extension > default (C)
    let target = if let Some(t) = target_override {
        parse_codegen_target(t).map_err(|err| {
            eprintln!("{}", err);
            1
        })?
    } else if let Some(ext) = output.and_then(|p| p.extension()).and_then(|e| e.to_str()) {
        target_from_extension(ext).unwrap_or(Target::C)
    } else {
        Target::C
    };
    let wants_wat = target == Target::Wasm
        && match target_override {
            Some(t) => t == "wat",
            None => output.and_then(|p| p.extension()).and_then(|e| e.to_str()) == Some("wat"),
        };
    reject_unsupported_stdio_mode(stdio_mode, target)?;
    if entry.is_some()
        && !matches!(
            target,
            Target::SpirV | Target::Hlsl | Target::Glsl | Target::Msl | Target::Wgsl
        )
    {
        eprintln!(
            "Error: --entry selects a shader entry point; target `{target}` is not a shader target (spirv, hlsl, glsl, msl, wgsl)"
        );
        return Err(1);
    }

    // `-o NAME.exe` with no explicit target asks for an executable. It used to
    // write C source under the .exe name (issue #84); build the program the
    // way `buildc run` does and copy the executable there instead.
    if target_override.is_none() {
        if let Some(dest) = output.filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                || (cfg!(unix) && p.extension().is_none())
        }) {
            let CompiledProgram { temp_dir, exe_file } = compile_program_to_exe_with(
                input,
                stdio_mode,
                None,
                opt_level,
                superopt,
                emit_cert,
                native_cpu,
                strict_ownership,
            )?;
            let copied = std::fs::copy(&exe_file, dest);
            let _ = std::fs::remove_dir_all(&temp_dir);
            copied.map_err(|e| {
                eprintln!("Failed to write executable '{}': {}", dest.display(), e);
                1
            })?;
            println!(
                "Compiled {} -> {} (executable)",
                input.display(),
                dest.display()
            );
            return Ok(());
        }
    }

    // Determine output path using target's default extension
    let output_path = output
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| input.with_extension(target.extension()));

    // Code generation (pass source for macro expansion)
    let hlsl_sm = HlslShaderModel::parse(shader_model_str).map_err(|err| {
        eprintln!("Error: {err}");
        1
    })?;
    let mut codegen = CodeGenerator::with_source(&ctx, target, source_file.source().into());
    codegen.hlsl_shader_model = hlsl_sm;
    codegen.wasm_text = wants_wat;
    codegen.entry = entry.map(str::to_string);
    codegen.set_stdio_mode(stdio_mode);
    codegen.opt_level = opt_level;
    codegen.superopt = superopt;
    codegen.gpu_tv = emit_gpu_cert.is_some();
    codegen.subgroup_strict_bit_exact = subgroup_strict_bit_exact;
    // Enable ReShade boilerplate for .fx output files
    if output_path.extension().and_then(|e| e.to_str()) == Some("fx") {
        codegen.reshade = true;
    }
    let generated = codegen.generate(&ast);
    let generated = generated.map_err(|e| {
        let rejected = matches!(
            e,
            buildlang::codegen::backend::CodegenError::Rejected { .. }
        );
        if target == Target::Wasm && !rejected {
            eprintln!("error: the wasm target cannot compile this program: {}", e);
        } else if matches!(target, Target::X86_64Pe | Target::X86_64Elf) && !rejected {
            eprintln!(
                "error: the x86-64 native target cannot compile this program: {}",
                e
            );
        } else {
            report_codegen_error(&e, &source_file);
            for more in codegen.further_rejections() {
                report_codegen_error(more, &source_file);
            }
        }
        1
    })?;
    if !codegen.linear_errors().is_empty() {
        eprintln!("Linear type errors found:");
        for err in codegen.linear_errors() {
            eprintln!("  {}", err);
        }
        return Err(1);
    }
    if strict_ownership {
        let Some(mir) = codegen.mir() else {
            eprintln!("Error: MIR module unavailable for --strict-ownership verification");
            return Err(1);
        };
        let manifest =
            buildlang::codegen::audit_mir_ownership_safety(mir, &input.to_string_lossy()).map_err(
                |err| {
                    eprintln!("Error: {err}");
                    1
                },
            )?;
        if !manifest.passed {
            for v in &manifest.violations {
                eprintln!(
                    "Ownership violation [{:?}]: {} (chain: {})",
                    v.kind,
                    v.message,
                    v.call_chain.join(" -> ")
                );
            }
            return Err(1);
        }
    }
    if let (Some(cert_path), Some(cert)) = (emit_cert, codegen.superopt_cert()) {
        write_superopt_cert(cert, cert_path)?;
    }
    if let Some(gpu_cert_path) = emit_gpu_cert {
        if let Some(gpu_cert) = codegen.gpu_tv_cert() {
            write_gpu_tv_cert(gpu_cert, gpu_cert_path)?;
        } else {
            eprintln!(
                "Error: --emit-gpu-cert requires a GPU shader target (wgsl, hlsl, msl, spirv, glsl) with at least one #[compute] kernel"
            );
            return Err(1);
        }
    }

    // Write output
    std::fs::write(&output_path, &generated.data).map_err(|e| {
        eprintln!("Failed to write output: {}", e);
        1
    })?;
    #[cfg(unix)]
    if target == Target::X86_64Elf {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&output_path, std::fs::Permissions::from_mode(0o755));
    }

    println!("Compiled {} -> {}", input.display(), output_path.display());

    if debug {
        println!("Debug info: enabled");
    }
    if opt_level > 0 {
        println!("Optimization level: O{}", opt_level);
    }

    // SPIR-V: validate the emitted module with spirv-val (if present) and FAIL
    // the build on a non-zero exit. Absence of the tool is a graceful skip. This
    // makes `buildc kernel.bld --target spirv` an honest gate: what it emits is
    // valid dispatchable SPIR-V, checked by an external validator.
    if target == Target::SpirV {
        match validate_spirv_module(&output_path) {
            Ok(()) => {}
            Err(msg) => {
                eprintln!("spirv-val: FAILED");
                eprintln!("{}", msg);
                return Err(1);
            }
        }
    }

    // For LLVM target, try to compile the .ll file to a native executable
    if target == Target::LlvmIr {
        let exe_ext = if cfg!(windows) { "exe" } else { "" };
        let exe_path = if exe_ext.is_empty() {
            input.with_extension("")
        } else {
            input.with_extension(exe_ext)
        };

        // Try clang first
        let clang_ok = std::process::Command::new("clang")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        if clang_ok {
            let mut cmd = std::process::Command::new("clang");
            cmd.arg(&output_path);
            cmd.arg("-o");
            cmd.arg(&exe_path);
            if opt_level > 0 {
                cmd.arg(format!("-O{}", opt_level));
            }
            if debug {
                cmd.arg("-g");
            }
            if !cfg!(windows) {
                cmd.arg("-lm");
            }

            match cmd.output() {
                Ok(result) if result.status.success() => {
                    println!("Linked {} -> {}", output_path.display(), exe_path.display());
                }
                Ok(result) => {
                    let stderr = String::from_utf8_lossy(&result.stderr);
                    eprintln!("clang linking failed: {}", stderr.trim());
                    eprintln!(
                        "LLVM IR file is still available at: {}",
                        output_path.display()
                    );
                }
                Err(e) => {
                    eprintln!("Failed to invoke clang: {}", e);
                    eprintln!(
                        "LLVM IR file is still available at: {}",
                        output_path.display()
                    );
                }
            }
        } else {
            println!();
            println!("LLVM IR generated at {}", output_path.display());
            if cfg!(windows) {
                println!(
                    "To compile: clang {} -o {}",
                    output_path.display(),
                    exe_path.display()
                );
            } else {
                println!(
                    "To compile: clang {} -o {} -lm",
                    output_path.display(),
                    exe_path.display()
                );
            }
        }
    }

    // x86-64: try nasm → ld pipeline for native executable
    if target == Target::X86_64 {
        let obj_path = input.with_extension("o");
        let exe_path = input.with_extension(if cfg!(windows) { "exe" } else { "" });
        let nasm_ok = std::process::Command::new("nasm")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if nasm_ok {
            let fmt = if cfg!(windows) { "win64" } else { "elf64" };
            if let Ok(r) = std::process::Command::new("nasm")
                .args(["-f", fmt])
                .arg(&output_path)
                .arg("-o")
                .arg(&obj_path)
                .output()
            {
                if r.status.success() {
                    println!("Assembled -> {}", obj_path.display());
                    let lr = if cfg!(windows) {
                        std::process::Command::new("link.exe")
                            .args(["/entry:main", "/subsystem:console"])
                            .arg(&obj_path)
                            .arg(&format!("/out:{}", exe_path.display()))
                            .output()
                    } else {
                        std::process::Command::new("ld")
                            .arg(&obj_path)
                            .arg("-o")
                            .arg(&exe_path)
                            .arg("-lc")
                            .output()
                    };
                    if let Ok(r) = lr {
                        if r.status.success() {
                            println!("Linked -> {}", exe_path.display());
                        }
                    }
                }
            }
        } else {
            println!(
                "\nx86-64 assembly at {}. Install nasm to build native.",
                output_path.display()
            );
        }
    }

    // WASM: say how to run the module (no external runtime is needed).
    if target == Target::Wasm && !wants_wat {
        println!("Run: {}", "the module imports env.print_i64, env.print_u64, env.print_f64, env.print_bool and env.print_str(ptr, len), and exports memory, __alloc, __str_new and every function it defines; load it in a browser or Node with compiler/wasm/loader.js or WebAssembly.instantiate");
    }

    Ok(())
}

/// Watch shader files for changes and recompile automatically.
///
/// Usage:
///   buildc watch shaders/ --target=spirv
///   buildc watch shader.bld --target=spirv
fn cmd_watch(path: &PathBuf, target_str: &str) -> Result<(), i32> {
    use std::collections::HashMap;
    use std::time::{Duration, SystemTime};

    let target = parse_codegen_target(target_str).map_err(|err| {
        eprintln!("{}", err);
        1
    })?;
    let target_ext = match target {
        Target::SpirV => "spv",
        Target::C => "c",
        Target::LlvmIr => "ll",
        Target::Rust => "rs",
        _ => {
            eprintln!(
                "Watch target '{}' is not supported. Supported: spirv, c, llvm, rust",
                target_str
            );
            return Err(1);
        }
    };

    // Collect .bld files to watch
    let files_to_watch: Vec<PathBuf> = if path.is_dir() {
        std::fs::read_dir(path)
            .map_err(|e| {
                eprintln!("Failed to read directory '{}': {}", path.display(), e);
                1
            })?
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("bld") {
                    Some(p)
                } else {
                    None
                }
            })
            .collect()
    } else if path.extension().and_then(|e| e.to_str()) == Some("bld") {
        vec![path.clone()]
    } else {
        eprintln!("Expected a .bld file or directory");
        return Err(1);
    };

    if files_to_watch.is_empty() {
        eprintln!("No .bld files found in '{}'", path.display());
        return Err(1);
    }

    println!(
        "Watching {} file(s) for changes (target: {})...",
        files_to_watch.len(),
        target_str
    );
    for f in &files_to_watch {
        println!("  {}", f.display());
    }
    println!("Press Ctrl+C to stop.\n");

    // Track modification times
    let mut last_modified: HashMap<PathBuf, SystemTime> = HashMap::new();
    for f in &files_to_watch {
        if let Ok(meta) = std::fs::metadata(f) {
            if let Ok(modified) = meta.modified() {
                last_modified.insert(f.clone(), modified);
            }
        }
    }

    // Initial compilation
    for f in &files_to_watch {
        let output = f.with_extension(target_ext);
        match compile_single_file(f, &output) {
            Ok(()) => println!("[OK] {} -> {}", f.display(), output.display()),
            Err(msg) => eprintln!("[ERR] {}: {}", f.display(), msg),
        }
    }

    // Watch loop
    loop {
        std::thread::sleep(Duration::from_millis(500));

        for f in &files_to_watch {
            let modified = match std::fs::metadata(f) {
                Ok(meta) => meta.modified().ok(),
                Err(_) => continue,
            };

            if let Some(mod_time) = modified {
                let last = last_modified.get(f);
                if last.is_none() || last.unwrap() < &mod_time {
                    last_modified.insert(f.clone(), mod_time);

                    let output = f.with_extension(target_ext);
                    let start = std::time::Instant::now();
                    match compile_single_file(f, &output) {
                        Ok(()) => {
                            let elapsed = start.elapsed();
                            println!(
                                "[OK] {} -> {} ({:.1}ms)",
                                f.file_name().unwrap().to_string_lossy(),
                                output.file_name().unwrap().to_string_lossy(),
                                elapsed.as_secs_f64() * 1000.0
                            );

                            // Auto-validate SPIR-V if spirv-val is available:
                            // the same lookup as a single build, PATH first.
                            if target_ext == "spv" {
                                if let Some(val_path) = find_spirv_val() {
                                    match std::process::Command::new(&val_path)
                                        .arg("--target-env")
                                        .arg("vulkan1.0")
                                        .arg(&output)
                                        .output()
                                    {
                                        Ok(result) if result.status.success() => {
                                            println!("     spirv-val: PASSED (Vulkan 1.0)");
                                        }
                                        Ok(result) => {
                                            let stderr = String::from_utf8_lossy(&result.stderr);
                                            eprintln!(
                                                "     spirv-val: FAILED
     {}",
                                                stderr.trim()
                                            );
                                        }
                                        Err(e) => eprintln!(
                                            "     spirv-val: could not run {}: {}",
                                            val_path, e
                                        ),
                                    }
                                }
                            }
                        }
                        Err(msg) => eprintln!(
                            "[ERR] {}: {}",
                            f.file_name().unwrap().to_string_lossy(),
                            msg
                        ),
                    }
                }
            }
        }
    }
}

/// Compile a single .bld file to the given output path.
fn compile_single_file(input: &Path, output: &Path) -> Result<(), String> {
    let source = std::fs::read_to_string(input).map_err(|e| format!("read error: {}", e))?;

    // Resolve `// import <pkg>` and `use <pkg>;` directives
    let source = resolve_imports(&source, input)
        .map_err(|code| format!("import resolution failed (exit {})", code))?;

    let source_file = SourceFile::new(input.to_string_lossy(), source);

    let mut lexer = Lexer::new(&source_file);
    let tokens = lexer
        .tokenize()
        .map_err(|e| format!("lexer error: {}", e))?;

    let mut parser = Parser::new(&source_file, tokens);
    let ast = parser.parse().map_err(|e| format!("parse error: {}", e))?;

    if !parser.errors().is_empty() {
        return Err(format!("parse errors: {}", parser.errors().len()));
    }

    let mut ctx = TypeContext::new();
    let mut checker = TypeChecker::new(&mut ctx);
    checker.set_source_file(&source_file);
    checker.check_module(&ast);

    if checker.has_errors() {
        let errs: Vec<String> = checker.errors().iter().map(|e| format!("{}", e)).collect();
        return Err(format!("type errors:\n  {}", errs.join("\n  ")));
    }

    let target = output
        .extension()
        .and_then(|e| e.to_str())
        .and_then(target_from_extension)
        .unwrap_or(Target::C);

    let mut codegen = CodeGenerator::with_source(&ctx, target, source_file.source().into());
    let generated = codegen
        .generate(&ast)
        .map_err(|e| format!("codegen error: {}", e))?;
    if !codegen.linear_errors().is_empty() {
        let errs: Vec<String> = codegen
            .linear_errors()
            .iter()
            .map(|e| format!("{}", e))
            .collect();
        return Err(format!("linear type errors:\n  {}", errs.join("\n  ")));
    }

    std::fs::write(output, &generated.data).map_err(|e| format!("write error: {}", e))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The corpus capability gate must be LIVE: the derivation runs the real
    /// type checker over program source, so a program whose capability surface
    /// changes changes the derived set. Without this, the gate is an
    /// author-supplied stamp that verify merely string-compares, i.e. a
    /// verifier that cannot fail.
    #[test]
    fn corpus_capability_derivation_observes_source_not_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "buildlang_capability_derivation_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("programs")).expect("create mini corpus");

        // One Console program and one program that ALSO touches the Clock
        // capability: the derived union must include both, regardless of what
        // any manifest surface strings claim.
        std::fs::write(
            dir.join("programs/console.bld"),
            "fn main() ~ Console {\n    println(\"{}\", 1);\n}\n",
        )
        .expect("write console program");
        std::fs::write(
            dir.join("programs/clock.bld"),
            "fn main() ~ Console + Clock {\n    let t = clock_ms();\n    println(\"{}\", t);\n}\n",
        )
        .expect("write clock program");

        let manifest = SemanticCorpusManifest {
            schema: "test".to_string(),
            programs: vec![
                SemanticCorpusProgram {
                    id: "console".to_string(),
                    path: "programs/console.bld".to_string(),
                    surfaces: vec!["stdout".to_string()],
                    expected_stdout: "1\n".to_string(),
                },
                SemanticCorpusProgram {
                    id: "clock".to_string(),
                    path: "programs/clock.bld".to_string(),
                    surfaces: vec!["stdout".to_string()],
                    expected_stdout: String::new(),
                },
            ],
        };

        let derived =
            derive_corpus_capabilities(&dir, &manifest).expect("derivation over checking programs");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            derived.observed.contains(&"Console".to_string()),
            "derived observed capabilities must include Console: {:?}",
            derived.observed
        );
        assert!(
            derived.observed.contains(&"Clock".to_string()),
            "derived observed capabilities must include Clock (proving the \
             derivation reads SOURCE, not manifest surfaces): {:?}",
            derived.observed
        );
        assert!(
            derived.declared.contains(&"Clock".to_string()),
            "derived declared effects must include Clock: {:?}",
            derived.declared
        );
    }

    #[test]
    fn duplicate_json_keys_are_rejected_at_any_depth() {
        // Top-level duplicate.
        assert!(
            assert_no_duplicate_json_keys(r#"{"a": 1, "a": 2}"#).is_err(),
            "top-level duplicate key must be rejected"
        );
        // Nested duplicate (the seal-forgery shape: two verdict keys where the
        // hasher sees one and a permissive reader the other).
        assert!(
            assert_no_duplicate_json_keys(
                r#"{"receipt": {"receipt_status": "PASS", "receipt_status": "FAIL_UNEXPECTED"}}"#
            )
            .is_err(),
            "nested duplicate key must be rejected"
        );
        // Duplicate inside an array element.
        assert!(
            assert_no_duplicate_json_keys(r#"[{"k": 1}, {"x": 1, "x": 2}]"#).is_err(),
            "duplicate key inside an array element must be rejected"
        );
        // Clean documents pass, including repeated keys in DIFFERENT objects.
        assert!(assert_no_duplicate_json_keys(r#"{"a": {"k": 1}, "b": {"k": 2}}"#).is_ok());
        assert!(assert_no_duplicate_json_keys(r#"[1, "x", null, true, 2.5]"#).is_ok());
    }

    #[test]
    fn nonfinite_json_literals_are_rejected_by_the_parser() {
        // serde_json's parser treats bare NaN/Infinity as invalid JSON; this
        // pins that assumption (the strict loader relies on it).
        assert!(serde_json::from_str::<serde_json::Value>(r#"{"v": NaN}"#).is_err());
        assert!(serde_json::from_str::<serde_json::Value>(r#"{"v": Infinity}"#).is_err());
        assert!(serde_json::from_str::<serde_json::Value>(r#"{"v": -Infinity}"#).is_err());
    }

    #[test]
    fn parses_rust_codegen_target_aliases() {
        assert_eq!(parse_codegen_target("rust"), Ok(Target::Rust));
        assert_eq!(parse_codegen_target("rs"), Ok(Target::Rust));
    }

    #[test]
    fn infers_rust_target_from_rs_extension() {
        assert_eq!(target_from_extension("rs"), Some(Target::Rust));
    }

    #[test]
    fn c_link_libraries_cover_host_runtime_dependencies() {
        assert_eq!(c_link_libraries("windows", false), &["-lws2_32"]);
        assert_eq!(c_link_libraries("windows", true), &["ws2_32.lib"]);
        assert_eq!(c_link_libraries("linux", false), &["-lm", "-pthread"]);
        assert_eq!(c_link_libraries("macos", true), &[] as &[&str]);
    }

    #[test]
    fn release_c_builds_vectorize_without_changing_floating_point() {
        assert_eq!(
            c_vector_flags_for("gcc", "linux"),
            &["-ftree-vectorize", "-fvect-cost-model=dynamic"]
        );
        assert_eq!(c_vector_flags_for("clang", "linux"), &["-ftree-vectorize"]);
        assert_eq!(c_vector_flags_for("cc", "macos"), &["-ftree-vectorize"]);
        // DETMATH stays: no contraction, no fast maths, so vectorising reorders nothing.
        assert_eq!(c_fp_flags(false), &["-ffp-contract=off", "-fno-fast-math"]);
    }

    #[test]
    fn user_link_flags_format_per_toolchain() {
        // gcc / clang / cc style.
        assert_eq!(
            user_link_flags(&["sqlite3".to_string(), "z".to_string()], false),
            vec!["-lsqlite3".to_string(), "-lz".to_string()]
        );
        // MSVC style.
        assert_eq!(
            user_link_flags(&["sqlite3".to_string()], true),
            vec!["sqlite3.lib".to_string()]
        );
        // No libraries declared -> no extra flags.
        assert!(user_link_flags(&[], false).is_empty());
    }

    #[test]
    fn source_digest_hex_returns_known_sha256() {
        assert_eq!(
            source_digest_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn language_version_string_matches_public_tuple() {
        assert_eq!(language_version_string(), "1.0.0");
    }

    #[test]
    fn doctor_substrate_rows_report_missing_when_root_is_absent() {
        assert_eq!(
            substrate_evidence_rows(None),
            vec![
                "  receipt   missing  run buildc corpus verify from a repository checkout"
                    .to_string()
            ]
        );
    }

    #[test]
    fn doctor_substrate_rows_report_invalid_when_receipt_is_malformed() {
        let root = std::env::temp_dir().join(format!(
            "buildlang_doctor_substrate_invalid_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("receipts")).expect("create substrate fixture");
        std::fs::write(
            root.join("manifest.json"),
            r#"{
  "schema": "buildlang-semantic-corpus/v1",
  "programs": []
}
"#,
        )
        .expect("write malformed-doctor manifest");
        std::fs::write(
            root.join("receipts")
                .join("substrate-semantic-corpus-2026-06-18.json"),
            r#"{
  "schema": "buildlang-substrate-receipt/v9"
}
"#,
        )
        .expect("write malformed-doctor substrate receipt");

        assert_eq!(
            substrate_evidence_rows(Some(&root)),
            vec!["  receipt   invalid  run buildc corpus verify for details".to_string()]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn substrate_path_lexical_windows_rejection_is_host_independent() {
        assert!(is_lexically_invalid_substrate_relative_path(
            "\\receipts\\mir-representation-2026-06-18.json"
        ));
        assert!(is_lexically_invalid_substrate_relative_path(
            "\\\\server\\share\\outside.json"
        ));
        assert!(is_lexically_invalid_substrate_relative_path(
            "\\\\?\\C:\\outside.json"
        ));
        assert!(is_lexically_invalid_substrate_relative_path(
            "C:\\outside.json"
        ));
        assert!(is_lexically_invalid_substrate_relative_path(
            "C:outside.json"
        ));
        assert!(!is_lexically_invalid_substrate_relative_path(
            "receipts/mir-representation-2026-06-18.json"
        ));
    }

    #[test]
    fn check_policy_evaluation_sorts_and_deduplicates_violations() {
        let policy = LoadedCheckPolicy {
            source: "policy.json".to_string(),
            source_digest: CheckReceiptSourceDigest {
                algorithm: "sha256",
                hex: source_digest_hex(b"policy"),
            },
            builtin_profile: None,
            builtin_profile_digest: None,
            profile: CheckPolicyProfile {
                schema: "buildlang-check-policy/v1".to_string(),
                allowed_effects: vec!["Console".to_string()],
                denied_effects: vec!["Network".to_string()],
                direct_effect_allowlist: BTreeMap::new(),
                direct_capability_source_allowlist: BTreeMap::new(),
                propagated_effect_allowlist: BTreeMap::new(),
                propagated_effect_source_allowlist: BTreeMap::new(),
                require_source_digest: true,
                require_input_graph_digest: false,
                require_effect_allowlist: false,
                require_provenance_allowlists: false,
                require_source_allowlists: false,
                require_allowlist_coverage: false,
            },
        };
        let outcome = CheckOutcome {
            source: "source.bld".to_string(),
            compiler_version: buildlang::VERSION,
            language_version: language_version_string(),
            source_digest: CheckReceiptSourceDigest {
                algorithm: "sha256",
                hex: source_digest_hex(b"source"),
            },
            input_graph_digest: input_graph_digest(&[]),
            input_digests: Vec::new(),
            items: 1,
            tokens: 1,
            parse_errors: Vec::new(),
            type_errors: Vec::new(),
            type_error_locations: Vec::new(),
            type_error_files: Vec::new(),
            diagnostics: Vec::new(),
            function_summaries: vec![
                FunctionEffectSummary {
                    function: "b".to_string(),
                    declared_effects: vec!["Network".to_string(), "Network".to_string()],
                    observed_capabilities: BTreeMap::new(),
                    propagated_effects: BTreeMap::new(),
                },
                FunctionEffectSummary {
                    function: "a".to_string(),
                    declared_effects: vec!["FileSystem".to_string()],
                    observed_capabilities: BTreeMap::new(),
                    propagated_effects: BTreeMap::new(),
                },
            ],
            measured_constants: Vec::new(),
            mir_module: None,
        };

        let decision = evaluate_check_policy(&policy, &outcome);
        assert_eq!(decision.schema, "buildlang-check-policy/v1");
        assert_eq!(decision.source, "policy.json");
        assert_eq!(decision.source_digest.algorithm, "sha256");
        assert_eq!(check_policy_status(&decision), "failed");
        let keys = decision
            .violations
            .iter()
            .map(|violation| {
                (
                    violation.function.as_str(),
                    violation.effect.as_str(),
                    violation.surface,
                    violation.kind,
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(
            keys,
            vec![
                ("a", "FileSystem", "declared_effects", "DisallowedEffect"),
                ("b", "Network", "declared_effects", "DeniedEffect"),
            ]
        );
    }

    #[test]
    fn check_policy_requires_valid_input_graph_digest() {
        let policy = LoadedCheckPolicy {
            source: "policy.json".to_string(),
            source_digest: CheckReceiptSourceDigest {
                algorithm: "sha256",
                hex: source_digest_hex(b"policy"),
            },
            builtin_profile: None,
            builtin_profile_digest: None,
            profile: CheckPolicyProfile {
                schema: "buildlang-check-policy/v1".to_string(),
                allowed_effects: Vec::new(),
                denied_effects: Vec::new(),
                direct_effect_allowlist: BTreeMap::new(),
                direct_capability_source_allowlist: BTreeMap::new(),
                propagated_effect_allowlist: BTreeMap::new(),
                propagated_effect_source_allowlist: BTreeMap::new(),
                require_source_digest: false,
                require_input_graph_digest: true,
                require_effect_allowlist: false,
                require_provenance_allowlists: false,
                require_source_allowlists: false,
                require_allowlist_coverage: false,
            },
        };
        let outcome = CheckOutcome {
            source: "source.bld".to_string(),
            compiler_version: buildlang::VERSION,
            language_version: language_version_string(),
            source_digest: CheckReceiptSourceDigest {
                algorithm: "sha256",
                hex: source_digest_hex(b"source"),
            },
            input_graph_digest: CheckReceiptSourceDigest {
                algorithm: "sha1",
                hex: "abc".to_string(),
            },
            input_digests: Vec::new(),
            items: 1,
            tokens: 1,
            parse_errors: Vec::new(),
            type_errors: Vec::new(),
            type_error_locations: Vec::new(),
            type_error_files: Vec::new(),
            diagnostics: Vec::new(),
            function_summaries: Vec::new(),
            measured_constants: Vec::new(),
            mir_module: None,
        };

        let decision = evaluate_check_policy(&policy, &outcome);
        assert_eq!(check_policy_status(&decision), "failed");
        assert_eq!(decision.violations.len(), 1);
        assert_eq!(decision.violations[0].kind, "MissingInputGraphDigest");
        assert_eq!(decision.violations[0].surface, "input_graph_digest");
    }

    #[test]
    fn check_policy_loads_profile_and_digest() {
        let path = std::env::temp_dir().join(format!(
            "buildlang_check_policy_load_{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{
              "schema": "buildlang-check-policy/v1",
              "allowed_effects": ["Console"],
              "unknown_future_field": true
            }"#,
        )
        .expect("write policy load fixture");

        let loaded = load_check_policy(&path).expect("policy should load");
        let _ = std::fs::remove_file(&path);

        assert_eq!(loaded.profile.schema, "buildlang-check-policy/v1");
        assert_eq!(loaded.profile.allowed_effects, vec!["Console"]);
        assert!(loaded.profile.direct_effect_allowlist.is_empty());
        assert!(loaded.profile.direct_capability_source_allowlist.is_empty());
        assert!(loaded.profile.propagated_effect_allowlist.is_empty());
        assert!(loaded.profile.propagated_effect_source_allowlist.is_empty());
        assert!(!loaded.profile.require_input_graph_digest);
        assert!(!loaded.profile.require_effect_allowlist);
        assert!(!loaded.profile.require_provenance_allowlists);
        assert!(!loaded.profile.require_source_allowlists);
        assert!(!loaded.profile.require_allowlist_coverage);
        assert_eq!(loaded.source_digest.algorithm, "sha256");
        assert_eq!(loaded.source_digest.hex.len(), 64);
    }

    #[test]
    fn run_temp_build_dirs_are_unique_for_same_source() {
        let source = PathBuf::from("semantic-corpus/programs/scalar_branch.bld");

        let first = run_temp_build_dir(&source);
        let second = run_temp_build_dir(&source);

        assert_ne!(first, second);
        assert!(first
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .starts_with("buildlang_run_scalar_branch_"));
    }

    #[test]
    fn run_temp_build_dirs_sanitize_source_stems() {
        let source = PathBuf::from("semantic-corpus/programs/weird file!.bld");
        let dir = run_temp_build_dir(&source);
        let name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();

        assert!(name.starts_with("buildlang_run_weird_file__"));
        assert!(!name.contains(' '));
        assert!(!name.contains('!'));
    }

    // docs/art/backend-maturity.svg draws one row per --target flag. That is a
    // claim about this compiler and about the substrate receipt, not about the
    // picture, so nothing under tools/ can settle it. The four tests below
    // drive the drawn rows against the array doctor prints, against the flag
    // parser, against the README table, and against the receipt.

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("compiler manifest should have a repository parent")
            .to_path_buf()
    }

    fn read_repo_json(relative: &str) -> serde_json::Value {
        let path = repo_root().join(relative);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("{} is JSON: {err}", path.display()))
    }

    fn backend_card() -> serde_json::Value {
        read_repo_json("docs/art/buildlang.art.json")["cards"]
            .as_array()
            .expect("the art spec carries cards")
            .iter()
            .find(|card| card["file"] == "backend-maturity.svg")
            .expect("the backend card is in the art spec")
            .clone()
    }

    fn drawn_rows() -> Vec<(String, String)> {
        backend_card()["fields"]
            .as_array()
            .expect("the card draws fields")
            .iter()
            .map(|field| {
                (
                    field["key"].as_str().expect("a row key").to_string(),
                    field["value"].as_str().expect("a row value").to_string(),
                )
            })
            .collect()
    }

    /// Every backend, by way of a match with no wildcard arm: adding a Target
    /// stops this file compiling until the flag it answers to is written down.
    fn flag_for(target: Target) -> &'static str {
        match target {
            Target::C => "c",
            Target::Hlsl => "hlsl",
            Target::Glsl => "glsl",
            Target::Rust => "rust",
            Target::LlvmIr => "llvm",
            Target::Wasm => "wasm",
            Target::SpirV => "spirv",
            Target::X86_64 => "x86-64",
            // Not on the card yet; the card and its SVG are redrawn separately.
            Target::X86_64Pe | Target::X86_64Elf => "x86_64-native",
            Target::Arm64 => "arm64",
            Target::Riscv64 => "riscv64",
            Target::Msl => "msl",
            Target::Wgsl => "wgsl",
            Target::Verilog => "verilog",
        }
    }

    #[test]
    fn the_card_draws_the_table_doctor_prints() {
        let printed: Vec<(String, String)> = BACKEND_MATURITY
            .iter()
            .map(|(flag, rank, _)| (flag.to_string(), rank.to_uppercase()))
            .collect();

        assert_eq!(
            drawn_rows(),
            printed,
            "the card and buildc doctor disagree about the backends"
        );
    }

    #[test]
    fn every_flag_the_card_draws_reaches_a_backend_of_its_own() {
        // flag_for covers every variant and nothing else, so nine drawn flags
        // resolving to nine distinct targets is every backend, once each.
        let mut reached: Vec<Target> = Vec::new();
        for (flag, _) in drawn_rows().iter().map(|(f, v)| (f.clone(), v)) {
            let target = parse_codegen_target(&flag)
                .unwrap_or_else(|err| panic!("the card draws {flag}, which does not parse: {err}"));
            assert_eq!(
                flag_for(target),
                flag,
                "{flag} parses to a backend the card names differently"
            );
            assert!(
                !reached.contains(&target),
                "{flag} is a second name for a backend already drawn"
            );
            reached.push(target);
        }
        assert_eq!(reached.len(), 9, "a backend is drawn twice or not at all");
    }

    #[test]
    fn the_readme_backends_table_offers_the_same_flags() {
        // Line by line, because a Windows checkout arrives with CRLF unless a
        // file is pinned, and the README is prose that should stay unpinned.
        // str::lines drops the carriage return, so this reads what the section
        // says rather than how it happens to be stored.
        let readme =
            std::fs::read_to_string(repo_root().join("README.md")).expect("read the README");
        let mut lines = readme.lines();
        assert!(
            lines.any(|line| line == "## Backends"),
            "the README has a Backends section"
        );
        let section: Vec<&str> = lines.take_while(|line| !line.starts_with("## ")).collect();
        assert!(!section.is_empty(), "the Backends section says nothing");

        for (flag, _, _) in BACKEND_MATURITY {
            let offered = format!("`--target {flag}`");
            assert!(
                section.iter().any(|line| line.contains(&offered)),
                "the README Backends table never offers --target {flag}"
            );
        }
    }

    #[test]
    fn the_substrate_receipt_backs_the_row_the_card_accents() {
        let card = backend_card();
        let marked: Vec<&str> = card["fields"]
            .as_array()
            .expect("the card draws fields")
            .iter()
            .filter(|field| field["tone"].as_str().unwrap_or("none") != "none")
            .map(|field| field["key"].as_str().expect("a row key"))
            .collect();
        assert_eq!(marked, ["c"], "the accent should sit on the primary path");

        let primary: Vec<&str> = BACKEND_MATURITY
            .iter()
            .filter(|(_, rank, _)| *rank == "primary")
            .map(|(flag, _, _)| *flag)
            .collect();
        assert_eq!(primary, ["c"], "doctor ranks more than one backend primary");

        let receipt =
            read_repo_json("semantic-corpus/receipts/substrate-semantic-corpus-2026-06-18.json");
        let surface = receipt["execution_surface"]
            .as_object()
            .expect("the substrate receipt carries an execution surface");

        // The footnote says three of the nine reach the receipt at all, and
        // says what each of the three is recorded as.
        let mut covered: Vec<&str> = surface.keys().map(String::as_str).collect();
        covered.sort_unstable();
        assert_eq!(covered, ["c", "rust", "spirv"]);
        assert_eq!(surface["c"]["maturity"], "production-anchor");
        assert!(
            surface["rust"]["receipt"].is_string(),
            "rust should carry the execution receipt the footnote cites"
        );
        assert_eq!(surface["spirv"]["status"], "unverified");
    }

    #[test]
    fn windows_gcc_native_cpu_uses_unaligned_vector_moves() {
        assert_eq!(
            c_native_cpu_flags_for("gcc", "windows"),
            &["-march=native", "-Wa,-muse-unaligned-vector-move"]
        );
        assert_eq!(
            c_native_cpu_flags_for("clang", "windows"),
            &["-march=native"]
        );
        assert_eq!(c_native_cpu_flags_for("gcc", "linux"), &["-march=native"]);
        assert_eq!(c_native_cpu_flags_for("clang", "macos"), &["-mcpu=native"]);
    }

    #[test]
    fn o3_native_cpu_enables_lto_and_gcc_ipa_pta() {
        assert_eq!(
            c_o3_extra_flags_for("gcc", "linux", false),
            vec!["-fomit-frame-pointer", "-funroll-loops", "-fno-math-errno"]
        );
        assert_eq!(
            c_o3_extra_flags_for("gcc", "windows", true),
            vec![
                "-fomit-frame-pointer",
                "-funroll-loops",
                "-fno-math-errno",
                "-march=native",
                "-Wa,-muse-unaligned-vector-move",
                "-flto",
                "-fipa-pta",
            ]
        );
        assert_eq!(
            c_o3_extra_flags_for("clang", "macos", true),
            vec![
                "-fomit-frame-pointer",
                "-funroll-loops",
                "-fno-math-errno",
                "-mcpu=native",
                "-flto"
            ]
        );
    }
}

/// Print a code-generation failure with its location and fix hint.
fn report_codegen_error(err: &buildlang::codegen::backend::CodegenError, source_file: &SourceFile) {
    let te = codegen_error_as_type_error(err, source_file);
    if te.span.end.0 == 0 {
        eprintln!("error: {}", te);
    } else {
        let line = source_file.lookup_line(te.span.start);
        let line_start = source_file.line_start(line).unwrap_or(te.span.start);
        let col = te.span.start.0.saturating_sub(line_start.0) as usize;
        eprintln!(
            "error[{}:{}:{}]: {}",
            source_file.name(),
            line + 1,
            col + 1,
            te
        );
    }
}
