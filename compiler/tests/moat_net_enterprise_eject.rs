// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.

//! End-to-end integration tests for first-party `mod net;`, `mod enterprise;`
//! (including zero-copy PostgreSQL `pgwire` v3.0 & Apache Kafka Produce/Fetch/RecordBatch v2),
//! multi-module `struct`/`Vec<T>`/`~ Effect` graph lifting in `buildc eject`, and binary caching.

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
fn stdlib_enterprise_zero_copy_pgwire_v3_and_kafka_v2_codecs() {
    let dir = scratch("pgwire_kafka_zero_copy");
    let src = dir.join("wire_codecs.bld");
    let code = r#"
mod enterprise;

fn main() ~ Console {
    // 1. RFC 3720 Castagnoli CRC-32C check on "123456789" -> 0xE3069283 (3808858755)
    let mut digits: Vec<u8> = Vec::new();
    let mut d: i64 = 49;
    while d <= 57 {
        digits.push(d as u8);
        d = d + 1;
    }
    let crc_vec: i64 = ent_crc32c_slice(&digits, 0, 9);

    // 2. PostgreSQL pgwire v3.0 Startup + Extended Query Pipeline + Zero-Copy DataRow stream
    let mut usr: Vec<u8> = Vec::new();
    usr.push(97 as u8);
    usr.push(112 as u8);
    usr.push(112 as u8);

    let mut db: Vec<u8> = Vec::new();
    db.push(99 as u8);
    db.push(111 as u8);
    db.push(114 as u8);
    db.push(101 as u8);

    let mut startup: Vec<u8> = Vec::new();
    ent_pg_startup_v3(&mut startup, &usr, &db);
    let proto_v3: i64 = ent_be_get_i32(&startup, 4);

    let mut stmt: Vec<u8> = Vec::new();
    stmt.push(115 as u8);
    stmt.push(49 as u8);

    let mut portal: Vec<u8> = Vec::new();
    portal.push(112 as u8);
    portal.push(49 as u8);

    let mut pipe: Vec<u8> = Vec::new();
    ent_pg_parse_v3(&mut pipe, &stmt, &db);
    ent_pg_bind_i64_v3(&mut pipe, &portal, &stmt, 9876543210);
    ent_pg_execute_v3(&mut pipe, &portal, 100);
    ent_pg_sync_v3(&mut pipe);

    let mut f_cnt: i64 = 0;
    let mut cursor: usize = 0;
    while cursor < pipe.len() && ent_pg_frame_valid(&pipe, cursor) {
        f_cnt = f_cnt + 1;
        cursor = ent_pg_frame_next(&pipe, cursor);
    }

    let mut backend: Vec<u8> = Vec::new();
    ent_pg_datarow_2col(&mut backend, &usr, false, &db);
    let row2_at: usize = backend.len();
    ent_pg_datarow_2col(&mut backend, &db, true, &usr);
    let z_at: usize = backend.len();
    ent_pg_ready_for_query(&mut backend, 73 as u8);

    let c0_len: i64 = ent_pg_datarow_col_len(&backend, 0, 0);
    let c1_off: usize = ent_pg_datarow_col_offset(&backend, 0, 1);
    let c1_b0: i64 = backend[c1_off] as i64;
    let row2_null_len: i64 = ent_pg_datarow_col_len(&backend, row2_at, 1);
    let ready_tag: i64 = ent_pg_frame_tag(&backend, z_at) as i64;

    // 3. Apache Kafka RecordBatch v2 + Produce v3 + Fetch v4 Zero-Copy Verification
    let mut batch: Vec<u8> = Vec::new();
    ent_kafka_record_batch_v2(&mut batch, 4096, 1734567890000, 77, &usr, &digits);

    let mut prod: Vec<u8> = Vec::new();
    ent_kafka_produce_req_v3(&mut prod, 501, &usr, &db, 3, 1, 1500, &batch);
    let prod_ok: bool = ent_kafka_frame_valid(&prod, 0);
    let prod_api: i64 = ent_kafka_frame_api_key(&prod, 0);
    let prod_corr: i64 = ent_kafka_frame_correlation_id(&prod, 0);
    let b_off: usize = ent_kafka_produce_batch_offset(&prod, 0);
    let crc_ok: bool = ent_kafka_batch_verify(&prod, b_off);
    let val_off: usize = ent_kafka_batch_first_val_offset(&prod, b_off);
    let val_len: i64 = ent_kafka_batch_first_val_len(&prod, b_off);
    let first_val_byte: i64 = prod[val_off] as i64;

    // Flip 1 bit inside the embedded Kafka RecordBatch value payload -> CRC-32C must reject
    prod[val_off] = prod[val_off] ^ (1 as u8);
    let crc_tampered: bool = ent_kafka_batch_verify(&prod, b_off);

    let mut fetch_buf: Vec<u8> = Vec::new();
    ent_kafka_fetch_req_v4(&mut fetch_buf, 502, &usr, &db, 3, 4096, 1048576);
    let fetch_ok: bool = ent_kafka_frame_valid(&fetch_buf, 0);
    let fetch_api: i64 = ent_kafka_frame_api_key(&fetch_buf, 0);
    let fetch_corr: i64 = ent_kafka_frame_correlation_id(&fetch_buf, 0);

    println!(
        "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        crc_vec,
        proto_v3,
        f_cnt,
        c0_len,
        c1_b0,
        row2_null_len,
        ready_tag,
        prod_ok,
        prod_api,
        prod_corr,
        crc_ok,
        val_len,
        first_val_byte,
        crc_tampered,
        fetch_ok,
        fetch_api,
        fetch_corr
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

    let lint = buildc(&["lint", src.to_str().unwrap()]);
    assert!(
        lint.status.success(),
        "lint failed: {}",
        String::from_utf8_lossy(&lint.stderr)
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
        "3808858755 196608 4 3 99 -1 90 true 0 501 true 9 49 false true 1 502"
    );
}

#[test]
fn eject_cli_lifts_multi_module_struct_vec_and_effect_graphs() {
    let dir = scratch("eject_multimod_graph");
    let proj = dir.join("enterprise_pipeline");
    fs::create_dir_all(proj.join("models")).unwrap();
    fs::create_dir_all(proj.join("storage")).unwrap();
    fs::create_dir_all(proj.join("service")).unwrap();

    let models_bld = r#"
struct RecordHeader {
    tenant_id: i64,
    shard: i64,
}

struct WalBatch {
    header: RecordHeader,
    offsets: Vec<i64>,
    wire_bytes: Vec<u8>,
    sealed: bool,
}

fn batch_wire_len(batch: &WalBatch) -> usize {
    return batch.wire_bytes.len();
}
"#;

    let storage_bld = r#"
mod types;

fn append_wal_offset(batch: &mut WalBatch, next_offset: i64) -> usize ~ FileSystem, BuildDB {
    batch.offsets.push(next_offset);
    return batch.offsets.len();
}

fn compute_fee_bps(notional: i64, tier_bps: i64) -> i64 ~ BuildDB {
    let raw: i64 = notional * tier_bps / 10000;
    if raw < 25 {
        return 25;
    }
    return raw;
}
"#;

    let service_bld = r#"
mod types;
mod wal;

fn route_and_append(batch: &mut WalBatch, next_offset: i64, notional: i64) -> i64 ~ Network {
    let count: usize = append_wal_offset(batch, next_offset);
    return compute_fee_bps(notional + (count as i64), 35);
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

    fs::write(proj.join("models").join("types.bld"), models_bld).unwrap();
    fs::write(proj.join("storage").join("wal.bld"), storage_bld).unwrap();
    fs::write(proj.join("service").join("ingest.bld"), service_bld).unwrap();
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
    assert_eq!(receipt["module_count"], 3);
    assert_eq!(receipt["lifted_struct_count"], 2);
    assert_eq!(receipt["lifted_function_count"], 5);
    assert_eq!(receipt["exported_tabular_rows"], 2);
    assert_eq!(receipt["compiled_rust_parity_verified"], true);

    let topo = receipt["module_graph"]["topological_order"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    let pos_types = topo.iter().position(|&m| m == "models::types").unwrap();
    let pos_wal = topo.iter().position(|&m| m == "storage::wal").unwrap();
    let pos_ingest = topo.iter().position(|&m| m == "service::ingest").unwrap();
    assert!(pos_types < pos_wal && pos_wal < pos_ingest);

    let structs = receipt["structs"].as_array().unwrap();
    assert_eq!(structs[0]["name"], "RecordHeader");
    assert_eq!(structs[1]["name"], "WalBatch");
    assert_eq!(
        structs[1]["vec_fields"],
        serde_json::json!(["offsets", "wire_bytes"])
    );

    assert_eq!(
        receipt["effect_graph"]["unique_effects"],
        serde_json::json!(["BuildDB", "FileSystem", "Network"])
    );
    let fn_nodes = receipt["effect_graph"]["functions"].as_array().unwrap();
    let route_node = fn_nodes
        .iter()
        .find(|n| n["function"] == "route_and_append")
        .expect("route_and_append in effect_graph");
    assert_eq!(
        route_node["declared_effects"],
        serde_json::json!(["Network"])
    );
    assert_eq!(
        route_node["transitive_effects"],
        serde_json::json!(["BuildDB", "FileSystem", "Network"])
    );

    for expected_file in [
        "standalone.h",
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

    let c_hdr = fs::read_to_string(out_bundle.join("standalone.h")).unwrap();
    assert!(c_hdr.contains("typedef struct RecordHeader"));
    assert!(c_hdr.contains("typedef struct WalBatch"));
    assert!(c_hdr.contains("bl_vec_i64_t offsets;"));
    assert!(c_hdr.contains("typedef struct BlCap_BuildDB"));

    let wit_text = fs::read_to_string(out_bundle.join("interface.wit")).unwrap();
    assert!(wit_text.contains("record wal-batch"));
    assert!(wit_text.contains("offsets: list<s64>"));
    assert!(wit_text.contains("import capability-build-db;"));

    let openapi_text = fs::read_to_string(out_bundle.join("openapi.json")).unwrap();
    assert!(openapi_text.contains("\"#/components/schemas/RecordHeader\""));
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

    let exe1 = dir.join("out1.exe");
    let exe2 = dir.join("out2.exe");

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

#[test]
fn concise_kernel_syntax_and_freestanding_cli_o3() {
    let dir = scratch("concise_freestanding_o3");
    let src = dir.join("concise_suite.bld");
    let code = concat!(
        "fn q0(n){x:=n v:=0 while x>0 {x/=5 v+=x} v}\n",
        "fn q1(&s){size:=#s table:=[0;257] v:=0 i:=0 ",
        "while i<size {b:=s[i] table[b]++ if i>0 v+=b-s[i-1] i++} ",
        "v+table[97]*1000}\n",
        "fn main() ~ Console + Environment {\n",
        "    c := args_count()\n",
        "    if c < 3 {\n",
        "        return;\n",
        "    }\n",
        "    n := args_get(1).parse_int()\n",
        "    let s: String = args_get(2);\n",
        "    println!(\"{} {}\", q0(n), q1(&s));\n",
        "}\n",
    );
    fs::write(&src, code).unwrap();

    let fmt_chk = buildc(&["fmt", "--check", src.to_str().unwrap()]);
    assert!(
        fmt_chk.status.success(),
        "fmt --check failed: {}",
        String::from_utf8_lossy(&fmt_chk.stderr)
    );

    let bin_name = if cfg!(windows) {
        "concise_suite.exe"
    } else {
        "concise_suite"
    };
    let exe = dir.join(bin_name);
    let comp = buildc(&[
        src.to_str().unwrap(),
        "-O",
        "3",
        "-o",
        exe.to_str().unwrap(),
    ]);
    assert!(
        comp.status.success(),
        "O3 compile failed: {}",
        String::from_utf8_lossy(&comp.stderr)
    );

    let run = Command::new(&exe).args(["100", "aza"]).output().unwrap();
    assert!(
        run.status.success(),
        "binary failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "24 2000");
}
