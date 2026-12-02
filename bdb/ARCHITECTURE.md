# BuildDB (`qdb`) Architecture (v2.1.0, 2026-12-02)

## Overview

`BuildDB` (`qdb`, `bdb/db.bld`) is an embeddable, deterministic SQL database engine written entirely in BuildLang (`buildc v2.1.0`). It implements DDL, DML, joins, `GROUP BY` / `HAVING`, compound queries (`UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT`), correlated subqueries and `EXISTS`, `PRIMARY KEY` / `UNIQUE` / `NOT NULL` constraints, sorted-array indexes with binary search, `4 KiB` FNV-1a page checksums, append-only WAL crash recovery, `AS OF` time-travel history receipts, a prepared-statement C static library (`bdb/lib`), and an interactive REPL.

## Why Single-File by Design

Although `buildc v2.1.0` supports multi-file modules and `use` imports (`compiler/tests/` and `stdlib/domains/`), `bdb/db.bld` is intentionally maintained as a single self-contained BuildLang source file for zero-dependency compilation, single-artifact auditability, and straightforward embedding into CI gates (`.github/workflows/bdb.yml`) and the independent reproduction suite (`reproduce/tpch_sql/`). Strict section boundaries keep the engine modular internally:

```text
Section                          Purpose
-------------------------------  --------------------------------------------------
 0. PRIMITIVES                   Character classification, FNV-1a, SHA-256 helpers
 1. DATA MODEL                   Flat struct DB, constructor, typed string pool
 2. STORAGE                      Format 2 text + 4 KiB page FNV-1a checksummed I/O
 3. WAL & HISTORY                Append-only WAL, atomic rename+fsync, AS OF log
 4. TOKENIZER                    SQL lexical analysis
 5. PARSER                       Recursive-descent SQL parser + expression tree
 6. EXECUTOR                     DDL, DML, SELECT, aggregates, GROUP BY, JOIN, subqueries
 7. HELPERS                      3-valued NULL logic, LIKE, merge sort, formatting
 8. INDEX & CONSTRAINTS          Sorted-array indexes, typed numeric keys, key map
 9. DISPATCH & ROW API           exec_sql, prepared statements, bdb/lib C ABI
10. REPL & MAIN                  Interactive shell, dot-commands, CLI entrypoint
```

## Core Design

### Flat State Struct and Typed String Pool

All engine state lives in one flat `DB` struct passed by `&mut` reference, with interned strings stored in `d.pool: Vec<String>` (`O(1)` intern and lookup) and cached numeric parses (`sp_kind`, `idx_num`) for cache-friendly binary search on numeric indexes. Tables, columns, rows, and indexes use contiguous parallel arrays.

### Durability, Page Checksums, and Crash Recovery

- **Format 2 storage with `4 KiB` FNV-1a page checksums:** The `.db` header records body length, per-4-KiB-page 32-bit FNV-1a checksums, and a header checksum. Single-byte corruption is caught fail-closed (`0/500` silent corruptions in `bdb/tests/fuzz_qdb_wal.py`).
- **Append-only WAL (`<db_path>.wal`):** Each committed transaction writes a single checksummed `TXID` / `OP` / `COMMIT <fnv32>` record and flushes (`fsync_file`). Uncommitted or torn records are cleanly skipped on replay.
- **Atomic checkpoints:** A checkpoint writes `<db>.tmp`, flushes with `fsync_file`, atomically replaces `<db>` via `rename_file`, and clears the WAL.
- **Time-travel history and receipts (`QDB_HISTORY=1`, `QDB_RECEIPTS=1`):** Appends committed transactions to `<db>.hist`, supports `SELECT ... AS OF <txid>`, and seals every query output with `RECEIPT <txid> <state_sha256> <query_sha256> <result_sha256>`.

## Verified CI Gates (`.github/workflows/bdb.yml` and `reproduce/tpch_sql/`)

Every compiler or database PR builds `qdb` fresh with the checked-out `buildc` and runs:

- **SQL Regression Suite (`bdb/tests/test_qdb.sh`):** `314` passing checks (`0` fail).
- **SQLite Differential Oracle (`bdb/tests/test_qdb_sqlite_oracle.py`):** `2,000 / 2,000` generated queries agree with SQLite.
- **Seeded Power-Cut Fault Injection (`bdb/tests/test_qdb_faults.py`):** `10,000 / 10,000` simulated dropped/torn/reordered power-cut seeds with `0` durability violations and cross-platform Windows/Linux SHA-256 digest parity.
- **WAL & `.db` Damage Fuzzer (`bdb/tests/fuzz_qdb_wal.py`):** `2,000` WAL + `500` `.db` corruption cases with `0` silent wrong answers and planted 1-byte flip detection.
- **Standard TPC-H Q1/Q6 + Indexed Lookups (`reproduce/tpch_sql/`):** Verified row-for-row 3-way SHA-256 agreement across `BuildDB (qdb)`, stock upstream `SQLite 3`, and BuildLang compiled columnar OLAP on identical `lineitem` schema, `5,000` rows, and `idx_li_ok` index.
- **Prepared Row API (`bdb/lib`):** Static C library (`qdb_prepare`, `qdb_bind_int64`, `qdb_step`, `qdb_column_text`, `qdb_reset`, `qdb_finalize`) verified against CLI output and SQLite (`bdb/COMPLETE.md` P25 through P28: `0.55x` to `0.57x` of SQLite's time on 10,000-row prepared point selects, `1.00x` mixed, `1.32x` updates).

## Known Design Tradeoffs (Honest Boundaries)

- Text-serialized `.db` persistence prioritizes human auditability and simple recovery over binary B-tree page density; on full-table analytical SQL scans through the CLI, SQLite's mature C B-tree outperforms `qdb`'s text engine (reported transparently in `reproduce/LATEST_VERIFIED_RESULTS.md`), whereas compiled BuildLang WAND (`reproduce/wand_topk/`) and columnar OLAP (`reproduce/tpch_sql/main.bld`) outperform SQLite significantly.
- Secondary `ORDER BY` over grouped `JOIN`, `DISTINCT` over grouped `JOIN`, and `COUNT(DISTINCT)` over `JOIN` fail closed with explicit diagnostics.
- Full preregistered engineering experiments (`P1..P30`) and raw historical timings are preserved intact in [COMPLETE.md](COMPLETE.md).
