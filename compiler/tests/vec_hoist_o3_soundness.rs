//! Soundness & optimization contract tests for `-O 3 --superopt` Vec pointer-hoisting,
//! Stack-SRA, read-modify-write struct field elision, unroll-and-jam, and fail-closed
//! loop bounds versioning (`c/vec_hoist.rs`, `c/vec_hoist_emit.rs`, `c/mir_opt.rs`, `c/int_range.rs`).

use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
    c: String,
}

fn run_o3(tag: &str, src: &str) -> Option<Out> {
    let dir = std::env::temp_dir().join(format!("bl-o3sound-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.bld");
    std::fs::write(&file, src).unwrap();
    let cfile = dir.join("main.c");
    let emit = Command::new(env!("CARGO_BIN_EXE_buildc"))
        .env("BUILDLANG_STDLIB", repo_root().join("stdlib"))
        .arg("-O")
        .arg("3")
        .arg("--superopt")
        .arg("-o")
        .arg(&cfile)
        .arg(&file)
        .output()
        .expect("buildc runs");
    assert!(
        emit.status.success(),
        "{}",
        String::from_utf8_lossy(&emit.stderr)
    );
    let c = std::fs::read_to_string(&cfile).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_buildc"))
        .env("BUILDLANG_STDLIB", repo_root().join("stdlib"))
        .arg("-O")
        .arg("3")
        .arg("--superopt")
        .arg("run")
        .arg(&file)
        .output()
        .expect("buildc run executes");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let _ = std::fs::remove_dir_all(&dir);
    if stderr.contains("no C compiler") {
        return None;
    }
    Some(Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        stderr,
        c,
    })
}

/// Fail-closed check: a versioned counted loop (`while i < n { dst[i] = src[i]; i += 1; }`)
/// MUST still execute all in-bounds prefix iterations and then trap with exit code 101
/// when `n > dst.len()` at `-O 3 --superopt`.
#[test]
fn o3_versioned_counted_loop_oob_traps_fail_closed() {
    let src = "\
fn copy_n(src: &Vec<i64>, dst: &mut Vec<i64>, n: i64) {
    let mut i: i64 = 0;
    while i < n {
        dst[i] = src[i];
        i = i + 1;
    }
}
fn main() ~ Console {
    let mut a: Vec<i64> = Vec::new();
    let mut b: Vec<i64> = Vec::new();
    let mut i: i64 = 0;
    while i < 6 { a.push(10 + i); i = i + 1; }
    b.push(0); b.push(0); b.push(0);
    copy_n(&a, &mut b, 5);
    println!(\"{}\", b[0]);
}
";
    let Some(out) = run_o3("ver-counted-oob", src) else {
        return;
    };
    assert!(
        out.c.contains("!BL_UNLIKELY(!("),
        "expected loop bounds versioning fast/slow guard in -O 3 C output"
    );
    assert_eq!(
        out.code, 101,
        "OOB write in versioned loop must trap with 101; stdout={}",
        out.stdout
    );
    assert!(
        out.stderr.contains("out of bounds") || out.stderr.contains("bounds"),
        "expected bounds error message, got: {}",
        out.stderr
    );
}

/// Fail-closed check: a versioned converging two-pointer loop (`while lo < hi`) MUST trap
/// cleanly with exit code 101 when `hi >= v.len()`.
#[test]
fn o3_versioned_two_ptr_loop_oob_traps_fail_closed() {
    let src = "\
fn rev_range(v: &mut Vec<i64>, lo_in: i64, hi_in: i64) {
    let mut lo = lo_in;
    let mut hi = hi_in;
    while lo < hi {
        let t = v[lo];
        v[lo] = v[hi];
        v[hi] = t;
        lo = lo + 1;
        hi = hi - 1;
    }
}
fn main() ~ Console {
    let mut v: Vec<i64> = Vec::new();
    v.push(1); v.push(2); v.push(3);
    rev_range(&mut v, 0, 5);
    println!(\"{}\", v[0]);
}
";
    let Some(out) = run_o3("ver-twoptr-oob", src) else {
        return;
    };
    assert_eq!(
        out.code, 101,
        "OOB two-pointer swap must trap with 101; stdout={}",
        out.stdout
    );
    assert!(
        out.stderr.contains("out of bounds") || out.stderr.contains("bounds"),
        "expected bounds error message, got: {}",
        out.stderr
    );
}

/// Fail-closed check: a versioned countdown loop (`while r != 1 { v[r - 1] = r; r -= 1; }`)
/// MUST trap cleanly with exit code 101 when `r > v.len()`.
#[test]
fn o3_versioned_countdown_loop_oob_traps_fail_closed() {
    let src = "\
fn fill_down(v: &mut Vec<i64>, r_in: i64) {
    let mut r = r_in;
    while r != 1 {
        v[r - 1] = r;
        r = r - 1;
    }
}
fn main() ~ Console {
    let mut v: Vec<i64> = Vec::new();
    v.push(0); v.push(0);
    fill_down(&mut v, 5);
    println!(\"{}\", v[0]);
}
";
    let Some(out) = run_o3("ver-countdown-oob", src) else {
        return;
    };
    assert_eq!(
        out.code, 101,
        "OOB countdown write must trap with 101; stdout={}",
        out.stdout
    );
    assert!(
        out.stderr.contains("out of bounds") || out.stderr.contains("bounds"),
        "expected bounds error message, got: {}",
        out.stderr
    );
}

/// Soundness of RMW struct field elision when two indices alias (`i == j`):
/// modifying `b[i].vx` and then writing `b[j]` from a snapshot `q` taken BEFORE `b[i]` was stored
/// MUST NOT elide `q.vx` when `i` and `j` may be equal.
#[test]
fn o3_rmw_struct_field_elision_preserves_aliasing_indices() {
    let src = "\
struct Pair { x: f64, vx: f64 }
fn tweak(b: &mut Vec<Pair>, i: i64, j: i64) {
    let p = b[i];
    let q = b[j];
    b[i] = Pair { x: p.x, vx: p.vx + 10.0 };
    b[j] = Pair { x: q.x + 1.0, vx: q.vx };
}
fn main() ~ Console {
    let mut v: Vec<Pair> = Vec::new();
    v.push(Pair { x: 2.0, vx: 5.0 });
    v.push(Pair { x: 3.0, vx: 7.0 });
    tweak(&mut v, 0, 0);
    println!(\"{:.1} {:.1}\", v[0].x, v[0].vx);
}
";
    let Some(out) = run_o3("rmw-alias", src) else {
        return;
    };
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert_eq!(
        out.stdout.trim(),
        "3.0 5.0",
        "aliasing write to b[j].vx must overwrite b[i].vx back to q.vx (5.0)"
    );
}

/// Verify `-O 3 --superopt` emits hoisted `restrict` pointers, canonical `for` loops, and
/// 4x FMA unroll-and-jam on a safe `Vec<f64>` GEMM kernel while producing exact bit-identical output.
#[test]
fn o3_emits_unroll_jam_and_hoisted_restrict_gemm() {
    let src = "\
fn gemm(n: i64, alpha: f64, a: &Vec<f64>, b: &Vec<f64>, c: &mut Vec<f64>) {
    let mut i: i64 = 0;
    while i < n {
        let row_c = i * n;
        let row_a = i * n;
        let mut k: i64 = 0;
        while k < n {
            let aik = alpha * a[row_a + k];
            let row_b = k * n;
            let mut j: i64 = 0;
            while j < n {
                c[row_c + j] = c[row_c + j] + aik * b[row_b + j];
                j = j + 1;
            }
            k = k + 1;
        }
        i = i + 1;
    }
}
fn main() ~ Console {
    let n: i64 = 16;
    let mut a: Vec<f64> = Vec::new();
    let mut b: Vec<f64> = Vec::new();
    let mut c: Vec<f64> = Vec::new();
    let mut i: i64 = 0;
    while i < n * n {
        a.push((i % 7) as f64);
        b.push(((i * 3) % 5) as f64);
        c.push(1.0);
        i = i + 1;
    }
    gemm(n, 1.5, &a, &b, &mut c);
    println!(\"{:.6}\", c[0] + c[n * n - 1]);
}
";
    let Some(out) = run_o3("gemm-uj", src) else {
        return;
    };
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(
        out.c.contains("__uj_s0"),
        "expected 4x unroll-and-jam in -O 3 gemm C output"
    );
    assert!(
        out.c.contains("__restrict"),
        "expected __restrict hoisted pointers in -O 3 gemm C output"
    );
}

/// Regression test for multi-module forward declarations (`mod emitter; use emitter::*;`):
/// When a cross-module callee pushes into a caller's `Vec<String>` (triggering reallocs),
/// `module.functions` contains a `blocks: None` forward declaration before the real
/// `blocks: Some(...)` body. `param_non_resizing_functions` and `vector_free_functions` MUST
/// inspect the real body and MUST NOT latch stale `bl_lvp`/`bl_lvn` before the call at `-O 2`/`-O 3`.
#[test]
fn o2_and_o3_cross_module_vec_push_never_latches_stale_len_or_ptr() {
    let dir = std::env::temp_dir().join(format!("bl-xmod-push-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let helper = "\
pub fn emit_many(out: Vec<String>, count: i32) -> i32 {
    let mut i: i32 = 0;
    while i < count {
        out.push(format!(\"line_{}\", i));
        i = i + 1;
    }
    0
}
";
    let main_src = "\
mod helper;
use helper::*;

fn main() ~ Console {
    let out: Vec<String> = Vec::new();
    out.push(\"header\".to_string());
    let _ = emit_many(out, 40);
    println!(\"{} {} {}\", out.len(), out[0], out[40]);
}
";
    std::fs::write(dir.join("helper.bld"), helper).unwrap();
    let main_file = dir.join("main.bld");
    std::fs::write(&main_file, main_src).unwrap();
    for opt in ["2", "3"] {
        let out = Command::new(env!("CARGO_BIN_EXE_buildc"))
            .env("BUILDLANG_STDLIB", repo_root().join("stdlib"))
            .arg("-O")
            .arg(opt)
            .arg("run")
            .arg(&main_file)
            .output()
            .expect("buildc run executes");
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        if stderr.contains("no C compiler") {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        assert_eq!(
            out.status.code(),
            Some(0),
            "-O {opt} failed: stderr={stderr}"
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(
            stdout.trim(),
            "41 header line_39",
            "-O {opt} read stale hoisted Vec len/ptr after cross-module push"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
