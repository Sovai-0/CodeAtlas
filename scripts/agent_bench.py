"""
CodeAtlas Multi-Repo Stress, Retrieval & Agent Workflow Benchmark Suite.

Safely copies target repositories (excluding .git, node_modules, target, dist, .venv)
into isolated temporary directories so original working trees are NEVER modified, then measures:
  1. Initial parallel indexing + ONNX INT8 embedding throughput & SQLite size
  2. 1-file incremental update latency + AST Symbol Delta token size
  3. Retrieval recall & real o200k_base BPE tokens (ACF vs ripgrep/regex baseline)
"""

from __future__ import annotations

import argparse
import hashlib
import io
import zipfile
import json
import os
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

SKIP_DIRS = {
    ".git",
    ".codeatlas",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    "models",
    "bin",
    "obj",
}


def copy_clean_tree(src: Path, dst: Path) -> int:
    """Prefer `git ls-files` when target is a git repository so large gitignored trees are skipped."""
    if (src / ".git").exists():
        try:
            proc = subprocess.run(
                ["git", "-C", str(src), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
                capture_output=True,
                check=True,
                timeout=30,
            )
            copied = 0
            for raw_rel in proc.stdout.split(b"\0"):
                if not raw_rel:
                    continue
                rel_str = raw_rel.decode("utf-8", errors="ignore")
                rel_path = Path(rel_str)
                if any(part in SKIP_DIRS for part in rel_path.parts):
                    continue
                if rel_str.endswith((".exe", ".dll", ".pdb", ".onnx", ".sqlite", ".db", ".lock")) or rel_str == "scripts/agent_bench.py":
                    continue
                s_file = src / rel_path
                try:
                    if not s_file.is_file() or s_file.is_symlink() or s_file.stat().st_size > 1_048_576:
                        continue
                    out_file = dst / rel_path
                    out_file.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(s_file, out_file)
                    copied += 1
                except OSError:
                    continue
            if (src / ".gitignore").is_file() and not (dst / ".gitignore").exists():
                dst.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src / ".gitignore", dst / ".gitignore")
            return copied
        except Exception:
            pass

    copied = 0
    for root, dirs, files in os.walk(src):
        dirs[:] = [d for d in dirs if d not in SKIP_DIRS and not d.startswith(".git")]
        rel = Path(root).relative_to(src)
        target_dir = dst / rel
        target_dir.mkdir(parents=True, exist_ok=True)
        for name in files:
            if name.endswith((".exe", ".dll", ".pdb", ".onnx", ".sqlite", ".db", ".lock")):
                continue
            s_file = Path(root) / name
            try:
                if s_file.is_symlink() or s_file.stat().st_size > 1_048_576:
                    continue
                shutil.copy2(s_file, target_dir / name)
                copied += 1
            except OSError:
                continue
    return copied


def run_cli(binary: Path, root: Path, *args: str, fmt: str = "json") -> tuple[str, float]:
    t0 = time.perf_counter()
    proc = subprocess.run(
        [str(binary), "--project", str(root), "--format", fmt, *args],
        capture_output=True,
        env=dict(os.environ, CODEATLAS_SKIP_REGISTRY="1", CODEATLAS_HOME_DIR=str(root.parent / "home"),
                 CODEATLAS_CONFIG_DIR=str(root.parent / "config")),
        text=True,
        encoding="utf-8",
        check=True,
        timeout=300,
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    return proc.stdout, elapsed_ms


def bench_repo(binary: Path, name: str, src_path: Path, cases: list[dict] | None) -> dict:
    with tempfile.TemporaryDirectory(prefix=f"atlas-bench-{name}-") as tmp:
        work = Path(tmp) / name
        t_copy = time.perf_counter()
        copied_files = copy_clean_tree(src_path, work)
        copy_ms = round((time.perf_counter() - t_copy) * 1000.0, 1)

        # 1. Cold full index + ONNX INT8 symbol vectorization
        idx_raw, cold_ms = run_cli(binary, work, "index")
        idx = json.loads(idx_raw)

        # 2. Zero-change stat-skip check
        noop_raw, noop_ms = run_cli(binary, work, "update")
        noop = json.loads(noop_raw)

        # 3. 1-file incremental edit + AST Delta check
        sample_file = None
        for ext in (".rs", ".ts", ".go", ".py", ".js", ".cs"):
            found = list(work.rglob(f"*{ext}"))
            if found:
                sample_file = found[0]
                break
        inc_ms = 0.0
        delta_acf = ""
        if sample_file is not None:
            run_cli(binary, work, "context", "entry point", "--session", "bench-agent", fmt="acf")
            original = sample_file.read_text(encoding="utf-8", errors="ignore")
            sample_file.write_text(
                original + "\n\n// benchmark incremental probe\n",
                encoding="utf-8",
            )
            _, inc_ms = run_cli(binary, work, "update")
            delta_acf, _ = run_cli(binary, work, "delta", "--session", "bench-agent", fmt="acf")

        db_file = work / ".codeatlas" / "index.db"
        db_bytes = db_file.stat().st_size if db_file.is_file() else 0
        stats_raw, _ = run_cli(binary, work, "stats")
        stats = json.loads(stats_raw)

        bench_report = None
        if cases:
            cases_path = Path(tmp) / "cases.json"
            cases_path.write_text(json.dumps(cases, ensure_ascii=False, indent=2), encoding="utf-8")
            b_raw, _ = run_cli(binary, work, "benchmark", "--cases", str(cases_path), "--max-tokens", "1500")
            bench_report = json.loads(b_raw)

        sample_q = cases[0]["query"] if cases else "where is authentication or main entrypoint handled"
        acf_out, acf_ms = run_cli(binary, work, "context", sample_q, "--level", "L2", fmt="acf")
        json_out, _ = run_cli(binary, work, "context", sample_q, "--level", "L2", fmt="json")

        return {
            "repo": name,
            "source_path": str(src_path),
            "copied_files": copied_files,
            "copy_ms": copy_ms,
            "indexed_files": idx.get("files", 0),
            "symbols": idx.get("symbols", 0),
            "edges": idx.get("edges", 0),
            "embedded_symbols": idx.get("embedded_symbols", 0),
            "cold_index_ms": round(cold_ms, 1),
            "noop_update_ms": round(noop_ms, 1),
            "noop_parsed": noop.get("parsed", 0),
            "one_file_incremental_ms": round(inc_ms, 1),
            "index_db_mb": round(db_bytes / (1024 * 1024), 2),
            "full_source_bpe_estimate": stats.get("estimated_full_source_tokens", 0),
            "sample_query": sample_q,
            "sample_l2_acf_chars": len(acf_out),
            "sample_l2_json_chars": len(json_out),
            "sample_query_ms": round(acf_ms, 1),
            "sample_delta_acf": delta_acf.strip(),
            "benchmark": bench_report,
        }


CODEATLAS_CASES = [
    {
        "query": "почему дублируется контекст и как считается бюджет токенов",
        "expected_paths": ["crates/core/src/budget.rs", "crates/core/src/query/mod.rs"],
        "expected_symbols": ["count_tokens", "build_context_pack"],
    },
    {
        "query": "локальный семантический поиск эмбеддингов onnx",
        "expected_paths": ["crates/core/src/semantic.rs"],
        "expected_symbols": ["sync_symbol_vectors", "search_symbol_vectors"],
    },
    {
        "query": "передача задач между агентами handoff и блокировки файлов",
        "expected_paths": ["crates/core/src/handoff.rs", "apps/cli/src/mcp.rs"],
        "expected_symbols": ["create_task", "claim_or_get_task"],
    },
    {
        "query": "удаление репозитория из десктопного приложения и трей",
        "expected_paths": ["apps/desktop/src/main.rs", "crates/core/src/lib.rs"],
        "expected_symbols": ["remove_project", "remove_index_dir"],
    },
]


def main() -> int:
    parser = argparse.ArgumentParser(description="Run CodeAtlas isolated repository benchmark suite")
    parser.add_argument("binary", type=Path, help="Path to release codeatlas binary")
    parser.add_argument(
        "--repo",
        action="append",
        default=[],
        help="Additional repository path (or name=path) to benchmark alongside CodeAtlas",
    )
    parser.add_argument("--cases", type=Path, default=None, help="Optional JSON benchmark cases file for --repo")
    parser.add_argument("--rev", help="Benchmark an isolated git archive of this CodeAtlas commit")
    parser.add_argument("--suite", type=Path, help="Frozen JSON cases for the CodeAtlas snapshot")
    parser.add_argument("--out", type=Path, default=None, help="Optional JSON output path")
    args = parser.parse_args()

    binary = args.binary.resolve(strict=True)
    repo_root = Path(__file__).resolve().parent.parent
    revision = None
    if args.rev:
        revision = subprocess.check_output(["git", "-C", repo_root, "rev-parse", "--verify",
                                            "--end-of-options", args.rev + "^{commit}"], text=True).strip()
        archive = subprocess.check_output(["git", "-C", repo_root, "archive", "--format=zip", revision])
        snapshot = tempfile.TemporaryDirectory(prefix="atlas-pinned-")
        repo_root = Path(snapshot.name)
        with zipfile.ZipFile(io.BytesIO(archive)) as files:
            files.extractall(repo_root)

    custom_cases = None
    if args.cases:
        custom_cases = json.loads(args.cases.read_text(encoding="utf-8"))

    targets: list[tuple[str, Path, list[dict] | None]] = [
        ("CodeAtlas", repo_root, json.loads(args.suite.read_text(encoding="utf8")) if args.suite else CODEATLAS_CASES),
    ]
    for entry in args.repo:
        if "=" in entry:
            name, raw_path = entry.split("=", 1)
            path = Path(raw_path).expanduser().resolve()
        else:
            path = Path(entry).expanduser().resolve()
            name = path.name
        targets.append((name, path, custom_cases))

    reports = []
    for name, path, cases in targets:
        if not path.is_dir():
            print(f"[skip] {name} not found at {path}")
            continue
        print(f"[bench] Running isolated benchmark on copy of {name} ({path})...", flush=True)
        rep = bench_repo(binary, name, path, cases)
        reports.append(rep)
        print(
            f"  -> {name}: {rep['indexed_files']} files, {rep['symbols']} symbols, "
            f"{rep['embedded_symbols']} ONNX vectors | cold={rep['cold_index_ms']}ms, "
            f"noop={rep['noop_update_ms']}ms, 1-file={rep['one_file_incremental_ms']}ms, "
            f"query={rep['sample_query_ms']}ms",
            flush=True,
        )
        if rep["benchmark"]:
            s = rep["benchmark"]["summary"]
            pct = s["retrieval_token_savings_pct"]
            delta = ("N/A" if pct is None else "unchanged" if pct == 0
                     else f"{abs(pct)}% {'saved' if pct > 0 else 'extra'}")
            print(
                f"  -> Recall: CodeAtlas {s['atlas_path_recall']} ({s['total_atlas_bpe_tokens']} BPE tok) "
                f"vs rg {s['rg_path_recall']} ({s['total_rg_bpe_tokens']} BPE tok) "
                f"| Retrieval: {delta}",
                flush=True,
            )

    summary_doc = {"generated_at": int(time.time()), "codeatlas_revision": revision,
                   "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "repos": reports}
    if args.rev:
        snapshot.cleanup()
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(summary_doc, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"Saved full benchmark report to {args.out}")
    else:
        print(json.dumps(summary_doc, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
