// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.

//! End-to-end integration tests for first-party `mod net;`, `mod enterprise;`,
//! `buildc eject` zero-lock-in exit bundles, and content-addressed binary caching.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn buildc(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_buildc"))
        .args(args)
        .output()
        .expect("buildc runs")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("moat-v211-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn stdlib_net_and_enterprise_end_to_end_check_and_run() {
    let dir = scratch("stdlib_net_ent");
    let src = dir.join("app.bld");
    let code = r#"
mod net;
mod enterprise;

fn main() ~ Console {
    let zz_neg: i64 = net_zigzag_encode(-42);
    let zz_dec: i64 = net_zigzag_decode(zz_neg);

    let mut vbuf: Vec<u8> = Vec::new();
    net_put_varint(&mut vbuf, 300);
    let v_val: i64 = net_get_varint_val(&vbuf, 0);

    let mut payload: Vec<u8> = Vec::new();
    payload.push(10 as u8);
    payload.push(20 as u8);
    payload.push(30 as u8);

    let mut pkt: Vec<u8> = Vec::new();
    net_frame_packet(&mut pkt, 3 as u8, 777, &payload);
    let ok_orig: bool = net_verify_packet(&pkt);
    let ch: u8 = net_extract_channel(&pkt);
    let seq_extracted: i64 = net_extract_seq(&pkt);
    pkt[5] = pkt[5] ^ (1 as u8);
    let ok_tampered: bool = net_verify_packet(&pkt);

    let mut hi: i64 = 0;
    let mut mask: i64 = 0;
    let r1: bool = net_replay_check(hi, mask, 10);
    mask = net_replay_next_mask(hi, mask, 10);
    hi = net_replay_next_high(hi, 10);
    let r_dup: bool = net_replay_check(hi, mask, 10);
    let r_ooo: bool = net_replay_check(hi, mask, 7);

    let srtt: i64 = net_rtt_srtt_q16(16 * 65536, 24 * 65536);
    let rvar: i64 = net_rtt_var_q16(16 * 65536, 4 * 65536, 24 * 65536);
    let rto: i64 = net_rto_ms_q16(srtt, rvar);
    let cwnd: i64 = net_bbr_cwnd_bytes(10000000, 20 * 65536, 256);

    let mut prev: Vec<i64> = Vec::new();
    let mut curr: Vec<i64> = Vec::new();
    let mut recv: Vec<i64> = Vec::new();
    let mut k: usize = 0;
    while k < 16 {
        prev.push((k as i64) * 10);
        curr.push((k as i64) * 10);
        recv.push((k as i64) * 10);
        k = k + 1;
    }
    curr[3] = 9999;
    curr[12] = 7777;
    let mut delta: Vec<i64> = Vec::new();
    net_delta_encode_i64(&mut delta, &prev, &curr);
    net_delta_apply_i64(&mut recv, &delta);
    let w_curr: i64 = net_state_witness64(&curr);
    let w_recv: i64 = net_state_witness64(&recv);

    let aligned: usize = ent_align64(130);
    let mut bmap: Vec<u8> = Vec::new();
    bmap.push(0 as u8);
    bmap.push(0 as u8);
    ent_bitmap_set_valid(&mut bmap, 1);
    ent_bitmap_set_valid(&mut bmap, 9);
    ent_bitmap_set_valid(&mut bmap, 14);
    ent_bitmap_set_null(&mut bmap, 9);
    let valid_cnt: usize = ent_bitmap_valid_count(&bmap, 16);

    let mut resp: Vec<u8> = Vec::new();
    ent_resp_int(&mut resp, -98765);
    let parsed_int: i64 = ent_resp_parse_int(&resp, 0);

    let shard: i64 = ent_jump_consistent_hash(424242, 16);

    let mut b64: Vec<u8> = Vec::new();
    ent_base64url_encode(&mut b64, &payload);

    println!(
        "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        zz_dec,
        v_val,
        ok_orig,
        ch as i64,
        seq_extracted,
        ok_tampered,
        r1,
        r_dup,
        r_ooo,
        rto > srtt,
        cwnd,
        w_curr == w_recv,
        aligned,
        valid_cnt,
        parsed_int,
        shard >= 0 && shard < 16 && b64.len() == 4
    );
}
"#;
    fs::write(&src, code).unwrap();

    let chk = buildc(&["check", "--strict-ownership", src.to_str().unwrap()]);
    assert!(
        chk.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&chk.stderr)
    );

    let run = buildc(&["run", src.to_str().unwrap()]);
    assert!(
        run.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout).trim().to_string();
    assert_eq!(
        stdout,
        "-42 300 true 3 777 false true false true true 200000 true 192 2 -98765 true"
    );
}

#[test]
fn eject_cli_emits_verified_zero_lock_in_polyglot_and_sql_bundle() {
    let dir = scratch("eject_bundle_test");
    let proj = dir.join("input_service");
    fs::create_dir_all(&proj).unwrap();

    let bld_code = r#"
fn compute_fee_bps(notional: i64, tier_bps: i64) -> i64 {
    let raw: i64 = (notional * tier_bps) / 10000;
    if raw < 25 {
        return 25;
    }
    return raw;
}

fn clamp_credit_window(exposure: i64, limit: i64) -> i64 {
    if exposure > limit {
        return limit;
    }
    if exposure < 0 {
        return 0;
    }
    return exposure;
}
"#;
    fs::write(proj.join("pricing.bld"), bld_code).unwrap();
    fs::write(
        proj.join("accounts.tsv"),
        "account_id\ttier_bps\tstatus\n1001\t35\tactive\n1002\t20\tstandby\n",
    )
    .unwrap();

    let out_bundle = dir.join("clean_exit");
    let res = buildc(&[
        "eject",
        proj.to_str().unwrap(),
        "-o",
        out_bundle.to_str().unwrap(),
        "--targets",
        "c,rust,go,python,ts",
        "--verify-compile",
        "--json",
    ]);
    assert!(
        res.status.success(),
        "eject failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );

    let receipt: Value =
        serde_json::from_slice(&res.stdout).expect("valid buildlang.eject-receipt/v1 JSON");
    assert_eq!(receipt["schema"], "buildlang.eject-receipt/v1");
    assert_eq!(receipt["zero_lock_in_verified"], true);
    assert_eq!(receipt["parity_verified"], true);
    assert_eq!(receipt["lifted_function_count"], 2);
    assert_eq!(receipt["exported_tabular_rows"], 2);
    assert_eq!(receipt["compiled_rust_parity_verified"], true);

    for expected_file in [
        "standalone.c",
        "Makefile",
        "standalone.rs",
        "standalone.go",
        "standalone.py",
        "standalone.ts",
        "interface.wit",
        "openapi.json",
        "dataset.sql",
        "dataset.jsonl",
        "eject_receipt.json",
    ] {
        let p = out_bundle.join(expected_file);
        assert!(p.exists(), "missing expected ejected file {expected_file}");
        assert!(
            fs::metadata(&p).unwrap().len() > 0,
            "empty ejected file {expected_file}"
        );
    }

    let sql_text = fs::read_to_string(out_bundle.join("dataset.sql")).unwrap();
    assert!(sql_text.contains("CREATE TABLE IF NOT EXISTS \"accounts\""));
    assert!(sql_text.contains("INSERT INTO \"accounts\""));

    let wit_text = fs::read_to_string(out_bundle.join("interface.wit")).unwrap();
    assert!(wit_text.contains("compute-fee-bps: func("));
}

#[test]
fn binary_cache_cold_and_warm_produce_identical_execution() {
    let dir = scratch("bincache_parity");
    let src = dir.join("calc.bld");
    fs::write(
        &src,
        "fn main() ~ Console {\n    let x: i64 = 12345 * 6789;\n    println!(\"{}\", x);\n}\n",
    )
    .unwrap();

    let exe1 = dir.join(if cfg!(windows) { "out1.exe" } else { "out1" });
    let exe2 = dir.join(if cfg!(windows) { "out2.exe" } else { "out2" });

    let c1 = buildc(&[
        src.to_str().unwrap(),
        "-O",
        "2",
        "-o",
        exe1.to_str().unwrap(),
    ]);
    assert!(
        c1.status.success(),
        "{}",
        String::from_utf8_lossy(&c1.stderr)
    );
    let c2 = buildc(&[
        src.to_str().unwrap(),
        "-O",
        "2",
        "-o",
        exe2.to_str().unwrap(),
    ]);
    assert!(
        c2.status.success(),
        "{}",
        String::from_utf8_lossy(&c2.stderr)
    );

    let r1 = Command::new(&exe1).output().unwrap();
    let r2 = Command::new(&exe2).output().unwrap();
    assert!(r1.status.success() && r2.status.success());
    assert_eq!(r1.stdout, r2.stdout);
    assert_eq!(String::from_utf8_lossy(&r1.stdout).trim(), "83810205");
}
