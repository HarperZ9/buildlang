"""Reproducible Cross-Language 15-Category Benchmark Suite for BuildLang 2.0.0.

Executes 15 programming-domain categories (14 timed functional lanes + Lane 7 Determinism/Footprint):
  1. Systems / FSM & Contract Audit (BuildLang, C, Rust, Node.js, Python)
  2. Numeric / 0-ULP Q16.16 Math (BuildLang, C, Rust, Node.js, Python)
  3. Data / BuildDB / WAND Top-K Retrieval (BuildLang, SQLite3, Node.js, Python)
  4. Cryptography / PQC ML-KEM q=3329 n=256 NTT/INTT (BuildLang, C, Rust, Node.js, Python)
  5. Rendering / 8-Quad Octa-Hull Culling + SDF CSG (BuildLang, C, Rust, Node.js, Python)
  6. AI / Zero-FP-Multiply Ternary Shift-Add MatVec (BuildLang, C, Rust, Node.js, Python)
  7. Determinism, Superopt & Binary Footprint (all 14 BuildLang kernels vs Rust & C)
  8. Lock-Free Systems / SPSC DMA Ring-Buffer (BuildLang, C, Rust, Node.js, Python)
  9. LZ4/XXH32 Compression & Magic-Byte Parsing (BuildLang, C, Rust, Node.js, Python)
 10. Real-Time Audio DSP Biquad / Modal Bank (BuildLang, C, Rust, Node.js, Python)
 11. Symplectic / Multigrid Physics + FWHT (BuildLang, C, Rust, Node.js, Python)
 12. Ozaki-II RNS-CRT Exact Linear Algebra (BuildLang, C, Rust, Node.js, Python)
 13. Tropical Graph / All-Pairs Shortest-Path (BuildLang, C, Rust, Node.js, Python)
 14. Hybrid Voxel + Polygon Ray-March & Octa-Impostor (BuildLang, C, Rust, Node.js, Python)
 15. Bit-Packed VSA / Kanerva SDM ML (BuildLang, C, Rust, Node.js, Python)

Usage:
  python run_benchmarks.py [--warmup 2] [--runs 11]
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import platform
import random
import statistics
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
BUILD_DIR = HERE / "build"

LANES = [
    {
        "id": "lane1_fsm_audit",
        "title": "Lane 1: Systems / FSM & Contract Audit",
        "workload_desc": "4,000,000 deterministic 8-state protocol FSM + contract invariant events",
        "ops": 4_000_000,
        "unit": "events/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane2_q16_math",
        "title": "Lane 2: Numeric / 0-ULP Q16.16 Math",
        "workload_desc": "500,000 x 4 Q16.16 fixed-point ops (exp2, sin, atan2, rsqrt; 2,000,000 total calls)",
        "ops": 2_000_000,
        "unit": "math-ops/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane3_wand_retrieval",
        "title": "Lane 3: Data / BuildDB / WAND Top-K Retrieval",
        "workload_desc": "400 3-term top-10 queries over 209,838 postings (128 terms, 20,000 docs)",
        "ops": 400,
        "unit": "queries/s",
        "langs": ["buildlang", "sqlite3", "nodejs", "python"],
    },
    {
        "id": "lane4_pqc_ntt",
        "title": "Lane 4: Cryptography / PQC ML-KEM NTT/INTT",
        "workload_desc": "2,000 ML-KEM (q=3329, n=256) forward NTT + inverse INTT roundtrips with verification",
        "ops": 2_000,
        "unit": "roundtrips/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane5_sdf_octahull",
        "title": "Lane 5: Rendering / 8-Quad Octa-Hull + SDF CSG",
        "workload_desc": "500,000 3D Q16.16 octa-hull culling + smooth-min CSG SDF evaluations",
        "ops": 500_000,
        "unit": "samples/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane6_ternary_matvec",
        "title": "Lane 6: AI / Ternary Shift-Add MatVec (Mamba-2)",
        "workload_desc": "400 recurrent steps x 256x256 2-bit packed ternary shift-add matvec (26.2M MACs)",
        "ops": 400 * 256 * 256,
        "unit": "ternary-ops/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane8_lockfree_ring",
        "title": "Lane 8: Lock-Free Systems / SPSC Ring-Buffer",
        "workload_desc": "1,000,000 bursty push/pop cycles (~4.5M ops) over 4096-slot lock-free SPSC DMA ring",
        "ops": 4_500_000,
        "unit": "ring-ops/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane9_lz4_xxh32_parse",
        "title": "Lane 9: Compression & Parsing / LZ4 + Checksum + Magic Sniff",
        "workload_desc": "32 x 16,384-byte blocks (524,288 bytes) LZ4 hash-table match scan + rolling hash + magic sniff",
        "ops": 524_288,
        "unit": "bytes/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane10_audio_dsp_bank",
        "title": "Lane 10: Real-Time Audio DSP / Biquad + Modal Bank",
        "workload_desc": "48,000 samples (1s @ 48kHz) x 8-channel Q16.16 DF-II biquad + Navier-plate modal bank (384k ticks)",
        "ops": 48_000 * 8,
        "unit": "filter-ticks/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane11_symplectic_multigrid",
        "title": "Lane 11: Physics / Symplectic Verlet + RG Multigrid + FWHT",
        "workload_desc": "2,000 Stormer-Verlet steps x 256 oscillators (512k particle-steps) + 64 RG Multigrid sweeps + FWHT",
        "ops": 512_000,
        "unit": "particle-steps/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane12_ozaki_rns_linalg",
        "title": "Lane 12: Exact Linear Algebra / Ozaki-II RNS-CRT MatMul",
        "workload_desc": "12 rounds x 48x48 exact 3-modulus RNS-CRT matrix multiply (1,327,104 RNS MACs + Garner CRT)",
        "ops": 12 * 48 * 48 * 48,
        "unit": "rns-macs/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane13_tropical_graph",
        "title": "Lane 13: Graph / Tropical Min-Plus Shortest-Path",
        "workload_desc": "128-node dense directed graph tropical (min, +) Floyd-Warshall closure (2,097,152 relaxations)",
        "ops": 128 * 128 * 128,
        "unit": "relaxations/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane14_hybrid_voxel_ray",
        "title": "Lane 14: Hybrid Rendering / Voxel+Polygon Ray-March + Octa-Impostor",
        "workload_desc": "200,000 Q16.16 rays against SVO voxel + BVH polygon slabs + 8-strip octahedral encoding",
        "ops": 200_000,
        "unit": "rays/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
    {
        "id": "lane15_vsa_sdm_ml",
        "title": "Lane 15: Hyperdimensional ML / Bit-Packed VSA & Kanerva SDM",
        "workload_desc": "256 queries x 256 hard locations x 512-bit SWAR popcount Hamming search (1,048,576 popcounts)",
        "ops": 256 * 256 * 16,
        "unit": "swar-popcnts/s",
        "langs": ["buildlang", "c", "rust", "nodejs", "python"],
    },
]


def run_cmd(cmd: list[str]) -> tuple[int, str, str]:
    p = subprocess.run(cmd, capture_output=True, text=True)
    return p.returncode, p.stdout, p.stderr


def get_version(cmd: list[str]) -> str:
    rc, out, err = run_cmd(cmd)
    text = (out or err).strip().splitlines()
    return text[0].strip() if rc == 0 and text else "unknown"


def get_cpu_name() -> str:
    if os.name == "nt":
        rc, out, _ = run_cmd(
            ["powershell", "-NoProfile", "-Command", "(Get-CimInstance Win32_Processor).Name"]
        )
        if rc == 0 and out.strip():
            return out.strip().splitlines()[0].strip()
    return platform.processor() or "unknown"


def percentile(sorted_vals: list[float], p: float) -> float:
    if not sorted_vals:
        return 0.0
    k = (len(sorted_vals) - 1) * p
    f = math.floor(k)
    c = math.ceil(k)
    if f == c:
        return sorted_vals[int(k)]
    return sorted_vals[f] * (c - k) + sorted_vals[c] * (k - f)


def compile_lane(lane: dict[str, Any]) -> tuple[dict[str, list[str]], dict[str, int], dict[str, Any]]:
    lid = lane["id"]
    ldir = HERE / lid
    cmds: dict[str, list[str]] = {}
    bins: dict[str, int] = {}
    meta: dict[str, Any] = {}
    exe_ext = ".exe" if os.name == "nt" else ""

    if "buildlang" in lane["langs"]:
        out_exe = BUILD_DIR / f"{lid}_bl{exe_ext}"
        cert_path = BUILD_DIR / f"{lid}.superopt.cert.json"
        rc, out, err = run_cmd(
            [
                "buildc",
                "-O",
                "3",
                "--superopt",
                "--emit-cert",
                str(cert_path),
                "-o",
                str(out_exe),
                str(ldir / "main.bld"),
            ]
        )
        if rc != 0:
            raise RuntimeError(f"buildc failed on {lid}: {err or out}")
        rc_v, out_v, err_v = run_cmd(["buildc", "verify-cert", str(cert_path)])
        if rc_v != 0:
            raise RuntimeError(f"verify-cert failed on {lid}: {err_v or out_v}")
        cert = json.loads(cert_path.read_text(encoding="utf-8"))
        cert_sha = hashlib.sha256(cert_path.read_bytes()).hexdigest()
        meta["superopt"] = {
            "schema": cert.get("schema"),
            "functions_visited": cert.get("functions_visited", 0),
            "rewrites_applied": cert.get("rewrites_applied", 0),
            "total_cost_before": cert.get("total_cost_before", 0),
            "total_cost_after": cert.get("total_cost_after", 0),
            "cost_reduction_pct": round(
                (1.0 - cert["total_cost_after"] / cert["total_cost_before"]) * 100.0, 2
            )
            if cert.get("total_cost_before", 0) > 0
            else 0.0,
            "cert_verified": bool(cert.get("verified", False)) and rc_v == 0,
            "cert_sha256": cert_sha,
            "mir_before_sha256": cert.get("mir_before_sha256"),
            "mir_after_sha256": cert.get("mir_after_sha256"),
        }
        cmds["buildlang"] = [str(out_exe)]
        bins["buildlang"] = out_exe.stat().st_size

        # 3-run build-hash determinism check
        rc_bh, out_bh, err_bh = run_cmd(
            ["buildc", "build-hash", "--runs", "3", "--json", str(ldir / "main.bld")]
        )
        if rc_bh != 0:
            raise RuntimeError(f"build-hash failed on {lid}: {err_bh or out_bh}")
        bh = json.loads(out_bh)
        meta["build_hash"] = {
            "runs": bh.get("runs", 3),
            "deterministic": bool(bh.get("deterministic", False)),
            "c_sha256": bh.get("c_sha256"),
            "source_sha256": bh.get("source_sha256"),
        }

    if "c" in lane["langs"]:
        out_exe = BUILD_DIR / f"{lid}_c{exe_ext}"
        rc, out, err = run_cmd(["gcc", "-O3", str(ldir / "main.c"), "-o", str(out_exe)])
        if rc != 0:
            raise RuntimeError(f"gcc failed on {lid}: {err or out}")
        cmds["c"] = [str(out_exe)]
        bins["c"] = out_exe.stat().st_size

    if "rust" in lane["langs"]:
        out_exe = BUILD_DIR / f"{lid}_rs{exe_ext}"
        rc, out, err = run_cmd(["rustc", "-C", "opt-level=3", str(ldir / "main.rs"), "-o", str(out_exe)])
        if rc != 0:
            raise RuntimeError(f"rustc failed on {lid}: {err or out}")
        cmds["rust"] = [str(out_exe)]
        bins["rust"] = out_exe.stat().st_size

    if "nodejs" in lane["langs"]:
        cmds["nodejs"] = ["node", str(ldir / "main.js")]

    if "python" in lane["langs"]:
        cmds["python"] = [sys.executable, str(ldir / "main.py")]

    if "sqlite3" in lane["langs"]:
        db_path = BUILD_DIR / f"{lid}_postings.db"
        rc, out, err = run_cmd([sys.executable, str(ldir / "main_sqlite.py"), "setup", str(db_path)])
        if rc != 0:
            raise RuntimeError(f"sqlite3 setup failed on {lid}: {err or out}")
        cmds["sqlite3"] = [sys.executable, str(ldir / "main_sqlite.py"), "run", str(db_path)]

    return cmds, bins, meta


def time_once(cmd: list[str]) -> tuple[float, str, str]:
    t0 = time.perf_counter()
    p = subprocess.run(cmd, capture_output=True)
    dt_ms = (time.perf_counter() - t0) * 1000.0
    if p.returncode != 0:
        raise RuntimeError(f"Command failed ({p.returncode}): {p.stderr[:300]!r}")
    norm_out = p.stdout.replace(b"\r\n", b"\n").strip()
    digest = hashlib.sha256(norm_out).hexdigest()
    return dt_ms, norm_out.decode("utf-8", errors="replace"), digest


def render_readme(results: dict[str, Any]) -> str:
    hw = results["hardware"]
    tc = results["toolchains"]
    cfg = results["config"]
    lines: list[str] = []
    lines.append("# BuildLang 2.0.0 Cross-Language 15-Category Benchmark Suite (2026-12)")
    lines.append("")
    lines.append(
        "Reproducible, apples-to-apples cross-language benchmark suite comparing "
        "`BuildLang 2.0.0 (-O 3 --superopt --emit-cert)` against local toolchains "
        "(`C` via `gcc -O3`, `Rust` via `rustc -C opt-level=3`, `Node.js`, `Python`, and `SQLite3`) "
        "across 15 programming-domain categories (14 timed execution lanes + Lane 7 Determinism/Superopt/Footprint)."
    )
    lines.append("")
    lines.append("## Methodology & Scientific Rigor")
    lines.append("")
    lines.append(
        "- **Identical algorithm & input size:** Every language in a lane executes the exact same "
        "deterministic algorithm and workload size."
    )
    lines.append(
        "- **Pre-timing output parity gate:** Every language must produce bit-identical / 0-ULP "
        "stdout (verified by SHA-256) before timed iterations begin."
    )
    lines.append(
        f"- **Interleaved timing:** `{cfg['warmup']}` untimed warmup runs followed by `{cfg['runs']}` "
        "measured rounds with per-round shuffled execution order (seed `20261201`) to cancel OS/thermal drift."
    )
    lines.append(
        "- **Honest reporting:** All numbers below are live measurements on the exact hardware and "
        "compiler versions recorded in `RESULTS.json`. No optimality claims are made; lanes where "
        "`C` or `Rust` are ahead or within noise are logged explicitly as optimization targets for `buildc`."
    )
    lines.append(
        "- **Lane 3 note (SQLite3):** `BuildLang`, `Node.js`, and `Python` build the in-memory "
        "inverted index and execute WAND upper-bound pruning; `SQLite3` queries a pre-built, "
        "`ANALYZE`d, covering-indexed B-tree database (`mode=ro`) so `INSERT` and `CREATE INDEX` "
        "setup time are excluded from `SQLite3` query timings."
    )
    lines.append("")
    lines.append("## Environment & Toolchains")
    lines.append("")
    lines.append("| Component | Version / Spec |")
    lines.append("| :--- | :--- |")
    lines.append(f"| CPU | {hw['cpu']} ({hw['logical_cpus']} logical cores) |")
    lines.append(f"| OS | {hw['os']} |")
    lines.append(f"| BuildLang | `{tc['buildc']}` (`-O 3 --superopt --emit-cert`) |")
    lines.append(f"| C | `{tc['gcc']}` (`-O3`) |")
    lines.append(f"| Rust | `{tc['rustc']}` (`-C opt-level=3`) |")
    lines.append(f"| Node.js | `{tc['node']}` |")
    lines.append(f"| Python | `{tc['python']}` |")
    lines.append(f"| SQLite3 | `sqlite3 {tc['sqlite3']}` (via Python C extension, pre-indexed B-tree) |")
    lines.append("")
    lines.append("## Summary: 15-Category Matrix (Measured p50 Wall Time, Speedup vs BuildLang)")
    lines.append("")
    lines.append(
        "Ratio is `other_p50 / buildlang_p50` (`>1.00x` means BuildLang finished faster; "
        "`<1.00x` means the reference toolchain finished faster)."
    )
    lines.append("")
    lines.append(
        "| Lane | Parity | BuildLang p50 (ms) | C (gcc -O3) p50 (ms) | Rust (-O3) p50 (ms) | "
        "Node.js p50 (ms) | Python p50 (ms) | SQLite3 p50 (ms) |"
    )
    lines.append("| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |")

    for lane in results["lanes"]:
        m = lane["measurements"]

        def fmt_cell(lang: str) -> str:
            if lang not in m:
                return "n/a"
            p50 = m[lang]["p50_ms"]
            if lang == "buildlang":
                return f"**{p50:.2f}**"
            ratio = m[lang]["ratio_vs_buildlang"]
            return f"{p50:.2f} ({ratio:.2f}x)"

        parity = "PASS (0-ULP)" if lane["parity_verified"] else "FAIL"
        lines.append(
            f"| {lane['title']} | {parity} | {fmt_cell('buildlang')} | {fmt_cell('c')} | "
            f"{fmt_cell('rust')} | {fmt_cell('nodejs')} | {fmt_cell('python')} | {fmt_cell('sqlite3')} |"
        )

    lines.append("")
    lines.append("## Detailed Per-Lane Metrics (p50, p95, Throughput)")
    lines.append("")
    for lane in results["lanes"]:
        lines.append(f"### {lane['title']}")
        lines.append(f"- **Workload:** {lane['workload_desc']}")
        lines.append(
            f"- **Verified Output:** `{lane['verified_stdout']}` "
            f"(SHA-256: `{lane['stdout_sha256'][:16]}...`, parity across all {len(lane['measurements'])} toolchains)"
        )
        lines.append("")
        lines.append(
            f"| Toolchain | p50 (ms) | p95 (ms) | Throughput ({lane['unit']}) | Ratio vs BuildLang | Binary (bytes) |"
        )
        lines.append("| :--- | ---: | ---: | ---: | ---: | ---: |")
        for lang, row in lane["measurements"].items():
            bsize = f"{row['binary_bytes']:,}" if row.get("binary_bytes") is not None else "n/a"
            lines.append(
                f"| `{lang}` | {row['p50_ms']:.2f} | {row['p95_ms']:.2f} | "
                f"{row['throughput_p50']:,.0f} | {row['ratio_vs_buildlang']:.2f}x | {bsize} |"
            )
        lines.append("")

    # Lane 7
    l7 = results["lane7_determinism_footprint"]
    lines.append("## Lane 7: Determinism, Superopt & Binary Footprint")
    lines.append("")
    lines.append(
        "| Kernel | Superopt Rewrites | Op Cost (Before -> After) | Cost Reduction | "
        "Cert Verified | 3-Run `build-hash` | BuildLang (bytes) | Rust (bytes) | Rust / BuildLang Size |"
    )
    lines.append("| :--- | ---: | ---: | ---: | :--- | :--- | ---: | ---: | ---: |")
    for k in l7["kernels"]:
        so = k["superopt"]
        bh = k["build_hash"]
        rs_b = f"{k['rust_binary_bytes']:,}" if k["rust_binary_bytes"] is not None else "n/a"
        sz_r = f"{k['rust_over_buildlang_size']:.2f}x" if k["rust_over_buildlang_size"] is not None else "n/a"
        lines.append(
            f"| `{k['id']}` | {so['rewrites_applied']} | "
            f"{so['total_cost_before']} -> {so['total_cost_after']} | {so['cost_reduction_pct']:.1f}% | "
            f"{'PASS' if so['cert_verified'] else 'FAIL'} | "
            f"{'PASS (3/3)' if bh['deterministic'] else 'FAIL'} | "
            f"{k['buildlang_binary_bytes']:,} | {rs_b} | {sz_r} |"
        )
    agg = l7["aggregate"]
    lines.append("")
    lines.append(
        f"- **Aggregate Superopt Reduction:** `{agg['total_rewrites']}` certified e-graph rewrites, "
        f"MIR op cost `{agg['total_cost_before']} -> {agg['total_cost_after']}` "
        f"(`-{agg['overall_cost_reduction_pct']:.1f}%`), `{agg['certs_verified']}/{agg['kernel_count']}` "
        "certificates independently verified by `buildc verify-cert`."
    )
    lines.append(
        f"- **Aggregate Determinism:** `{agg['deterministic_kernels']}/{agg['kernel_count']}` kernels "
        "achieved 3/3 byte-identical emitted C (`buildc build-hash --runs 3`)."
    )
    lines.append(
        f"- **Aggregate Binary Footprint ({agg['shared_compiled_lanes']} shared compiled lanes):** BuildLang mean "
        f"`{agg['mean_buildlang_bytes']:,.0f}` bytes vs Rust mean `{agg['mean_rust_bytes']:,.0f}` bytes "
        f"(`{agg['mean_rust_over_buildlang_size']:.2f}x` smaller binaries for BuildLang vs `rustc -C opt-level=3`; "
        f"C `gcc -O3` mean `{agg['mean_c_bytes']:,.0f}` bytes)."
    )
    lines.append("")

    # Honest compiler optimization targets
    lines.append("## Compiler Optimization Targets for `buildc`")
    lines.append("")
    targets = results["buildc_optimization_targets"]
    if not targets:
        lines.append("No native reference toolchain outpaced BuildLang on p50 in this run.")
    else:
        for t in targets:
            lines.append(f"- **{t['lane']}** vs `{t['faster_toolchain']}` (`{t['ratio_vs_buildlang']:.2f}x`, "
                         f"{t['other_p50_ms']:.2f} ms vs BuildLang {t['buildlang_p50_ms']:.2f} ms): {t['note']}")
    lines.append("")
    lines.append("## Reproducing")
    lines.append("")
    lines.append("```bash")
    lines.append("cd benchmarks/categorical_2026_12")
    lines.append("python run_benchmarks.py --warmup 2 --runs 11")
    lines.append("```")
    lines.append("")
    return "\n".join(lines)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--warmup", type=int, default=2)
    ap.add_argument("--runs", type=int, default=11)
    ap.add_argument("--seed", type=int, default=20261201)
    args = ap.parse_args()

    BUILD_DIR.mkdir(parents=True, exist_ok=True)
    rng = random.Random(args.seed)

    import sqlite3

    results: dict[str, Any] = {
        "schema": "buildlang.categorical-benchmark/v1",
        "generated_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "config": {
            "warmup": args.warmup,
            "runs": args.runs,
            "seed": args.seed,
        },
        "hardware": {
            "cpu": get_cpu_name(),
            "logical_cpus": os.cpu_count(),
            "os": f"{platform.system()} {platform.release()} ({platform.machine()})",
        },
        "toolchains": {
            "buildc": get_version(["buildc", "--version"]),
            "gcc": get_version(["gcc", "--version"]),
            "rustc": get_version(["rustc", "--version"]),
            "node": get_version(["node", "--version"]),
            "python": get_version([sys.executable, "--version"]),
            "sqlite3": sqlite3.sqlite_version,
        },
        "lanes": [],
        "lane7_determinism_footprint": {"kernels": [], "aggregate": {}},
        "buildc_optimization_targets": [],
    }

    for lane in LANES:
        lid = lane["id"]
        print(f"=== {lane['title']} ===", flush=True)
        cmds, bins, meta = compile_lane(lane)

        # 1. Pre-timing parity check
        outputs: dict[str, tuple[str, str]] = {}
        for lang in lane["langs"]:
            _, out_txt, digest = time_once(cmds[lang])
            outputs[lang] = (out_txt, digest)
        unique_digests = {d for _, d in outputs.values()}
        if len(unique_digests) != 1:
            raise RuntimeError(f"PARITY MISMATCH in {lid}: {outputs}")
        ref_out, ref_digest = outputs["buildlang"]
        print(f"  Parity PASS: '{ref_out}' ({ref_digest[:12]})", flush=True)

        # 2. Warmup
        for _ in range(args.warmup):
            for lang in lane["langs"]:
                _, _, d = time_once(cmds[lang])
                if d != ref_digest:
                    raise RuntimeError(f"Non-deterministic output in {lid}/{lang}")

        # 3. Interleaved measured rounds
        samples: dict[str, list[float]] = {lang: [] for lang in lane["langs"]}
        for _ in range(args.runs):
            order = list(lane["langs"])
            rng.shuffle(order)
            for lang in order:
                dt_ms, _, d = time_once(cmds[lang])
                if d != ref_digest:
                    raise RuntimeError(f"Non-deterministic output during timing in {lid}/{lang}")
                samples[lang].append(dt_ms)

        bl_p50 = statistics.median(samples["buildlang"])
        measurements: dict[str, Any] = {}
        for lang in lane["langs"]:
            xs = sorted(samples[lang])
            p50 = statistics.median(xs)
            p95 = percentile(xs, 0.95)
            tp = lane["ops"] / (p50 / 1000.0) if p50 > 0 else 0.0
            ratio = p50 / bl_p50 if bl_p50 > 0 else 1.0
            measurements[lang] = {
                "p50_ms": round(p50, 3),
                "p95_ms": round(p95, 3),
                "min_ms": round(xs[0], 3),
                "max_ms": round(xs[-1], 3),
                "throughput_p50": round(tp, 1),
                "ratio_vs_buildlang": round(ratio, 3),
                "binary_bytes": bins.get(lang),
                "samples_ms": [round(v, 3) for v in samples[lang]],
            }
            print(
                f"  {lang:10s} p50={p50:8.2f} ms  p95={p95:8.2f} ms  ratio={ratio:6.2f}x",
                flush=True,
            )

        # Log honest compiler optimization targets when C or Rust is faster or within 5%
        for ref_lang in ("c", "rust"):
            if ref_lang in measurements:
                r = measurements[ref_lang]["ratio_vs_buildlang"]
                if r < 1.05:
                    note = (
                        "Native reference ahead of BuildLang; inspect emitted C loop structure, "
                        "Vec bounds/aliasing, and integer division/modulo lowering in buildc."
                        if r < 1.0
                        else "Within 5% parity with native reference; candidate for further MIR loop/strength-reduction tuning."
                    )
                    results["buildc_optimization_targets"].append(
                        {
                            "lane": lane["title"],
                            "faster_toolchain": ref_lang,
                            "ratio_vs_buildlang": r,
                            "buildlang_p50_ms": measurements["buildlang"]["p50_ms"],
                            "other_p50_ms": measurements[ref_lang]["p50_ms"],
                            "note": note,
                        }
                    )

        results["lanes"].append(
            {
                "id": lid,
                "title": lane["title"],
                "workload_desc": lane["workload_desc"],
                "ops": lane["ops"],
                "unit": lane["unit"],
                "parity_verified": True,
                "verified_stdout": ref_out,
                "stdout_sha256": ref_digest,
                "measurements": measurements,
            }
        )

        bl_sz = bins["buildlang"]
        rs_sz = bins.get("rust")
        c_sz = bins.get("c")
        results["lane7_determinism_footprint"]["kernels"].append(
            {
                "id": lid,
                "superopt": meta["superopt"],
                "build_hash": meta["build_hash"],
                "buildlang_binary_bytes": bl_sz,
                "rust_binary_bytes": rs_sz,
                "c_binary_bytes": c_sz,
                "rust_over_buildlang_size": round(rs_sz / bl_sz, 3) if rs_sz else None,
            }
        )

    # Aggregate Lane 7
    kernels = results["lane7_determinism_footprint"]["kernels"]
    tot_rewrites = sum(k["superopt"]["rewrites_applied"] for k in kernels)
    tot_before = sum(k["superopt"]["total_cost_before"] for k in kernels)
    tot_after = sum(k["superopt"]["total_cost_after"] for k in kernels)
    certs_ok = sum(1 for k in kernels if k["superopt"]["cert_verified"])
    det_ok = sum(1 for k in kernels if k["build_hash"]["deterministic"])
    shared = [k for k in kernels if k["rust_binary_bytes"] is not None]
    mean_bl = statistics.mean(k["buildlang_binary_bytes"] for k in shared)
    mean_rs = statistics.mean(k["rust_binary_bytes"] for k in shared)
    mean_c = statistics.mean(k["c_binary_bytes"] for k in shared)
    results["lane7_determinism_footprint"]["aggregate"] = {
        "kernel_count": len(kernels),
        "total_rewrites": tot_rewrites,
        "total_cost_before": tot_before,
        "total_cost_after": tot_after,
        "overall_cost_reduction_pct": round((1.0 - tot_after / tot_before) * 100.0, 2)
        if tot_before > 0
        else 0.0,
        "certs_verified": certs_ok,
        "deterministic_kernels": det_ok,
        "shared_compiled_lanes": len(shared),
        "mean_buildlang_bytes": round(mean_bl, 1),
        "mean_rust_bytes": round(mean_rs, 1),
        "mean_c_bytes": round(mean_c, 1),
        "mean_rust_over_buildlang_size": round(mean_rs / mean_bl, 3),
    }

    (HERE / "RESULTS.json").write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    (HERE / "README.md").write_text(render_readme(results), encoding="utf-8")
    print("\nWrote RESULTS.json and README.md successfully.", flush=True)


if __name__ == "__main__":
    main()
