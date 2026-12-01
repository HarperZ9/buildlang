//! Wave 164E integration tests for the Pillar 5 compile-time integer UB and
//! arithmetic soundness MIR verifier (`buildc check --no-ub-arith --arith-manifest-json`).

use buildlang::codegen::{
    compute_arith_manifest_sha256, ArithManifest, ArithViolationKind, ARITH_MANIFEST_SCHEMA,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn buildc() -> Command {
    Command::new(env!("CARGO_BIN_EXE_buildc"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("compiler/ parent is repo root")
        .to_path_buf()
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "buildlang_wave164e_arith_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn write_bld(dir: &Path, name: &str, src: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, src).expect("write .bld fixture");
    p
}

fn diag(out: &Output) -> String {
    format!(
        "status: {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn guarded_crypto_and_os_kernels_pass_no_ub_arith_cleanly() {
    let dir = temp_dir("guarded_crypto");
    let src = r#"
fn safe_div(a: i64, d: i64) -> i64 {
    if d != 0 {
        a / d
    } else {
        0
    }
}

fn safe_rotr32(v: u64, n: u64) -> u64 {
    ((v >> n) | (v << (32_u64 - n))) & 0xFFFFFFFF_u64
}

fn safe_extract_byte(word: u64, shift: u64) -> u8 {
    let s: u64 = shift & 56_u64;
    let shifted: u64 = word >> s;
    let masked: u64 = shifted & 0xFF_u64;
    masked as u8
}

fn main() -> i32 {
    let q: i64 = safe_div(100, 7);
    let r: u64 = safe_rotr32(0x12345678_u64, 7_u64) ^ safe_rotr32(0x9abcdef0_u64, 18_u64);
    let b: u8 = safe_extract_byte(r, 16_u64);
    if q > 0 && b >= 0_u8 { 0 } else { 1 }
}
"#;
    let p = write_bld(&dir, "guarded_crypto.bld", src);
    let out = buildc()
        .args([
            "check",
            p.to_str().unwrap(),
            "--no-ub-arith",
            "--arith-manifest-json",
        ])
        .output()
        .expect("run buildc check --no-ub-arith");
    assert!(
        out.status.success(),
        "guarded crypto/OS kernel MUST pass --no-ub-arith:\n{}",
        diag(&out)
    );
    let manifest: ArithManifest =
        serde_json::from_slice(&out.stdout).expect("parse arith manifest JSON");
    assert_eq!(manifest.schema, ARITH_MANIFEST_SCHEMA);
    assert!(manifest.passed);
    assert!(manifest.arith_ub_free);
    assert_eq!(manifest.violation_count, 0);
    assert_eq!(manifest.function_count, manifest.clean_function_count);
    assert_eq!(
        compute_arith_manifest_sha256(&manifest).unwrap(),
        manifest.manifest_sha256
    );
}

#[test]
fn three_planted_ub_arithmetic_traps_fail_closed_with_exact_traces() {
    let dir = temp_dir("ub_traps");

    // 1. Unchecked division by potentially-zero denominator (`DivisorMayBeZero`).
    let div_src = r#"
fn bad_div(a: i64, d: i64) -> i64 {
    a / d
}

fn main() -> i32 {
    let mut denom: i64 = 0;
    denom = denom + 0;
    let r: i64 = bad_div(42, denom);
    if r > 0 { 0 } else { 1 }
}
"#;
    let p1 = write_bld(&dir, "trap_div_zero.bld", div_src);
    let o1 = buildc()
        .args([
            "check",
            p1.to_str().unwrap(),
            "--no-ub-arith",
            "--arith-manifest-json",
        ])
        .output()
        .expect("run --no-ub-arith on div-by-zero trap");
    assert!(
        !o1.status.success(),
        "div-by-zero trap MUST fail closed:\n{}",
        diag(&o1)
    );
    let m1: ArithManifest = serde_json::from_slice(&o1.stdout).unwrap();
    assert!(!m1.passed && !m1.arith_ub_free);
    let v1 = m1
        .violations
        .iter()
        .find(|v| v.function == "main" && v.kind == ArithViolationKind::DivisorMayBeZero)
        .expect("main must report divisor_may_be_zero");
    assert_eq!(v1.call_chain[0], "main");
    assert_eq!(v1.call_chain[1], "bad_div");

    // 2. Out-of-bounds shift amount (`ShiftOutOfBounds`: x << 64 on u64).
    let shift_src = r#"
fn bad_shift(x: u64) -> u64 {
    x << 64_u64
}

fn main() -> i32 {
    let r: u64 = bad_shift(1_u64);
    if r > 0_u64 { 0 } else { 1 }
}
"#;
    let p2 = write_bld(&dir, "trap_shift_oob.bld", shift_src);
    let o2 = buildc()
        .args([
            "check",
            p2.to_str().unwrap(),
            "--no-ub-arith",
            "--arith-manifest-json",
        ])
        .output()
        .expect("run --no-ub-arith on shift OOB trap");
    assert!(
        !o2.status.success(),
        "shift OOB trap MUST fail closed:\n{}",
        diag(&o2)
    );
    let m2: ArithManifest = serde_json::from_slice(&o2.stdout).unwrap();
    assert!(!m2.passed && !m2.arith_ub_free);
    let v2 = m2
        .violations
        .iter()
        .find(|v| v.function == "main" && v.kind == ArithViolationKind::ShiftOutOfBounds)
        .expect("main must report shift_out_of_bounds");
    assert_eq!(v2.call_chain[0], "main");
    assert_eq!(v2.call_chain[1], "bad_shift");

    // 3. Unguarded narrowing cast (`UncheckedArithOverflow`: i64 -> u8 without mask).
    let narrow_src = r#"
fn bad_narrow(big: i64) -> u8 {
    big as u8
}

fn main() -> i32 {
    let x: i64 = 50000;
    let b: u8 = bad_narrow(x);
    if b > 0_u8 { 0 } else { 1 }
}
"#;
    let p3 = write_bld(&dir, "trap_narrow_overflow.bld", narrow_src);
    let o3 = buildc()
        .args([
            "check",
            p3.to_str().unwrap(),
            "--no-ub-arith",
            "--arith-manifest-json",
        ])
        .output()
        .expect("run --no-ub-arith on narrowing overflow trap");
    assert!(
        !o3.status.success(),
        "unguarded narrowing cast MUST fail closed:\n{}",
        diag(&o3)
    );
    let m3: ArithManifest = serde_json::from_slice(&o3.stdout).unwrap();
    assert!(!m3.passed && !m3.arith_ub_free);
    let v3 = m3
        .violations
        .iter()
        .find(|v| v.function == "main" && v.kind == ArithViolationKind::UncheckedArithOverflow)
        .expect("main must report unchecked_arith_overflow");
    assert_eq!(v3.call_chain[0], "main");
    assert_eq!(v3.call_chain[1], "bad_narrow");
}

#[test]
fn arith_manifest_json_is_deterministic_across_three_runs() {
    let dir = temp_dir("arith_det");
    let src = r#"
fn safe_mix(a: u64, b: u64) -> u64 {
    ((a ^ b) >> 3_u64) + (b & 255_u64)
}

fn main() -> i32 {
    if safe_mix(11_u64, 22_u64) > 0_u64 { 0 } else { 1 }
}
"#;
    let p = write_bld(&dir, "arith_det.bld", src);
    let run_once = || {
        let out = buildc()
            .args([
                "check",
                p.to_str().unwrap(),
                "--no-ub-arith",
                "--arith-manifest-json",
            ])
            .output()
            .expect("run buildc check");
        assert!(out.status.success(), "{}", diag(&out));
        out.stdout
    };

    let b1 = run_once();
    let b2 = run_once();
    let b3 = run_once();
    assert_eq!(b1, b2, "run 1 and run 2 JSON must be byte-identical");
    assert_eq!(b2, b3, "run 2 and run 3 JSON must be byte-identical");

    let m: ArithManifest = serde_json::from_slice(&b1).unwrap();
    assert_eq!(
        compute_arith_manifest_sha256(&m).unwrap(),
        m.manifest_sha256
    );
    assert!(m.passed && m.arith_ub_free);
}

#[test]
fn live_sweep_over_universe_buildos_core_audits_all_five_modules() {
    let buildos_dir = repo_root().join("universe").join("buildos-core");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&buildos_dir)
        .expect("read universe/buildos-core")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("bld"))
        .collect();
    files.sort();
    assert!(files.len() >= 5, "expected >= 5 buildos-core modules");

    let mut total_fns = 0usize;
    let mut clean_fns = 0usize;
    let mut clean_modules = 0usize;
    for file in &files {
        let out = buildc()
            .args(["check", file.to_str().unwrap(), "--arith-manifest-json"])
            .output()
            .expect("run buildc check --arith-manifest-json on buildos-core module");
        assert!(
            out.status.success(),
            "buildos-core module `{}` failed typecheck/lowering:\n{}",
            file.display(),
            diag(&out)
        );
        let manifest: ArithManifest = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "invalid arith manifest JSON for `{}`: {e}\n{}",
                file.display(),
                diag(&out)
            )
        });
        assert_eq!(manifest.schema, ARITH_MANIFEST_SCHEMA);
        assert_eq!(
            compute_arith_manifest_sha256(&manifest).unwrap(),
            manifest.manifest_sha256
        );
        if manifest.passed {
            clean_modules += 1;
            let strict = buildc()
                .args(["check", file.to_str().unwrap(), "--no-ub-arith"])
                .output()
                .expect("run strict --no-ub-arith");
            assert!(strict.status.success(), "{}", diag(&strict));
        }
        total_fns += manifest.function_count;
        clean_fns += manifest.clean_function_count;
        println!(
            "BUILDOS_ARITH_AUDIT: file={} funcs={} clean_fns={} viols={} ub_free={} sha256={}",
            file.file_name().unwrap().to_string_lossy(),
            manifest.function_count,
            manifest.clean_function_count,
            manifest.violation_count,
            manifest.arith_ub_free,
            &manifest.manifest_sha256[..16]
        );
    }
    println!(
        "BUILDOS_ARITH_SWEEP_TOTAL: files={} clean_modules={}/{} total_fns={} clean_fns={}",
        files.len(),
        clean_modules,
        files.len(),
        total_fns,
        clean_fns
    );
    assert!(
        clean_modules >= 4,
        "expected at least 4/5 buildos-core modules 100% UB-free"
    );
    assert!(clean_fns >= 60);
}
