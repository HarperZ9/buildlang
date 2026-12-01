import sqlite3
import sys
from pathlib import Path


def build_db(db_path: Path) -> None:
    if db_path.exists():
        db_path.unlink()
    conn = sqlite3.connect(str(db_path))
    cur = conn.cursor()
    cur.execute("CREATE TABLE postings (term_id INTEGER NOT NULL, doc_id INTEGER NOT NULL, weight INTEGER NOT NULL)")
    num_terms = 128
    num_docs = 20000
    mod_mask = 2147483647
    seed = 314159265
    rows = []
    for t in range(num_terms):
        base_step = 4 + (t % 32) * 2
        doc = t % 7
        while doc < num_docs:
            seed = (seed * 1103515245 + 12345) & mod_mask
            w = 1 + ((seed >> 8) % 64)
            rows.append((t, doc, w))
            seed = (seed * 1103515245 + 12345) & mod_mask
            step = 1 + (seed % base_step)
            doc += step
    cur.executemany("INSERT INTO postings VALUES (?, ?, ?)", rows)
    cur.execute("CREATE INDEX idx_tdw ON postings(term_id, doc_id, weight)")
    cur.execute("ANALYZE")
    conn.commit()
    conn.close()


def run_queries(db_path: Path) -> None:
    conn = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True)
    cur = conn.cursor()
    total_postings = cur.execute("SELECT COUNT(*) FROM postings").fetchone()[0]
    num_terms = 128
    mod_mask = 2147483647
    q_seed = 271828182
    checksum = 0
    sql = (
        "SELECT doc_id, SUM(weight) AS sc "
        "FROM postings WHERE term_id IN (?, ?, ?) "
        "GROUP BY doc_id ORDER BY sc DESC, doc_id ASC LIMIT 10"
    )
    for _ in range(400):
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask
        t0 = (q_seed >> 8) % num_terms
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask
        t1 = (q_seed >> 8) % num_terms
        if t1 == t0:
            t1 = (t1 + 1) % num_terms
        q_seed = (q_seed * 1103515245 + 12345) & mod_mask
        t2 = (q_seed >> 8) % num_terms
        while t2 == t0 or t2 == t1:
            t2 = (t2 + 1) % num_terms
        for doc_id, sc in cur.execute(sql, (t0, t1, t2)):
            checksum = (checksum * 31 + doc_id * 131 + sc) & mod_mask
    conn.close()
    print(f"{total_postings} {checksum}")


if __name__ == "__main__":
    db = Path(sys.argv[2])
    if sys.argv[1] == "setup":
        build_db(db)
    else:
        run_queries(db)
