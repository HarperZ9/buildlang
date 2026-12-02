/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Independent Reproduction Benchmark 5: Stock Upstream SQLite3 Baseline (C API, zero Python)
 *
 * Usage:
 *   wand_sqlite setup <db_path>   Builds 209,838 postings + covering index + ANALYZE (untimed)
 *   wand_sqlite query <db_path>   Runs 400 prepared 3-term top-10 queries (read-only)
 *
 * Links directly against stock libsqlite3 (-lsqlite3 on Linux/macOS) or loads
 * stock sqlite3.dll / winsqlite3.dll on Windows. Produces bit-identical output
 * to main.bld, main.c, and main.rs: "209838 1754245431".
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct sqlite3 sqlite3;
typedef struct sqlite3_stmt sqlite3_stmt;

#ifdef _WIN32
#include <windows.h>
typedef int (*fn_open_v2)(const char *, sqlite3 **, int, const char *);
typedef int (*fn_exec)(sqlite3 *, const char *, int (*)(void *, int, char **, char **), void *, char **);
typedef int (*fn_prepare_v2)(sqlite3 *, const char *, int, sqlite3_stmt **, const char **);
typedef int (*fn_bind_int64)(sqlite3_stmt *, int, int64_t);
typedef int (*fn_step)(sqlite3_stmt *);
typedef int64_t (*fn_col_int64)(sqlite3_stmt *, int);
typedef int (*fn_reset)(sqlite3_stmt *);
typedef int (*fn_finalize)(sqlite3_stmt *);
typedef int (*fn_close)(sqlite3 *);
typedef const char *(*fn_libversion)(void);

static fn_open_v2 p_open_v2;
static fn_exec p_exec;
static fn_prepare_v2 p_prepare_v2;
static fn_bind_int64 p_bind_int64;
static fn_step p_step;
static fn_col_int64 p_col_int64;
static fn_reset p_reset;
static fn_finalize p_finalize;
static fn_close p_close;
static fn_libversion p_libversion;

static int load_sqlite(void) {
    HMODULE m = NULL;
    const char *env_dll = getenv("SQLITE3_DLL");
    if (env_dll && env_dll[0]) m = LoadLibraryA(env_dll);
    if (!m) m = LoadLibraryA("winsqlite3.dll");
    if (!m) m = LoadLibraryA("libsqlite3-0.dll");
    if (!m) m = LoadLibraryA("sqlite3.dll");
    if (!m) return 0;
    p_open_v2 = (fn_open_v2)GetProcAddress(m, "sqlite3_open_v2");
    p_exec = (fn_exec)GetProcAddress(m, "sqlite3_exec");
    p_prepare_v2 = (fn_prepare_v2)GetProcAddress(m, "sqlite3_prepare_v2");
    p_bind_int64 = (fn_bind_int64)GetProcAddress(m, "sqlite3_bind_int64");
    p_step = (fn_step)GetProcAddress(m, "sqlite3_step");
    p_col_int64 = (fn_col_int64)GetProcAddress(m, "sqlite3_column_int64");
    p_reset = (fn_reset)GetProcAddress(m, "sqlite3_reset");
    p_finalize = (fn_finalize)GetProcAddress(m, "sqlite3_finalize");
    p_close = (fn_close)GetProcAddress(m, "sqlite3_close");
    p_libversion = (fn_libversion)GetProcAddress(m, "sqlite3_libversion");
    return p_open_v2 && p_exec && p_prepare_v2 && p_bind_int64 &&
           p_step && p_col_int64 && p_reset && p_finalize && p_close && p_libversion;
}
#else
extern int sqlite3_open_v2(const char *, sqlite3 **, int, const char *);
extern int sqlite3_exec(sqlite3 *, const char *, int (*)(void *, int, char **, char **), void *, char **);
extern int sqlite3_prepare_v2(sqlite3 *, const char *, int, sqlite3_stmt **, const char **);
extern int sqlite3_bind_int64(sqlite3_stmt *, int, int64_t);
extern int sqlite3_step(sqlite3_stmt *);
extern int64_t sqlite3_column_int64(sqlite3_stmt *, int);
extern int sqlite3_reset(sqlite3_stmt *);
extern int sqlite3_finalize(sqlite3_stmt *);
extern int sqlite3_close(sqlite3 *);
extern const char *sqlite3_libversion(void);

#define p_open_v2 sqlite3_open_v2
#define p_exec sqlite3_exec
#define p_prepare_v2 sqlite3_prepare_v2
#define p_bind_int64 sqlite3_bind_int64
#define p_step sqlite3_step
#define p_col_int64 sqlite3_column_int64
#define p_reset sqlite3_reset
#define p_finalize sqlite3_finalize
#define p_close sqlite3_close
#define p_libversion sqlite3_libversion
static int load_sqlite(void) { return 1; }
#endif

static void must_exec(sqlite3 *db, const char *sql) {
    char *err = NULL;
    if (p_exec(db, sql, NULL, NULL, &err) != 0) {
        fprintf(stderr, "sqlite exec error: %s\n", err ? err : sql);
        exit(1);
    }
}

static int do_setup(const char *path) {
    remove(path);
    sqlite3 *db = NULL;
    /* SQLITE_OPEN_READWRITE (2) | SQLITE_OPEN_CREATE (4) */
    if (p_open_v2(path, &db, 6, NULL) != 0) {
        fprintf(stderr, "failed to create sqlite db: %s\n", path);
        return 1;
    }
    must_exec(db, "PRAGMA synchronous=OFF;");
    must_exec(db, "CREATE TABLE postings (term_id INTEGER NOT NULL, doc_id INTEGER NOT NULL, weight INTEGER NOT NULL);");
    must_exec(db, "BEGIN;");
    sqlite3_stmt *ins = NULL;
    if (p_prepare_v2(db, "INSERT INTO postings VALUES (?, ?, ?)", -1, &ins, NULL) != 0) {
        fprintf(stderr, "prepare insert failed\n");
        return 1;
    }
    const int64_t num_terms = 128, num_docs = 20000, mod_mask = 2147483647LL;
    int64_t seed = 314159265LL;
    for (int64_t t = 0; t < num_terms; t++) {
        int64_t base_step = 4 + (t % 32) * 2;
        int64_t doc = t % 7;
        while (doc < num_docs) {
            seed = (seed * 1103515245LL + 12345LL) & mod_mask;
            int64_t w = 1 + ((seed / 256) % 64);
            p_reset(ins);
            p_bind_int64(ins, 1, t);
            p_bind_int64(ins, 2, doc);
            p_bind_int64(ins, 3, w);
            if (p_step(ins) != 101) {
                fprintf(stderr, "insert step failed\n");
                return 1;
            }
            seed = (seed * 1103515245LL + 12345LL) & mod_mask;
            doc += 1 + (seed % base_step);
        }
    }
    p_finalize(ins);
    must_exec(db, "COMMIT;");
    must_exec(db, "CREATE INDEX idx_tdw ON postings(term_id, doc_id, weight);");
    must_exec(db, "ANALYZE;");
    p_close(db);
    return 0;
}

static int do_query(const char *path) {
    sqlite3 *db = NULL;
    /* SQLITE_OPEN_READONLY = 1 */
    if (p_open_v2(path, &db, 1, NULL) != 0) {
        fprintf(stderr, "failed to open sqlite db read-only: %s\n", path);
        return 1;
    }
    sqlite3_stmt *cnt = NULL;
    if (p_prepare_v2(db, "SELECT COUNT(*) FROM postings", -1, &cnt, NULL) != 0 || p_step(cnt) != 100) {
        fprintf(stderr, "count query failed\n");
        return 1;
    }
    int64_t total_postings = p_col_int64(cnt, 0);
    p_finalize(cnt);

    const char *sql =
        "SELECT doc_id, SUM(weight) AS sc "
        "FROM postings WHERE term_id IN (?, ?, ?) "
        "GROUP BY doc_id ORDER BY sc DESC, doc_id ASC LIMIT 10";
    sqlite3_stmt *stmt = NULL;
    if (p_prepare_v2(db, sql, -1, &stmt, NULL) != 0) {
        fprintf(stderr, "prepare query failed\n");
        return 1;
    }

    const int64_t num_terms = 128, mod_mask = 2147483647LL;
    int64_t q_seed = 271828182LL;
    int64_t checksum = 0;
    for (int64_t q = 0; q < 400; q++) {
        q_seed = (q_seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t t0 = (q_seed / 256) % num_terms;
        q_seed = (q_seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t t1 = (q_seed / 256) % num_terms;
        if (t1 == t0) t1 = (t1 + 1) % num_terms;
        q_seed = (q_seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t t2 = (q_seed / 256) % num_terms;
        while (t2 == t0 || t2 == t1) t2 = (t2 + 1) % num_terms;

        p_reset(stmt);
        p_bind_int64(stmt, 1, t0);
        p_bind_int64(stmt, 2, t1);
        p_bind_int64(stmt, 3, t2);
        while (p_step(stmt) == 100) {
            int64_t doc_id = p_col_int64(stmt, 0);
            int64_t sc = p_col_int64(stmt, 1);
            checksum = (checksum * 31 + doc_id * 131 + sc) & mod_mask;
        }
    }
    p_finalize(stmt);
    p_close(db);
    printf("%lld %lld\n", (long long)total_postings, (long long)checksum);
    return 0;
}

int main(int argc, char **argv) {
    if (!load_sqlite()) {
        fprintf(stderr, "failed to load stock sqlite3 library\n");
        return 3;
    }
    if (argc == 2 && strcmp(argv[1], "--version") == 0) {
        printf("%s\n", p_libversion());
        return 0;
    }
    if (argc < 3) {
        fprintf(stderr, "usage: wand_sqlite <setup|query> <db_path>\n");
        return 2;
    }
    if (strcmp(argv[1], "setup") == 0) return do_setup(argv[2]);
    if (strcmp(argv[1], "query") == 0) return do_query(argv[2]);
    fprintf(stderr, "unknown mode: %s\n", argv[1]);
    return 2;
}
