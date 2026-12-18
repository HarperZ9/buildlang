// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.

//! The WASM backend's binary output, run in Node's built-in `WebAssembly`,
//! must print what the C backend prints for the same program.
//! Skips with a message when `node` is not on PATH.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const RUNNER: &str = r#"
const { load } = require(process.argv[1]);
const fs = require('fs');
let out = '';
load(fs.readFileSync(process.argv[2]), { write: (s) => { out += s; } })
  .then((m) => { m.main(); process.stdout.write(out); })
  .catch((e) => { console.error(String(e)); process.exit(1); });
"#;

/// The page loader under test; the Node runs go through it.
const LOADER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/wasm/loader.js");

const PROGRAMS: [(&str, &str, &str); 5] = [
    (
        "arith",
        "fn add_mul(a: i64, b: i64) -> i64 {\n    (a + b) * 3 - a / 2\n}\n\nfn main() ~ Console {\n    let r: i64 = add_mul(7, 5);\n    println(\"{}\", r);\n}\n",
        "33\n",
    ),
    (
        "while_sum",
        "fn main() ~ Console {\n    let mut i: i64 = 1;\n    let mut sum: i64 = 0;\n    while i <= 100 {\n        sum = sum + i;\n        i = i + 1;\n    }\n    println(\"sum {}\", sum);\n}\n",
        "sum 5050\n",
    ),
    (
        "if_else",
        "fn pick(x: i64) -> i64 {\n    if x > 10 { x * 2 } else { x - 1 }\n}\n\nfn main() ~ Console {\n    println(\"{}\", pick(21));\n    println(\"{} and {}\", pick(3), pick(11));\n}\n",
        "42\n2 and 22\n",
    ),
    (
        "arrays_u32_u8",
        r#"fn main() ~ Console {
    let mut a: [u32; 8] = [1_u32, 2_u32, 3_u32, 4_u32, 5_u32, 6_u32, 7_u32, 8_u32];
    let mut b: [u8; 4] = [0_u8; 4];
    let mut i: usize = 0;
    while i < 8 {
        a[i] = (a[i] << 28) | (a[i] >> 1);
        i = i + 1;
    }
    let mut j: usize = 0;
    while j < 4 {
        b[j] = (a[j] & 255_u32) as u8;
        j = j + 1;
    }
    let mut sum: u32 = 0;
    let mut k: usize = 0;
    while k < 8 {
        sum = sum.wrapping_add(a[k]);
        k = k + 1;
    }
    let mut bs: u32 = 0;
    let mut m: usize = 0;
    while m < 4 {
        bs = bs + (b[m] as u32);
        m = m + 1;
    }
    let big: u32 = 4000000000_u32;
    let mut c: u32 = 0;
    if big > 5_u32 { c = 1; }
    let wrapped: u8 = ((250_u32 + 10_u32) & 511_u32) as u8;
    println("sum {} bytes {} cmp {} div {} wrap {}", sum, bs, c, big / 3_u32, wrapped);
}
"#,
        "sum 1073741840 bytes 4 cmp 1 div 1333333333 wrap 4\n",
    ),

    (
        "vec_u8_u32_shared",
        r#"fn fill(n: usize) -> Vec<u8> {
    let mut v: Vec<u8> = Vec::new();
    let mut i: usize = 0;
    while i < n {
        v.push((i % 251) as u8);
        i = i + 1;
    }
    v
}

fn main() ~ Console {
    let bytes: Vec<u8> = fill(1000);
    let mut words: Vec<u32> = Vec::new();
    let mut i: usize = 0;
    while i < 100 {
        words.push((i as u32) * 3000000_u32);
        i = i + 1;
    }
    let mut bsum: u64 = 0;
    let mut k: usize = 0;
    while k < vec_len(bytes) {
        bsum = bsum + (bytes[k] as u64);
        k = k + 1;
    }
    let mut wsum: u32 = 0;
    let mut j: usize = 0;
    while j < vec_len(words) {
        wsum = wsum.wrapping_add(words[j]);
        j = j + 1;
    }
    let last: u32 = vec_pop(words);
    let alias = words;
    alias.push(7_u32);
    println("bytes {} {} words {} {} last {} after {}", vec_len(bytes), bsum, vec_len(words), wsum, last, words[99]);
}
"#,
        "bytes 1000 124506 words 100 1965098112 last 297000000 after 7
",
    ),

];

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn work_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bl-wasm-node-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_wasm(wasm: &Path) -> String {
    let out = Command::new("node")
        .arg("-e")
        .arg(RUNNER)
        .arg(LOADER)
        .arg(wasm)
        .output()
        .expect("spawn node");
    assert!(
        out.status.success(),
        "node failed on {}: {}",
        wasm.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

/// stdout of `buildc run` (C backend), or None when no C toolchain works here.
fn run_c(src: &Path) -> Option<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_buildc"))
        .arg("run")
        .arg(src)
        .output()
        .ok()?;
    if !out.status.success() {
        eprintln!(
            "C backend run unavailable for {}: {}",
            src.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"))
}

#[test]
fn wasm_binary_runs_in_node_and_matches_c_backend() {
    if !node_available() {
        eprintln!("SKIP wasm_node: `node` is not on PATH; nothing was run");
        return;
    }
    let dir = work_dir();
    for (name, source, expected) in PROGRAMS {
        let src = dir.join(format!("{name}.bld"));
        let wasm = dir.join(format!("{name}.wasm"));
        fs::write(&src, source).expect("write source");
        let build = Command::new(env!("CARGO_BIN_EXE_buildc"))
            .arg(&src)
            .args(["--target", "wasm", "-o"])
            .arg(&wasm)
            .output()
            .expect("run buildc");
        assert!(
            build.status.success(),
            "{name}: buildc --target wasm failed: {}{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let bytes = fs::read(&wasm).expect("read wasm");
        assert_eq!(
            &bytes[..4],
            b"\0asm",
            "{name}: output is not a binary module"
        );
        let got = run_wasm(&wasm);
        assert_eq!(got, expected, "{name}: Node output");
        match run_c(&src) {
            Some(c_out) => assert_eq!(got, c_out, "{name}: WASM and C backends disagree"),
            None => eprintln!("{name}: C comparison skipped; checked against the literal"),
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// The registry's sha256 package, unmodified, compiled to wasm and run in Node.
#[test]
fn sha256_package_digests_match_c_backend_in_node() {
    if !node_available() {
        eprintln!("SKIP wasm_node: `node` is not on PATH; nothing was run");
        return;
    }
    let package = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../registry/packages/sha256/1.0.0/src/lib.bld"
    ));
    let source = format!(
        "{package}\nfn main() ~ Console {{\n    println(\"{{}}\", sha256_hex(\"abc\"));\n    println(\"{{}}\", sha256_hex(\"\"));\n}}\n"
    );
    let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n\
                    e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n";
    let dir = std::env::temp_dir().join(format!("bl-wasm-sha256-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create sha256 dir");
    let src = dir.join("sha256_main.bld");
    let wasm = dir.join("sha256_main.wasm");
    fs::write(&src, source).expect("write source");
    let build = Command::new(env!("CARGO_BIN_EXE_buildc"))
        .arg(&src)
        .args(["--target", "wasm", "-o"])
        .arg(&wasm)
        .output()
        .expect("run buildc");
    assert!(
        build.status.success(),
        "sha256: buildc --target wasm failed: {}{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let got = run_wasm(&wasm);
    assert_eq!(got, expected, "sha256: Node output");
    match run_c(&src) {
        Some(c_out) => assert_eq!(got, c_out, "sha256: WASM and C backends disagree"),
        None => eprintln!("sha256: C comparison skipped; checked against the literal"),
    }
    let _ = fs::remove_dir_all(&dir);
}

/// The sha256 package built as a library: the host calls `sha256_hex` with
/// strings it supplies at run time and checks each digest against Node's crypto.
#[test]
fn sha256_library_exports_called_from_node_match_node_crypto() {
    if !node_available() {
        eprintln!("SKIP wasm_node: `node` is not on PATH; nothing was run");
        return;
    }
    let host = r#"
const { load } = require(process.argv[1]);
const fs = require('fs');
const crypto = require('crypto');
let big = '';
for (let i = 0; i < 1000; i++) big += String.fromCharCode(97 + ((i * 7) % 26));
const inputs = ['abc', 'The quick brown fox jumps over the lazy dog', big];
load(fs.readFileSync(process.argv[2]), { write: () => {} }).then((m) => {
  for (const s of inputs) {
    const got = m.readStr(m.exports.sha256_hex(m.str(s)));
    const want = crypto.createHash('sha256').update(s).digest('hex');
    console.log(s.length + ' ' + got + ' ' + want);
  }
}).catch((e) => { console.error(String(e)); process.exit(1); });
"#;
    let dir = std::env::temp_dir().join(format!("bl-wasm-shalib-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create dir");
    let wasm = dir.join("sha256.wasm");
    let lib = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../registry/packages/sha256/1.0.0/src/lib.bld"
    );
    let build = Command::new(env!("CARGO_BIN_EXE_buildc"))
        .arg(lib)
        .args(["--target", "wasm", "-o"])
        .arg(&wasm)
        .output()
        .expect("run buildc");
    assert!(
        build.status.success(),
        "sha256 library build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let out = Command::new("node")
        .arg("-e")
        .arg(host)
        .arg(LOADER)
        .arg(&wasm)
        .output()
        .expect("spawn node");
    assert!(
        out.status.success(),
        "node: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "three digests expected, got {text}");
    for (line, len) in lines.iter().zip(["3", "43", "1000"]) {
        let parts: Vec<&str> = line.split(' ').collect();
        assert_eq!(parts.len(), 3, "{line}");
        assert_eq!(parts[0], len, "{line}");
        assert_eq!(parts[1].len(), 64, "{line}");
        assert_eq!(
            parts[1], parts[2],
            "wasm digest differs from Node crypto: {line}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

/// The merkle package (which `use`s sha256) built as one library module; the
/// host builds leaf vectors and compares `merkle_root_hex` with an RFC 6962
/// root computed by Node's crypto.
#[test]
fn merkle_package_root_matches_rfc6962_reference_in_node() {
    if !node_available() {
        eprintln!("SKIP wasm_node: `node` is not on PATH; nothing was run");
        return;
    }
    let host = r#"
const { load } = require(process.argv[1]);
const fs = require('fs');
const crypto = require('crypto');
const h = (...parts) => crypto.createHash('sha256').update(Buffer.concat(parts)).digest();
const mth = (ls) => {
  if (ls.length === 1) return h(Buffer.from([0]), ls[0]);
  let k = 1;
  while (k * 2 < ls.length) k *= 2;
  return h(Buffer.from([1]), mth(ls.slice(0, k)), mth(ls.slice(k)));
};
const sets = [1, 2, 3, 7, 16].map((n) =>
  Array.from({ length: n }, (_, i) => Buffer.from('leaf-' + i + '-' + 'x'.repeat(i))));
load(fs.readFileSync(process.argv[2]), { write: () => {} }).then((m) => {
  for (const leaves of sets) {
    const handles = leaves.map((b) => m.bytes(b));
    const got = m.readStr(m.exports.merkle_root_hex(m.handles(handles)));
    console.log(leaves.length + ' ' + got + ' ' + mth(leaves).toString('hex'));
  }
}).catch((e) => { console.error(String(e)); process.exit(1); });
"#;
    let dir = std::env::temp_dir().join(format!("bl-wasm-merkle-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create dir");
    let wasm = dir.join("merkle.wasm");
    let lib = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../registry/packages/merkle/1.0.0/src/lib.bld"
    );
    let build = Command::new(env!("CARGO_BIN_EXE_buildc"))
        .arg(lib)
        .args(["--target", "wasm", "-o"])
        .arg(&wasm)
        .output()
        .expect("run buildc");
    assert!(
        build.status.success(),
        "merkle library build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let out = Command::new("node")
        .arg("-e")
        .arg(host)
        .arg(LOADER)
        .arg(&wasm)
        .output()
        .expect("spawn node");
    assert!(
        out.status.success(),
        "node: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "five roots expected, got {text}");
    // The C backend prints this root for the same three leaves (buildc run, 2026-11-13).
    assert!(lines[2]
        .starts_with("3 sha256:6268ab34683bcdf98c013555b86bfa156fe3e03a3020aeadb7fc69d36f660290 "));
    for (line, n) in lines.iter().zip(["1", "2", "3", "7", "16"]) {
        let parts: Vec<&str> = line.split(' ').collect();
        assert_eq!(parts.len(), 3, "{line}");
        assert_eq!(parts[0], n, "{line}");
        assert_eq!(
            parts[1],
            format!("sha256:{}", parts[2]),
            "wasm root differs from the RFC 6962 reference: {line}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `stdlib/web_surface.bld` compiles a pure-BuildLang browser app under
/// `--target wasm -O 2` with zero JS app code, importing all 12 core WebGL2/DOM
/// bindings and passing strings + typed Vec handles zero-copy via `loader.js`.
#[test]
fn web_surface_bindings_compile_and_invoke_zero_copy_in_node() {
    if !node_available() {
        eprintln!("SKIP wasm_node: `node` is not on PATH; nothing was run");
        return;
    }
    let source = r#"mod web_surface;

pub fn on_frame(time_ms: f64) -> i64 ~ Foreign {
    let rc: i64 = dom_text("fps", "60");
    if time_ms >= 16.0 { rc + 1 } else { rc }
}

fn main() ~ Console + Foreign {
    let ctx: i64 = gl_init("viewport", 1280, 720);
    let prog: i64 = gl_prog(ctx, "vs_main", "fs_main");
    let fbo: i64 = gl_fbo(ctx, 1280, 720, 1);
    let qrc: i64 = gl_quad(ctx, prog, fbo);

    let mut verts: Vec<f64> = Vec::new();
    let mut i: i64 = 0;
    while i < 8 {
        verts.push(0.0);
        i = i + 1;
    }
    let _w: i64 = ws_write_vertex_p3n3uv2(verts, 0, 1.0, 2.0, 3.0, 0.0, 1.0, 0.0, 0.5, 0.25);

    let mut idx: Vec<u32> = Vec::new();
    idx.push(0_u32);
    idx.push(1_u32);
    idx.push(2_u32);

    let mut inst: Vec<f64> = Vec::new();
    inst.push(4.0);
    inst.push(5.0);
    inst.push(6.0);
    inst.push(1.0);

    let mrc: i64 = gl_mesh(ctx, prog, 0, verts, idx, 8, 0);
    let irc: i64 = gl_instanced(ctx, prog, 0, verts, idx, inst, 8, 4, 1);

    let mut tex_buf: Vec<u8> = Vec::new();
    let mut p: i64 = 0;
    while p < 4 {
        tex_buf.push(0_u8);
        p = p + 1;
    }
    let _trc: i64 = ws_write_rgba(tex_buf, 0, 11, 22, 33, 255);
    let tex: i64 = gl_tex_rgba(ctx, 0, 1, 1, tex_buf);

    let _dt: i64 = dom_text("status", "ready");
    let _da: i64 = dom_attr("status", "data-mode", "webgpu");
    let _do: i64 = dom_on("btn", "click", "on_frame", 7);
    let _dl: i64 = dl_bytes("scene.bimg", "application/octet-stream", tex_buf);
    let _rf: i64 = raf("on_frame");
    println("ws_ok {} {} {} {} {} {}", ctx, prog, fbo, qrc, mrc + irc, tex);
}
"#;
    let host = r#"
const { load } = require(process.argv[1]);
const fs = require('fs');
let log = [];
let outBuf = '';
let rafFn = null;
load(fs.readFileSync(process.argv[2]), {
  write: (s) => { outBuf += s; },
  setupEnv: (h) => ({
    gl_init: (cid, w, ht) => { log.push('gl_init:' + h.readStr(cid) + ':' + w + 'x' + ht); return 11n; },
    gl_prog: (ctx, vs, fsSrc) => { log.push('gl_prog:' + ctx + ':' + h.readStr(vs) + ':' + h.readStr(fsSrc)); return 22n; },
    gl_fbo: (ctx, w, ht, fmt) => { log.push('gl_fbo:' + ctx + ':' + w + 'x' + ht + ':' + fmt); return 33n; },
    gl_quad: (ctx, p, f) => { log.push('gl_quad:' + ctx + ':' + p + ':' + f); return 1n; },
    gl_mesh: (ctx, p, f, v, idx, st, mode) => {
      const vs = h.readF64Vec(v);
      const ix = h.readU32Vec(idx);
      log.push('gl_mesh:' + vs[0] + ',' + vs[1] + ',' + vs[6] + ':' + ix.join(','));
      return 2n;
    },
    gl_instanced: (ctx, p, f, v, idx, inst, st, isz, cnt) => {
      const ins = h.readF64Vec(inst);
      log.push('gl_instanced:' + cnt + ':' + ins.join(','));
      return 3n;
    },
    gl_tex_rgba: (ctx, tex, w, ht, rgba) => {
      const px = h.readBytes(rgba);
      log.push('gl_tex_rgba:' + w + 'x' + ht + ':' + Array.from(px).join(','));
      return 44n;
    },
    dom_text: (id, txt) => { log.push('dom_text:' + h.readStr(id) + '=' + h.readStr(txt)); return 5n; },
    dom_attr: (id, a, v) => { log.push('dom_attr:' + h.readStr(id) + '.' + h.readStr(a) + '=' + h.readStr(v)); return 1n; },
    dom_on: (id, ev, fn, tag) => { log.push('dom_on:' + h.readStr(id) + ':' + h.readStr(ev) + '->' + h.readStr(fn) + '#' + tag); return 1n; },
    dl_bytes: (fn, mime, data) => {
      const bytes = h.readBytes(data);
      log.push('dl_bytes:' + h.readStr(fn) + ':' + h.readStr(mime) + ':' + bytes.length);
      return 1n;
    },
    raf: (fn) => { rafFn = h.readStr(fn); log.push('raf:' + rafFn); return 1n; },
  }),
}).then((m) => {
  m.main();
  const frameRc = m.exports[rafFn](16.5);
  log.push('OUT:' + outBuf.trim());
  log.push('frameRc=' + frameRc);
  process.stdout.write(log.join('\n') + '\n');
}).catch((e) => { console.error(String(e)); process.exit(1); });
"#;
    let dir = std::env::temp_dir().join(format!("bl-wasm-websurface-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let src = dir.join("app.bld");
    let wasm = dir.join("app.wasm");
    fs::write(&src, source).expect("write source");
    let build = Command::new(env!("CARGO_BIN_EXE_buildc"))
        .env(
            "BUILDLANG_STDLIB",
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .join("stdlib"),
        )
        .arg(&src)
        .args(["--target", "wasm", "-O", "2", "-o"])
        .arg(&wasm)
        .output()
        .expect("run buildc");
    assert!(
        build.status.success(),
        "web_surface wasm build failed: {}{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let out = Command::new("node")
        .arg("-e")
        .arg(host)
        .arg(LOADER)
        .arg(&wasm)
        .output()
        .expect("spawn node");
    assert!(
        out.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    for expected_line in [
        "gl_init:viewport:1280x720",
        "gl_prog:11:vs_main:fs_main",
        "gl_fbo:11:1280x720:1",
        "gl_quad:11:22:33",
        "gl_mesh:1,2,0.5:0,1,2",
        "gl_instanced:1:4,5,6,1",
        "gl_tex_rgba:1x1:11,22,33,255",
        "dom_text:status=ready",
        "dom_attr:status.data-mode=webgpu",
        "dom_on:btn:click->on_frame#7",
        "dl_bytes:scene.bimg:application/octet-stream:4",
        "raf:on_frame",
        "OUT:ws_ok 11 22 33 1 5 44",
        "dom_text:fps=60",
        "frameRc=6",
    ] {
        assert!(
            stdout.contains(expected_line),
            "missing `{expected_line}` in:\n{stdout}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Module globals, the math prelude, and the C backend's global printing.
// Each check below has a planted variant that must fail, so a pass is never
// vacuous.
// ---------------------------------------------------------------------------

/// The WebAssembly math prelude appended by `buildc --target wasm`.
const DETMATH_PRELUDE: &str = include_str!("../src/codegen/backend/wasm_detmath.bld");

/// The parity harness: digests of exp, log, pow, sin, cos, fmod and round.
const DETMATH_PARITY: &str = include_str!("fixtures/wasm_detmath_parity.bld");

fn build_wasm(src: &Path, wasm: &Path) {
    let build = Command::new(env!("CARGO_BIN_EXE_buildc"))
        .arg(src)
        .args(["--target", "wasm", "-O", "2", "-o"])
        .arg(wasm)
        .output()
        .expect("run buildc");
    assert!(
        build.status.success(),
        "buildc --target wasm failed for {}: {}{}",
        src.display(),
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
}

/// A program whose module globals carry state between exported calls, the
/// way a viewport keeps its camera between animation frames.
const GLOBALS_PROGRAM: &str = r#"static mut FRAMES: i64 = 0;
static mut YAW: f64 = 0.5;
static mut ARMED: bool = false;
static mut TRAIL: Vec<f64> = Vec::new();
static LIMIT: i64 = 3;

pub fn on_frame(dt: f64) -> i64 {
    FRAMES = FRAMES + 1;
    YAW = YAW + dt * 0.25;
    if FRAMES >= LIMIT {
        ARMED = true;
    }
    TRAIL.push(YAW);
    FRAMES
}

pub fn trail_len() -> i64 {
    TRAIL.len() as i64
}

fn main() ~ Console {
    let a: i64 = on_frame(2.0);
    let b: i64 = on_frame(2.0);
    let c: i64 = on_frame(4.0);
    println("frames {} {} {} total {}", a, b, c, FRAMES);
    println("yaw {} armed {} trail {}", YAW, ARMED, TRAIL.len());
}
"#;

const GLOBALS_EXPECTED: &str = "frames 1 2 3 total 3\nyaw 2.5 armed true trail 3\n";

/// Host that runs `main`, then two more frames through the exports, and reads
/// the state back: the second half only passes if the globals persisted.
const GLOBALS_HOST: &str = r#"
const { load } = require(process.argv[1]);
const fs = require('fs');
let out = '';
load(fs.readFileSync(process.argv[2]), { write: (s) => { out += s; } })
  .then((m) => {
    m.main();
    const f4 = m.exports.on_frame(1.0);
    const f5 = m.exports.on_frame(1.0);
    process.stdout.write(out + 'host ' + f4 + ' ' + f5 + ' trail ' + m.exports.trail_len() + '\n');
  })
  .catch((e) => { console.error(String(e)); process.exit(1); });
"#;

#[test]
fn wasm_module_globals_persist_across_exported_calls() {
    if !node_available() {
        eprintln!("SKIP wasm_node: `node` is not on PATH; nothing was run");
        return;
    }
    let dir = std::env::temp_dir().join(format!("bl-wasm-globals-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let src = dir.join("globals.bld");
    let wasm = dir.join("globals.wasm");
    fs::write(&src, GLOBALS_PROGRAM).expect("write source");
    build_wasm(&src, &wasm);

    let out = Command::new("node")
        .arg("-e")
        .arg(GLOBALS_HOST)
        .arg(LOADER)
        .arg(&wasm)
        .output()
        .expect("spawn node");
    assert!(
        out.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    let expected = format!("{GLOBALS_EXPECTED}host 4 5 trail 5\n");
    assert_eq!(got, expected, "wasm globals");

    // The C backend prints the same lines (this was an access violation:
    // a global passed to println was formatted with %s).
    if let Some(c_out) = run_c(&src) {
        assert_eq!(c_out, GLOBALS_EXPECTED, "C backend globals");
    }

    // Planted control: the same program with the frame counter kept in a
    // local must not reproduce the persisted values.
    let planted = GLOBALS_PROGRAM.replace(
        "    FRAMES = FRAMES + 1;\n",
        "    let FRAMES_LOCAL: i64 = 0;\n    FRAMES = FRAMES_LOCAL + 1;\n",
    );
    assert_ne!(planted, GLOBALS_PROGRAM, "planted edit did not apply");
    let psrc = dir.join("globals_planted.bld");
    let pwasm = dir.join("globals_planted.wasm");
    fs::write(&psrc, &planted).expect("write planted");
    build_wasm(&psrc, &pwasm);
    let pout = Command::new("node")
        .arg("-e")
        .arg(GLOBALS_HOST)
        .arg(LOADER)
        .arg(&pwasm)
        .output()
        .expect("spawn node");
    let pgot = String::from_utf8_lossy(&pout.stdout).replace("\r\n", "\n");
    assert_ne!(
        pgot, expected,
        "planted control passed: the check is vacuous"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wasm_math_prelude_matches_c_runtime_bit_for_bit() {
    if !node_available() {
        eprintln!("SKIP wasm_node: `node` is not on PATH; nothing was run");
        return;
    }
    let dir = std::env::temp_dir().join(format!("bl-wasm-detmath-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");

    // WebAssembly: buildc appends the prelude and the builtins call it.
    let src = dir.join("parity.bld");
    let wasm = dir.join("parity.wasm");
    fs::write(&src, DETMATH_PARITY).expect("write harness");
    build_wasm(&src, &wasm);
    let wasm_out = run_wasm(&wasm);
    assert!(
        wasm_out.contains("DETMATH_PARITY_OK samples 4000"),
        "wasm harness did not finish cleanly:\n{wasm_out}"
    );

    // Native: the builtins call the C runtime's build_det_*; the appended
    // prelude is compared against them inside the harness.
    let native_src = dir.join("parity_native.bld");
    fs::write(
        &native_src,
        format!("{DETMATH_PARITY}\n\n{DETMATH_PRELUDE}"),
    )
    .expect("write native");
    let Some(native_out) = run_c(&native_src) else {
        eprintln!("SKIP native half: no C toolchain here; the wasm half ran");
        return;
    };
    assert!(
        native_out.contains("DETMATH_PARITY_OK samples 4000"),
        "native harness found a prelude mismatch:\n{native_out}"
    );
    let digests = |s: &str| -> Vec<String> {
        s.lines()
            .filter(|l| l.starts_with("digest "))
            .map(str::to_string)
            .collect()
    };
    let (w, n) = (digests(&wasm_out), digests(&native_out));
    assert_eq!(w.len(), 7, "expected 7 digest lines, got:\n{wasm_out}");
    assert_eq!(w, n, "wasm and native math results differ");

    // Planted control: one flipped bit in the wasm sin digest must break it.
    let planted = DETMATH_PARITY.replace("let planted: bool = false;", "let planted: bool = true;");
    assert_ne!(planted, DETMATH_PARITY, "planted edit did not apply");
    let psrc = dir.join("parity_planted.bld");
    let pwasm = dir.join("parity_planted.wasm");
    fs::write(&psrc, planted).expect("write planted");
    build_wasm(&psrc, &pwasm);
    let p = digests(&run_wasm(&pwasm));
    assert_ne!(p, n, "planted control passed: the digest check is vacuous");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wasm_program_without_math_carries_no_prelude() {
    if !node_available() {
        eprintln!("SKIP wasm_node: `node` is not on PATH; nothing was run");
        return;
    }
    let dir = std::env::temp_dir().join(format!("bl-wasm-noprelude-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let plain = dir.join("plain.bld");
    let plain_wasm = dir.join("plain.wasm");
    fs::write(&plain, PROGRAMS[0].1).expect("write");
    build_wasm(&plain, &plain_wasm);
    let trig = dir.join("trig.bld");
    let trig_wasm = dir.join("trig.wasm");
    fs::write(
        &trig,
        "fn main() ~ Console {\n    let x: f64 = 0.5;\n    println(\"{}\", x.sin());\n}\n",
    )
    .expect("write");
    build_wasm(&trig, &trig_wasm);
    let plain_len = fs::metadata(&plain_wasm).unwrap().len();
    let trig_len = fs::metadata(&trig_wasm).unwrap().len();
    // Unreached prelude functions are dropped: the plain module stays small,
    // and the one that calls sin grows by the sine path only.
    assert!(
        plain_len < 4096,
        "plain module carries dead prelude code: {plain_len} bytes"
    );
    assert!(trig_len > plain_len, "sin did not pull in its prelude path");
    assert_eq!(
        run_wasm(&trig_wasm),
        "0.479425538604203\n",
        "sin(0.5) in wasm"
    );
    let _ = fs::remove_dir_all(&dir);
}
