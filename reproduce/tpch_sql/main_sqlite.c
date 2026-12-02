/* SPDX-FileCopyrightText: 2026 Zain Dana Harper */
/* SPDX-License-Identifier: MIT */
/* Standard TPC-H Analytical SQL (Q1, Q6) + Indexed Point/Range Lookups
 * Stock Upstream SQLite 3 Baseline (C API, zero Python).
 * Identical schema, 5,000 lineitem rows, index, and queries to BuildDB (bdb/db.bld).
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
typedef int (*fn_bind_text)(sqlite3_stmt *, int, const char *, int, void (*)(void *));
typedef int (*fn_step)(sqlite3_stmt *);
typedef int64_t (*fn_col_int64)(sqlite3_stmt *, int);
typedef const unsigned char *(*fn_col_text)(sqlite3_stmt *, int);
typedef int (*fn_reset)(sqlite3_stmt *);
typedef int (*fn_finalize)(sqlite3_stmt *);
typedef int (*fn_close)(sqlite3 *);

static fn_open_v2 p_open_v2;
static fn_exec p_exec;
static fn_prepare_v2 p_prepare_v2;
static fn_bind_int64 p_bind_int64;
static fn_bind_text p_bind_text;
static fn_step p_step;
static fn_col_int64 p_col_int64;
static fn_col_text p_col_text;
static fn_reset p_reset;
static fn_finalize p_finalize;
static fn_close p_close;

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
    p_bind_text = (fn_bind_text)GetProcAddress(m, "sqlite3_bind_text");
    p_step = (fn_step)GetProcAddress(m, "sqlite3_step");
    p_col_int64 = (fn_col_int64)GetProcAddress(m, "sqlite3_column_int64");
    p_col_text = (fn_col_text)GetProcAddress(m, "sqlite3_column_text");
    p_reset = (fn_reset)GetProcAddress(m, "sqlite3_reset");
    p_finalize = (fn_finalize)GetProcAddress(m, "sqlite3_finalize");
    p_close = (fn_close)GetProcAddress(m, "sqlite3_close");
    return p_open_v2 && p_exec && p_prepare_v2 && p_bind_int64 && p_bind_text &&
           p_step && p_col_int64 && p_col_text && p_reset && p_finalize && p_close;
}
#else
extern int sqlite3_open_v2(const char *, sqlite3 **, int, const char *);
extern int sqlite3_exec(sqlite3 *, const char *, int (*)(void *, int, char **, char **), void *, char **);
extern int sqlite3_prepare_v2(sqlite3 *, const char *, int, sqlite3_stmt **, const char **);
extern int sqlite3_bind_int64(sqlite3_stmt *, int, int64_t);
extern int sqlite3_bind_text(sqlite3_stmt *, int, const char *, int, void (*)(void *));
extern int sqlite3_step(sqlite3_stmt *);
extern int64_t sqlite3_column_int64(sqlite3_stmt *, int);
extern const unsigned char *sqlite3_column_text(sqlite3_stmt *, int);
extern int sqlite3_reset(sqlite3_stmt *);
extern int sqlite3_finalize(sqlite3_stmt *);
extern int sqlite3_close(sqlite3 *);

#define p_open_v2 sqlite3_open_v2
#define p_exec sqlite3_exec
#define p_prepare_v2 sqlite3_prepare_v2
#define p_bind_int64 sqlite3_bind_int64
#define p_bind_text sqlite3_bind_text
#define p_step sqlite3_step
#define p_col_int64 sqlite3_column_int64
#define p_col_text sqlite3_column_text
#define p_reset sqlite3_reset
#define p_finalize sqlite3_finalize
#define p_close sqlite3_close
static int load_sqlite(void) { return 1; }
#endif

static const char *flag_name(int64_t code) {
    if (code == 0) return "A_F";
    if (code == 1) return "N_F";
    if (code == 2) return "N_O";
    return "R_F";
}

static void must_exec(sqlite3 *db, const char *sql) {
    char *err = NULL;
    if (p_exec(db, sql, NULL, NULL, &err) != 0) {
        fprintf(stderr, "sqlite exec failed: %s\n", err ? err : sql);
        exit(1);
    }
}

static int do_setup(const char *path) {
    remove(path);
    sqlite3 *db = NULL;
    if (p_open_v2(path, &db, 6, NULL) != 0) return 1;
    must_exec(db, "PRAGMA synchronous=OFF;");
    must_exec(db,
        "CREATE TABLE lineitem (l_orderkey INTEGER PRIMARY KEY, l_quantity INTEGER, "
        "l_extendedprice INTEGER, l_discount INTEGER, l_tax INTEGER, "
        "l_flag TEXT, l_shipdate INTEGER);");
    must_exec(db, "BEGIN;");
    sqlite3_stmt *ins = NULL;
    if (p_prepare_v2(db, "INSERT INTO lineitem VALUES (?, ?, ?, ?, ?, ?, ?)", -1, &ins, NULL) != 0) return 1;

    const int64_t n = 5000, mod_mask = 2147483647LL;
    int64_t seed = 19940101LL;
    for (int64_t i = 0; i < n; i++) {
        int64_t ok = i + 1;
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t qty = 1 + ((seed / 256) % 50);
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t price = qty * (900 + ((seed / 256) % 1200));
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t disc = (seed / 256) % 11;
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t tax = (seed / 256) % 9;
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t fc = (seed / 256) % 4;
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t yr = 1992 + ((seed / 256) % 7);
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t mo = 1 + ((seed / 256) % 12);
        seed = (seed * 1103515245LL + 12345LL) & mod_mask;
        int64_t dy = 1 + ((seed / 256) % 28);
        int64_t ship = yr * 10000 + mo * 100 + dy;

        p_reset(ins);
        p_bind_int64(ins, 1, ok);
        p_bind_int64(ins, 2, qty);
        p_bind_int64(ins, 3, price);
        p_bind_int64(ins, 4, disc);
        p_bind_int64(ins, 5, tax);
        p_bind_text(ins, 6, flag_name(fc), -1, NULL);
        p_bind_int64(ins, 7, ship);
        if (p_step(ins) != 101) return 1;
    }
    p_finalize(ins);
    must_exec(db, "COMMIT;");
    must_exec(db, "CREATE INDEX idx_li_ok ON lineitem (l_orderkey);");
    must_exec(db, "ANALYZE;");
    p_close(db);
    return 0;
}

static int do_query(const char *path) {
    sqlite3 *db = NULL;
    if (p_open_v2(path, &db, 1, NULL) != 0) return 1;

    /* Q6 */
    sqlite3_stmt *s_q6 = NULL;
    const char *q6_sql =
        "SELECT SUM(l_extendedprice * l_discount) FROM lineitem "
        "WHERE l_shipdate >= 19940101 AND l_shipdate < 19950101 "
        "AND l_discount >= 5 AND l_discount <= 7 AND l_quantity < 24";
    if (p_prepare_v2(db, q6_sql, -1, &s_q6, NULL) != 0 || p_step(s_q6) != 100) return 1;
    printf("Q6 %lld\n", (long long)p_col_int64(s_q6, 0));
    p_finalize(s_q6);

    /* Q1 */
    sqlite3_stmt *s_q1 = NULL;
    const char *q1_sql =
        "SELECT l_flag, COUNT(*), SUM(l_quantity), SUM(l_extendedprice) "
        "FROM lineitem WHERE l_shipdate <= 19980902 GROUP BY l_flag ORDER BY l_flag";
    if (p_prepare_v2(db, q1_sql, -1, &s_q1, NULL) != 0) return 1;
    while (p_step(s_q1) == 100) {
        const char *fl = (const char *)p_col_text(s_q1, 0);
        printf("Q1 %s %lld %lld %lld\n", fl ? fl : "?",
               (long long)p_col_int64(s_q1, 1),
               (long long)p_col_int64(s_q1, 2),
               (long long)p_col_int64(s_q1, 3));
    }
    p_finalize(s_q1);

    /* 200 indexed point lookups */
    sqlite3_stmt *s_pt = NULL;
    if (p_prepare_v2(db, "SELECT l_extendedprice, l_quantity FROM lineitem WHERE l_orderkey = ?", -1, &s_pt, NULL) != 0) return 1;
    int64_t pt_sum = 0;
    for (int64_t k = 0; k < 200; k++) {
        int64_t key = 1 + ((k * 7919) % 5000);
        p_reset(s_pt);
        p_bind_int64(s_pt, 1, key);
        if (p_step(s_pt) == 100) pt_sum += p_col_int64(s_pt, 0) + p_col_int64(s_pt, 1);
    }
    p_finalize(s_pt);
    printf("PT %lld\n", (long long)pt_sum);

    /* 20 range aggregations */
    sqlite3_stmt *s_rng = NULL;
    if (p_prepare_v2(db, "SELECT COUNT(*), SUM(l_extendedprice) FROM lineitem WHERE l_orderkey >= ? AND l_orderkey <= ?", -1, &s_rng, NULL) != 0) return 1;
    int64_t rng_cnt = 0, rng_sum = 0;
    for (int64_t r = 0; r < 20; r++) {
        int64_t lo = 1 + r * 200, hi = lo + 250;
        p_reset(s_rng);
        p_bind_int64(s_rng, 1, lo);
        p_bind_int64(s_rng, 2, hi);
        if (p_step(s_rng) == 100) {
            rng_cnt += p_col_int64(s_rng, 0);
            rng_sum += p_col_int64(s_rng, 1);
        }
    }
    p_finalize(s_rng);
    printf("RNG %lld %lld\n", (long long)rng_cnt, (long long)rng_sum);

    p_close(db);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3 || !load_sqlite()) return 2;
    if (strcmp(argv[1], "setup") == 0) return do_setup(argv[2]);
    if (strcmp(argv[1], "query") == 0) return do_query(argv[2]);
    return 2;
}
