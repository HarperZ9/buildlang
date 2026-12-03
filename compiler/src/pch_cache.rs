// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
//
// Thread-safe content-hashed Precompiled Runtime Header (`.h.gch`) cache and
// `-pipe` fast-compile accelerator for GCC host C compilation on both small
// modules and massive migrated translation units.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use buildlang::codegen::runtime::runtime_header;

fn fnv1a_64_slices(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for part in parts {
        for &b in *part {
            h ^= b as u64;
            h = h.wrapping_mul(1099511628211);
        }
        h ^= 0xff;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn is_gcc_driver(compiler: &str, target_os: &str) -> bool {
    let lower = Path::new(compiler)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(compiler)
        .to_ascii_lowercase();
    if lower.contains("clang") || lower.starts_with("cl") {
        return false;
    }
    lower.contains("gcc") || target_os != "macos"
}

fn cache_dir() -> Option<PathBuf> {
    if std::env::var_os("BUILDC_NO_PCH").is_some() {
        return None;
    }
    let dir = std::env::temp_dir().join("buildc-pch-v24");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Attempt fast compilation using `-pipe` and a content-hashed GCC `.h.gch`
/// precompiled header over the invariant C runtime preamble. Returns `true`
/// when `exe_file` was compiled and linked cleanly; returns `false` so the
/// caller falls back seamlessly to standard single-file compilation.
pub(crate) fn try_fast_pch_compile(
    compiler: &str,
    c_file: &Path,
    exe_file: &Path,
    compile_flags: &[&str],
    link_libs: &[String],
) -> bool {
    if !is_gcc_driver(compiler, std::env::consts::OS) {
        return false;
    }
    let Some(dir) = cache_dir() else {
        return false;
    };
    let Ok(c_src) = fs::read_to_string(c_file) else {
        return false;
    };
    let rt_hdr = runtime_header();
    let Some(rt_pos) = c_src.find(rt_hdr) else {
        return false;
    };
    let split_at = rt_pos + rt_hdr.len();
    let preamble = &c_src[..split_at];
    let user_body = &c_src[split_at..];

    // Drop `-flto` for PCH compatibility; on massive single-TU binaries (> 64 KiB body),
    // also drop cubic `O(N^3)` `-fipa-pta` and `-funroll-loops` so 10K-100K LOC codebases
    // compile in ~1s instead of minutes while preserving full `-O3 -march=native` codegen.
    let is_massive_c = user_body.len() > 65_536;
    let pch_flags: Vec<&str> = compile_flags
        .iter()
        .copied()
        .filter(|&f| f != "-flto" && (!is_massive_c || (f != "-fipa-pta" && f != "-funroll-loops")))
        .collect();
    let flags_joined = pch_flags.join(" ");
    let digest = fnv1a_64_slices(&[
        compiler.as_bytes(),
        flags_joined.as_bytes(),
        preamble.as_bytes(),
    ]);

    let hdr_name = format!("bld_rt_{digest:016x}.h");
    let hdr_path = dir.join(&hdr_name);
    let gch_path = dir.join(format!("{hdr_name}.gch"));
    let lock_path = dir.join(format!("bld_rt_{digest:016x}.lock"));

    if !gch_path.exists() || !hdr_path.exists() {
        let Ok(mut lock_file) = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        else {
            return false;
        };
        let pid = std::process::id();
        let _ = writeln!(lock_file, "{pid}");
        drop(lock_file);

        let hdr_tmp = dir.join(format!("bld_rt_{digest:016x}.{pid}.tmp.h"));
        let gch_tmp = dir.join(format!("bld_rt_{digest:016x}.{pid}.tmp.h.gch"));
        let built = fs::write(&hdr_tmp, preamble).is_ok() && {
            let mut pcmd = Command::new(compiler);
            pcmd.arg("-pipe")
                .arg("-x")
                .arg("c-header")
                .arg(&hdr_tmp)
                .arg("-o")
                .arg(&gch_tmp)
                .args(&pch_flags);
            pcmd.output().is_ok_and(|o| o.status.success())
        };
        if built {
            let _ = fs::remove_file(&hdr_path);
            let _ = fs::remove_file(&gch_path);
            let _ = fs::rename(&hdr_tmp, &hdr_path);
            let _ = fs::rename(&gch_tmp, &gch_path);
        } else {
            let _ = fs::remove_file(&hdr_tmp);
            let _ = fs::remove_file(&gch_tmp);
            let _ = fs::remove_file(&lock_path);
            return false;
        }
        let _ = fs::remove_file(&lock_path);
    }

    let pid = std::process::id();
    let body_file = c_file.with_extension(format!("{pid}.body.c"));
    if fs::write(&body_file, user_body).is_err() {
        return false;
    }

    let mut cmd = Command::new(compiler);
    cmd.arg("-pipe")
        .arg("-I")
        .arg(&dir)
        .arg("-include")
        .arg(&hdr_name)
        .arg(&body_file)
        .arg("-o")
        .arg(exe_file)
        .args(&pch_flags)
        .args(link_libs);

    let ok = cmd
        .output()
        .is_ok_and(|o| o.status.success() && exe_file.exists());
    let _ = fs::remove_file(&body_file);
    ok
}
