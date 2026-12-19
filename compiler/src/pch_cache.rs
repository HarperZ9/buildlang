// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
//
// Thread-safe content-addressed native binary cache (`buildc-bincache-v1`) and
// dual GCC (`.h.gch`) / Clang (`.h.pch`) Precompiled Runtime Header accelerator.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use buildlang::codegen::runtime::runtime_header;
use sha2::{Digest, Sha256};

static SEQ_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
enum DriverKind {
    Gcc,
    Clang,
    Unsupported,
}

fn detect_driver(compiler: &str, target_os: &str) -> DriverKind {
    let lower = Path::new(compiler)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(compiler)
        .to_ascii_lowercase();
    if lower.starts_with("cl") && !lower.contains("clang") {
        return DriverKind::Unsupported;
    }
    if lower.contains("clang") {
        return DriverKind::Clang;
    }
    if (lower == "cc" || lower == "cc.exe") && target_os == "macos" {
        return DriverKind::Clang;
    }
    if lower.contains("gcc") || lower == "cc" || lower == "cc.exe" || lower.ends_with("-cc") {
        return DriverKind::Gcc;
    }
    DriverKind::Unsupported
}

fn sha256_hex_slices(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    let out = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in out {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn cache_dir() -> Option<PathBuf> {
    if std::env::var_os("BUILDC_NO_PCH").is_some() {
        return None;
    }
    let dir = std::env::temp_dir().join("buildc-pch-v25");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

#[cfg(unix)]
fn mark_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o755);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn mark_executable(_path: &Path) {}

fn atomic_copy_executable(src: &Path, dst: &Path, pid: u32, seq: u64) -> bool {
    let tmp = dst.with_extension(format!("{pid}.{seq}.bin.tmp"));
    if fs::copy(src, &tmp).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    mark_executable(&tmp);
    let _ = fs::remove_file(dst);
    if fs::rename(&tmp, dst).is_err() {
        let ok = fs::copy(&tmp, dst).is_ok();
        let _ = fs::remove_file(&tmp);
        if ok {
            mark_executable(dst);
        }
        return ok;
    }
    true
}

/// Attempt fast compilation using a content-addressed binary cache (for pure
/// single-TU builds) plus `-pipe` and a content-hashed GCC `.h.gch` or Clang
/// `.h.pch` precompiled header over the invariant C runtime preamble.
pub(crate) fn try_fast_pch_compile(
    compiler: &str,
    c_file: &Path,
    exe_file: &Path,
    compile_flags: &[&str],
    link_libs: &[String],
) -> bool {
    let driver = detect_driver(compiler, std::env::consts::OS);
    if driver == DriverKind::Unsupported {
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

    let is_massive_c = user_body.len() > 65_536;
    let pch_flags: Vec<&str> = compile_flags
        .iter()
        .copied()
        .filter(|&f| {
            f != "-flto" && (!is_massive_c || (f != "-fipa-pta" && f != "-funroll-loops"))
        })
        .collect();
    let flags_joined = pch_flags.join(" ");
    let libs_joined = link_libs.join(" ");
    let pid = std::process::id();
    let seq = SEQ_COUNTER.fetch_add(1, Ordering::Relaxed);

    let has_external_c = user_body.contains("// buildc-source:");
    let bin_cache_enabled = !has_external_c && std::env::var_os("BUILDC_NO_CACHE").is_none();
    let bin_cache_path = if bin_cache_enabled {
        let bin_key = sha256_hex_slices(&[
            buildlang::VERSION.as_bytes(),
            std::env::consts::OS.as_bytes(),
            std::env::consts::ARCH.as_bytes(),
            compiler.as_bytes(),
            flags_joined.as_bytes(),
            libs_joined.as_bytes(),
            c_src.as_bytes(),
        ]);
        let p = dir.join(format!("bin_{bin_key}.cache"));
        if p.exists() && atomic_copy_executable(&p, exe_file, pid, seq) {
            return true;
        }
        Some(p)
    } else {
        None
    };

    let pch_key = &sha256_hex_slices(&[
        buildlang::VERSION.as_bytes(),
        compiler.as_bytes(),
        flags_joined.as_bytes(),
        preamble.as_bytes(),
    ])[..16];

    let hdr_name = format!("bld_rt_{pch_key}.h");
    let hdr_path = dir.join(&hdr_name);
    let pch_ext = if driver == DriverKind::Clang {
        "pch"
    } else {
        "gch"
    };
    let pch_path = dir.join(format!("{hdr_name}.{pch_ext}"));
    let lock_path = dir.join(format!("bld_rt_{pch_key}.lock"));

    if !pch_path.exists() || !hdr_path.exists() {
        let Ok(mut lock_file) = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        else {
            return false;
        };
        let _ = writeln!(lock_file, "{pid}");
        drop(lock_file);

        let hdr_tmp = dir.join(format!("bld_rt_{pch_key}.{pid}.{seq}.tmp.h"));
        let pch_tmp = dir.join(format!("bld_rt_{pch_key}.{pid}.{seq}.tmp.h.{pch_ext}"));
        let built = fs::write(&hdr_tmp, preamble).is_ok() && {
            let mut pcmd = Command::new(compiler);
            pcmd.arg("-pipe")
                .arg("-x")
                .arg("c-header")
                .arg(&hdr_tmp)
                .arg("-o")
                .arg(&pch_tmp)
                .args(&pch_flags);
            pcmd.output().is_ok_and(|o| o.status.success())
        };
        if built {
            let _ = fs::remove_file(&hdr_path);
            let _ = fs::remove_file(&pch_path);
            let _ = fs::rename(&hdr_tmp, &hdr_path);
            let _ = fs::rename(&pch_tmp, &pch_path);
        } else {
            let _ = fs::remove_file(&hdr_tmp);
            let _ = fs::remove_file(&pch_tmp);
            let _ = fs::remove_file(&lock_path);
            return false;
        }
        let _ = fs::remove_file(&lock_path);
    }

    let body_file = c_file.with_extension(format!("{pid}.{seq}.body.c"));
    if fs::write(&body_file, user_body).is_err() {
        return false;
    }

    let mut cmd = Command::new(compiler);
    cmd.arg("-pipe").arg("-I").arg(&dir);
    if driver == DriverKind::Clang {
        cmd.arg("-include-pch").arg(&pch_path);
    } else {
        cmd.arg("-include").arg(&hdr_name);
    }
    cmd.arg(&body_file)
        .arg("-o")
        .arg(exe_file)
        .args(&pch_flags)
        .args(link_libs);

    let ok = cmd
        .output()
        .is_ok_and(|o| o.status.success() && exe_file.exists());
    let _ = fs::remove_file(&body_file);

    if ok {
        if let Some(cache_p) = bin_cache_path {
            let tmp_cache = dir.join(format!("bin_{pid}_{seq}.cache.tmp"));
            if fs::copy(exe_file, &tmp_cache).is_ok() {
                let _ = fs::rename(&tmp_cache, &cache_p);
                let _ = fs::remove_file(&tmp_cache);
            }
        }
    }
    ok
}
