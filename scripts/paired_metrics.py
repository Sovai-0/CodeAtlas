"""Opt-in, read-only Codex experiment. Only summary.json is suitable for sharing."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

from live_codex_ab import MARKER, REPO, export_source, git, mcp_args

REV = "70f661b0eb3cb32dee434ba749efcf93f2c71bbb"
BASE = "5e835fd75d7933ba01dac654c47650c558c45a17"
TASKS = {
    "symptom": ("After editing a file, why might repeating the same query not use the unchanged shortcut? "
                "Locate the stale check and its strict budget regression test.",
                ["crates/core/src/query/mod.rs", "crates/core/tests/incremental.rs"], ["is_stale", "v030_strict_budget"]),
    "symbol": ("Locate inspect_client_config and identify the method it uses to read settings.",
               ["crates/core/src/setup.rs"], ["inspect_client_config", "ClientConfig::read"]),
    "cross": ("Trace check_mcp_server to the module launching the CLI. Name both functions and the stdio subcommand.",
              ["apps/desktop/src/main.rs", "apps/desktop/src/mcp_check.rs"], ["check_mcp_server", "serve", "check"]),
    "switch": ("After switching to the memory restore branch, where does restore publish staged files "
               "and what cache key prevents stale repeats? Cite both definitions.",
               ["crates/core/src/memory/backup.rs", "crates/core/src/memory.rs"], ["publish", "memory-restore"]),
    "single": ("In ui/src/App.tsx find the expression hiding extra retrieval tokens. "
               "Propose the signed subtraction for savedTokens using the two sum fields.",
               ["ui/src/App.tsx"], ["sum.total_rg_bpe_tokens - sum.total_atlas_bpe_tokens"]),
    "grep": ("Find the declaration of MAX_RECENT_PROJECTS. Give its value.",
             ["apps/desktop/src/main.rs"], ["MAX_RECENT_PROJECTS", "50"]),
}
RULES = (
    "\nUse only this local snapshot. Read only, no tests, edits, web or external repositories. "
    "If CodeAtlas is available call atlas_context first with max_tokens 1200, then verify using local source. "
    "Otherwise use local shell tools. Use at most six tool calls. Give a concise answer with exact "
    "identifiers and relative path:line citations for each requested location."
)


def timed(command, root, env):
    start = time.monotonic()
    subprocess.run(command, cwd=root, env=env, stdout=subprocess.DEVNULL, check=True, timeout=240)
    return round(time.monotonic() - start, 3)


def prepare(args, root, name, arm, env):
    switch = name == "switch"
    args.rev = BASE if switch else REV
    export_source(args, "atlas", root)

    def clean():
        guide = root / "AGENTS.md"
        guide.write_text(MARKER.sub("", guide.read_text(encoding="utf8")), encoding="utf8")

    clean()
    cmd = [str(args.binary), "--project", str(root)]
    if switch:
        def local(*argv):
            git(root, "-c", "user.name=Benchmark", "-c", "user.email=bench@example.invalid",
                "-c", "core.autocrlf=false", "-c", "commit.gpgsign=false", *argv)
        local("init", "-q", "-b", "base")
        local("add", ".")
        local("commit", "-qm", "Base")
        local("switch", "-qc", "restore")
        args.rev = REV
        with tempfile.TemporaryDirectory() as temporary:
            updated = Path(temporary) / "updated"
            export_source(args, "atlas", updated)
            shutil.copytree(updated, root, dirs_exist_ok=True)
        clean()
        local("add", ".")
        local("commit", "-qm", "Restore")
        local("switch", "-q", "base")
    info = {}
    if arm == "atlas":
        info["cold_index_s"] = timed(cmd + ["index"], root, env)
    if switch:
        local("switch", "-q", "restore")
    if arm == "atlas":
        info["update_s"] = timed(cmd + ["update"], root, env)
        info["index_bytes"] = sum(p.stat().st_size for p in (root / ".codeatlas").rglob("*") if p.is_file())
    return info


def evaluate(name, answer):
    _, paths, words = TASKS[name]
    answer = answer.replace("\\", "/").replace("‘", "'")
    return all(re.search(re.escape(path) + r"(?::|#L)\d+", answer) for path in paths) and all(
        word in answer for word in words
    )


def run(args, number, name, arm):
    run_id = f"{number:02}-{name}-{arm}"
    root = args.work / "copies" / run_id
    log = args.work / (run_id + ".jsonl")
    if root.exists() or log.exists():
        raise FileExistsError(run_id)
    env = dict(os.environ, CODEATLAS_SKIP_REGISTRY="1", CODEATLAS_HOME_DIR=str(args.work / "home"),
               CODEATLAS_CONFIG_DIR=str(args.work / "config"))
    reader = number > 2
    prompt = TASKS[name][0] + RULES
    if reader:
        prompt += " Use the MCP reader (find_text, read_lines) instead of native shell for all source reads."
    data = dict(task=name, arm=arm, order=number, prompt_sha256=hashlib.sha256(prompt.encode()).hexdigest(),
                started_at=int(time.time()), access="reader" if reader else "native")
    print("Start", run_id, flush=True)
    try:
        data.update(prepare(args, root, name, arm, env))
        command = [args.codex, "-a", "never", "exec", "--json", "--ephemeral", "--ignore-user-config",
                   "--ignore-rules", "--skip-git-repo-check", "--sandbox", "read-only", "--cd", str(root),
                   "-m", args.model, "-c", 'model_reasoning_effort="low"', "-c", 'web_search="disabled"',
                   "-c", "apps._default.enabled=false"]
        if reader:
            command += mcp_args("reader", [sys.executable, str(REPO / "scripts/live_codex_ab.py"), "reader", str(root)])
        if arm == "atlas":
            command += mcp_args("codeatlas", [str(args.binary), "serve"])
        with log.open("xb") as out, log.with_suffix(".stderr").open("xb") as err:
            start = time.monotonic()
            try:
                status = subprocess.run(command + ["-"], cwd=root, env=env, input=prompt.encode(),
                                        stdout=out, stderr=err, timeout=180).returncode
                data["exit"] = status
            finally:
                data["wall_s"] = round(time.monotonic() - start, 3)
    except (OSError, subprocess.SubprocessError) as exc:
        data["failure"] = type(exc).__name__
    log.with_suffix(".meta.json").write_text(json.dumps(data), encoding="utf8")
    print("Finished", run_id, data.get("exit", data.get("failure")), flush=True)
    return data.get("exit") == 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", required=True, type=Path)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--model", required=True)
    parser.add_argument("--codex", default=shutil.which("codex"))
    parser.add_argument("--start", type=int, default=1)
    parser.add_argument("--end", type=int, default=12)
    parser.add_argument("--live", action="store_true", help="Consumes Codex quota")
    args = parser.parse_args()
    args.work = args.work.resolve()
    args.binary = args.binary.resolve(strict=True)
    if args.work.is_relative_to(REPO) or not args.codex or not 1 <= args.start <= args.end <= 12:
        parser.error("Use a private work folder outside this repository, Codex CLI and runs 1..12.")
    args.work.mkdir(parents=True, exist_ok=True)
    manifest = dict(revision=REV, branch_base=BASE, codeatlas=subprocess.check_output([args.binary, "--version"],text=True).strip(),
                    binary_sha256=hashlib.sha256(args.binary.read_bytes()).hexdigest(),
                    client=subprocess.check_output([args.codex,"--version"],text=True).strip(),
                    model=args.model, effort="low", budget=1200, timeout_s=180,
                    suite=hashlib.sha256(json.dumps([TASKS,RULES]).encode()).hexdigest())
    frozen = args.work / "manifest.json"
    if frozen.exists() and json.loads(frozen.read_text()) != manifest:
        parser.error("Conditions changed. Use another work folder.")
    frozen.write_text(json.dumps(manifest,indent=2), encoding="utf8")
    if not args.live:
        print("No model calls. Add --live to spend quota.")
        return
    jobs = [(name, arm) for i, name in enumerate(TASKS)
            for arm in (("control","atlas") if i % 2 == 0 else ("atlas","control"))]
    outcomes = [run(args,i,*job) for i,job in enumerate(jobs,1) if args.start <= i <= args.end]
    return 0 if all(outcomes) else 1


if __name__ == "__main__":
    raise SystemExit(main())
