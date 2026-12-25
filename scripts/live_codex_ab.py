"""Run reproducible live CodeAtlas/Codex comparisons against pinned snapshots."""

from __future__ import annotations

import argparse
from collections import Counter
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import zipfile

REPO = Path(__file__).resolve().parents[1]
DEFAULT_EXE = "codeatlas.exe" if os.name == "nt" else "codeatlas"
CASES = {
    "cache": (
        "atlas",
        "When re-querying context after a file edit, stale coordinates could be returned. "
        "Trace how the implementation verifies freshness for the SQLite context cache and session repeat. "
        "Cite the entrypoints, key check, and existing regression test.",
    ),
    "umbrella": (
        "atlas",
        "How does the MCP server auto-discover nested indexed repositories inside a multi-repo parent folder "
        "while staying silent for Codex in unindexed directories? Cite the exact functions and unit test.",
    ),
    "shortest_path": (
        "atlas",
        "How does CodeAtlas compute the shortest structural path (`A <-> B`) between two symbols in `atlas_inspect` "
        "and `atlas_context`? Cite the entrypoint, graph algorithm, and test.",
    ),
}
MARKER = re.compile(r"<!-- codeatlas:begin -->.*?<!-- codeatlas:end -->\n?", re.S)
OLD_NEXT = "[next] Open cited F*:start-end lines directly to edit, or request level=L3 if inline code is needed."
NEW_NEXT = "[next] Read [read] first. [focus] gives symbol boundaries. For a missing link on a known target, use one focused atlas_inspect. For a missing target, use one targeted atlas_search."
OLD_GREETING = "For code navigation use atlas_context with a short query, then read the cited line ranges."
NEW_GREETING = "Start with atlas_context using a short query. Read [read] windows first. For a missing link on a known target, use one targeted atlas_inspect. When the target is missing, use one targeted atlas_search."
SOURCE_LINE = re.compile(r"^\d+: ", re.M)


def git(source: Path, *args: str) -> bytes:
    return subprocess.check_output(["git", "-C", str(source), *args])


def export_source(args, source_name: str, root: Path):
    source = REPO if source_name == "atlas" else args.repo
    revision = args.rev
    root.mkdir(parents=True)
    with zipfile.ZipFile(io.BytesIO(git(source, "archive", "--format=zip", revision))) as archive:
        archive.extractall(root)


def index_snapshot(args, root: Path, core: str, env: dict[str, str]):
    target_bin = args.old if (core == "old" and args.old) else args.new
    subprocess.run(
        [str(target_bin), "--project", str(root), "index"],
        env=env,
        check=True,
        stdout=subprocess.DEVNULL,
    )
    if core == "new" and args.old:
        subprocess.run(
            [str(args.new), "--project", str(root), "update"],
            env=env,
            check=True,
            stdout=subprocess.DEVNULL,
        )


def snapshot(args, case: str, run: str, core: str | None, guide: str | None, env: dict[str, str]) -> Path:
    source_name, _ = CASES[case]
    root = args.work / "snapshots" / run
    if args.prepared and core:
        prepared = args.prepared / f"{source_name}-{core}"
        if not (prepared / ".codeatlas/index.db").is_file():
            raise FileNotFoundError(f"Run prepare before using {prepared}")
        shutil.copytree(prepared, root)
    else:
        export_source(args, source_name, root)
        if core:
            index_snapshot(args, root, core, env)
    guides = root / "AGENTS.md"
    base = MARKER.sub("", guides.read_text(encoding="utf-8")) if guides.is_file() else ""
    if core:
        subprocess.run(
            [str(args.old if core == "old" and args.old else args.new), "--project", str(root), "install-guide", "--confirm", "agents"],
            env=env,
            check=True,
            stdout=subprocess.DEVNULL,
        )
    else:
        guides.write_text(base.lstrip(), encoding="utf-8")
    return root


def events(log: Path):
    with log.open(encoding="utf-8") as stream:
        for line in stream:
            try:
                yield json.loads(line)
            except json.JSONDecodeError:
                continue


def report(log: Path, sessions: Path) -> dict:
    try:
        import tiktoken

        encoding = tiktoken.get_encoding("o200k_base")
    except ImportError:
        encoding = None
    counts, tokens, failed = Counter(), Counter(), Counter()
    context, context_args, answer, usage, thread = None, None, "", None, None
    lines = 0
    for event in events(log):
        kind = event.get("type")
        if kind == "thread.started":
            thread = event["thread_id"]
        elif kind == "turn.completed":
            usage = event["usage"]
        elif kind == "item.completed":
            item = event["item"]
            if item["type"] == "agent_message":
                answer = item["text"]
                continue
            native = item["type"] == "command_execution"
            if not native and item["type"] != "mcp_tool_call":
                continue
            key = "shell" if native else f"{item['server']}/{item['tool']}"
            counts[key] += 1
            result = item.get("result") or {}
            if item["status"] != "completed" or result.get("isError"):
                failed[key] += 1
                continue
            body = (
                item.get("aggregated_output", "")
                if native
                else "\n".join(part["text"] for part in result.get("content", []) if part["type"] == "text")
            )
            family = key.split("/")[0]
            if encoding:
                tokens[family] += len(encoding.encode_ordinary(body))
            if key == "reader/read_lines":
                lines += len(SOURCE_LINE.findall(body))
            if key == "codeatlas/atlas_context" and context is None:
                if item.get("arguments", {}).get("level", "L2") == "L2":
                    context, context_args = body, item.get("arguments", {})
    snapshots = set()
    last = None
    if thread and sessions.is_dir():
        rollout = next(sessions.rglob(f"*{thread}*.jsonl"), None)
        if rollout:
            for event in events(rollout):
                payload = event.get("payload", {})
                if event.get("type") == "event_msg" and payload.get("type") == "token_count":
                    total = (payload.get("info") or {}).get("total_token_usage")
                    if total:
                        last = total
                        snapshots.add(tuple(sorted(total.items())))
    matched = bool(
        last
        and usage
        and all(last.get(key) == usage.get(key) for key in ("input_tokens", "cached_input_tokens", "output_tokens"))
    )
    return {
        "run": log.stem,
        "completed": usage is not None,
        "usage_matches_rollout": matched,
        **(usage or {}),
        "total": usage["input_tokens"] + usage["output_tokens"] if usage else None,
        "uncached_input": usage["input_tokens"] - usage["cached_input_tokens"] if usage else None,
        "model_requests": len(snapshots) if last else None,
        "calls": dict(counts),
        "failed_tools": dict(failed),
        "source_lines": lines,
        "payload_tokens": dict(tokens) if encoding else None,
        "first_acf_tokens": len(encoding.encode_ordinary(context)) if encoding and context else None,
        "first_context_args": context_args,
        "first_context": context,
        "answer": answer,
    }


def model_env(args) -> dict[str, str]:
    env = os.environ.copy()
    env.update(CODEATLAS_SKIP_REGISTRY="1", CODEATLAS_HOME_DIR=str(args.work / "home"),
               CODEATLAS_CONFIG_DIR=str(args.work / "config"))
    if args.model_dir:
        env["CODEATLAS_MODEL_DIR"] = str(args.model_dir)
    return env


def mcp_args(name: str, argv: list[str]) -> list[str]:
    return [
        "-c",
        f"mcp_servers.{name}.command={json.dumps(argv[0])}",
        "-c",
        f"mcp_servers.{name}.args={json.dumps(argv[1:])}",
        "-c",
        f'mcp_servers.{name}.default_tools_approval_mode="approve"',
    ]


def measure(args, case: str, run: str, core: str | None, guide: str | None, pilot: bool = False) -> bool:
    log = args.work / f"{run}.jsonl"
    if log.exists():
        raise FileExistsError(f"Preserving {log}; use a new work directory for another series.")
    env = model_env(args)
    root = snapshot(args, case, run, core, guide, env)
    prompt = CASES[case][1] + (
        "\n\nInspect only this local snapshot. Cite verifiable file:line references. "
        "Do not edit files or run tests. Do not use web search or external repositories."
    )
    command = [
        args.codex,
        "-a",
        "never",
        "exec",
        "--json",
        "--ignore-user-config",
        "--ignore-rules",
        "--skip-git-repo-check",
        "--sandbox",
        "read-only",
        "--cd",
        str(root),
        "-m",
        args.model,
        "-c",
        f"model_reasoning_effort={json.dumps(args.reasoning)}",
        "-c",
        'approval_policy="never"',
        "-c",
        'web_search="disabled"',
        "-c",
        "apps._default.enabled=false",
    ]
    if core:
        binary = args.new if core == "new" or not args.old else args.old
        atlas = (
            [sys.executable, str(Path(__file__).resolve()), "proxy", str(binary), guide or "new"]
            if pilot
            else [str(binary), "serve"]
        )
        command += mcp_args("codeatlas", atlas)
    if not args.native:
        command += mcp_args("reader", [sys.executable, str(Path(__file__).resolve()), "reader", str(root)])
        prompt += "\nUse the MCP reader tool instead of shell commands to read local source lines."
    print(f"Start {run}", flush=True)
    with log.open("wb") as out, log.with_suffix(".stderr").open("wb") as err:
        try:
            result = subprocess.run(
                command + ["-"], cwd=root, input=prompt.encode("utf-8"), stdout=out, stderr=err, env=env, timeout=600
            )
            status = result.returncode
        except subprocess.TimeoutExpired:
            status = "timeout"
    summary = report(log, args.sessions)
    print(f"End {run} exit={status} total={summary['total']} usage_match={summary['usage_matches_rollout']}", flush=True)
    return status == 0 and summary["completed"]


def proxy(binary: str, guide: str):
    with subprocess.Popen([binary, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        for line in sys.stdin.buffer:
            call = json.loads(line)
            child.stdin.write(line)
            child.stdin.flush()
            if "id" not in call:
                continue
            while raw := child.stdout.readline():
                result = json.loads(raw)
                if result.get("id") != call["id"]:
                    print(json.dumps(result), flush=True)
                    continue
                data = result.get("result", {})
                if call["method"] == "initialize":
                    data["instructions"] = OLD_GREETING if guide == "old" else NEW_GREETING
                if call["method"] == "tools/call" and call["params"]["name"] == "atlas_context":
                    for item in data.get("content", []):
                        if item["type"] != "text" or not item["text"].startswith("@atlas "):
                            continue
                        body = re.sub(r"(?m)^\[next\].*\n?", "", item["text"]).rstrip()
                        if " repeat=1" not in body and "[focus]" in body:
                            body += "\n" + (OLD_NEXT if guide == "old" else NEW_NEXT)
                        item["text"] = body + "\n"
                print(json.dumps(result), flush=True)
                break
        child.stdin.close()


def reader(root: Path):
    root = root.resolve()
    properties = {"path": {"type": "string"}, "start": {"type": "integer"}, "end": {"type": "integer"}}
    tools = [
        {
            "name": "read_lines",
            "description": "Read cited source lines. Returns actual coordinates and reports truncation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ranges": {
                        "type": "array",
                        "items": {"type": "object", "properties": properties, "required": list(properties)},
                    }
                },
                "required": ["ranges"],
            },
        },
        {
            "name": "find_text",
            "description": "Find a literal string, optionally within one repository file or directory.",
            "inputSchema": {
                "type": "object",
                "properties": {"pattern": {"type": "string"}, "path": {"type": "string"}},
                "required": ["pattern"],
            },
        },
    ]

    def checked(path: str):
        resolved = (root / path).resolve(strict=True)
        relative = resolved.relative_to(root)
        if {".git", ".codeatlas"} & set(relative.parts):
            raise ValueError("Choose repository source files.")
        return resolved, relative.as_posix()

    def read_lines(ranges):
        output = []
        lines_left = 260
        for index, request in enumerate(ranges):
            path, relative = checked(request["path"])
            start, end = request["start"], request["end"]
            if index >= 10 or lines_left <= 0:
                output.append(f"Skipped {relative}:{start}-{end}: per-call limit")
                continue
            if not path.is_file() or path.stat().st_size > 2_000_000 or start < 1 or end < start:
                output.append(f"Invalid range {relative}:{start}-{end}")
                continue
            content = path.read_text(encoding="utf-8-sig").splitlines()
            last = min(end, start + lines_left - 1, len(content))
            selected = [f"{i}: {content[i - 1]}" for i in range(start, last + 1)]
            if selected:
                output.append(f"{relative}:{start}-{last}\n" + "\n".join(selected))
                lines_left -= len(selected)
            if last < end:
                output.append(f"Omitted {relative}:{max(start, last + 1)}-{end}: EOF or per-call limit")
        return "\n\n".join(output)

    for line in sys.stdin:
        call = json.loads(line)
        if "id" not in call:
            continue
        method, params = call["method"], call.get("params") or {}
        result = {}
        if method == "initialize":
            result = {
                "protocolVersion": params["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "reader", "version": "2"},
            }
        elif method == "tools/list":
            result = {"tools": tools}
        elif method == "tools/call":
            try:
                args = params["arguments"]
                if params["name"] == "read_lines":
                    answer = read_lines(args["ranges"])
                elif params["name"] == "find_text":
                    path, _ = checked(args.get("path", "."))
                    found = subprocess.run(
                        [
                            "rg",
                            "-nF",
                            "--max-count=4",
                            "--glob=!.codeatlas/**",
                            "--glob=!.git/**",
                            "--",
                            args["pattern"],
                            str(path),
                        ],
                        cwd=root,
                        capture_output=True,
                        timeout=15,
                        check=False,
                    )
                    if found.returncode > 1:
                        raise ValueError(found.stderr.decode("utf-8", errors="replace"))
                    hits = found.stdout.decode("utf-8", errors="replace").splitlines()
                    answer = "\n".join(hits[:60]).replace(str(root) + os.sep, "")
                    if len(hits) > 60:
                        answer += "\nMore matches omitted; narrow the search path."
                else:
                    raise ValueError("Unknown tool")
                result = {"content": [{"type": "text", "text": answer}]}
            except (OSError, ValueError, KeyError, TypeError, subprocess.TimeoutExpired) as error:
                result = {"isError": True, "content": [{"type": "text", "text": str(error)}]}
        print(json.dumps({"jsonrpc": "2.0", "id": call["id"], "result": result}), flush=True)


def main() -> int:
    if sys.argv[1:2] == ["reader"]:
        reader(Path(sys.argv[2]))
        return 0
    if sys.argv[1:2] == ["proxy"]:
        proxy(*sys.argv[2:])
        return 0
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("prepare", "pilot", "final", "report"))
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--repo", type=Path, default=REPO)
    parser.add_argument("--rev", default="HEAD")
    parser.add_argument("--prepared", type=Path, help="Copy pre-indexed snapshots for every fresh chat")
    parser.add_argument("--old", type=Path, default=None)
    parser.add_argument("--new", type=Path, default=REPO / "target" / "release" / DEFAULT_EXE)
    parser.add_argument("--model-dir", type=Path)
    parser.add_argument("--codex", default=shutil.which("codex"))
    parser.add_argument("--model", default="gpt-5.3-codex")
    parser.add_argument("--reasoning", default="medium")
    parser.add_argument("--sessions", type=Path, default=Path.home() / ".codex/sessions")
    parser.add_argument("--case", choices=CASES)
    parser.add_argument("--pilot-cell", choices=("old-old", "old-new", "new-old", "new-new", "control"))
    parser.add_argument("--native", action="store_true")
    args = parser.parse_args()
    args.work = args.work.resolve()
    if args.mode == "report":
        print(
            json.dumps(
                [report(log, args.sessions) for log in sorted(args.work.glob("*.jsonl"))], ensure_ascii=True, indent=2
            )
        )
        return 0
    if not args.codex:
        parser.error("Live runs require Codex CLI on PATH (or pass --codex).")
    args.rev = git(REPO, "rev-parse", "--verify", args.rev + "^{commit}").decode().strip()
    args.new = args.new.resolve()
    if args.old:
        args.old = args.old.resolve()
    if args.mode == "prepare":
        for arm in ("old", "new"):
            if arm == "old" and not args.old:
                continue
            dest = args.work / f"atlas-{arm}"
            export_source(args, "atlas", dest)
            index_snapshot(args, dest, arm, model_env(args))
        return 0
    if args.mode == "pilot":
        cells = [args.pilot_cell] if args.pilot_cell else ["new-new", "control"]
        runs = [("cache", f"pilot-{cell}", *(cell.split("-") if "-" in cell else (None, None))) for cell in cells]
    else:
        runs = [
            (case, f"{case}-{pair}-{arm}", *(("old", "old") if (arm == "A" and args.old) else (None, None) if arm == "A" else ("new", "new")))
            for case in ([args.case] if args.case else CASES)
            for pair, order in ((1, "AB"), (2, "BA"))
            for arm in order
        ]
    outcomes = [measure(args, *run, pilot=args.mode == "pilot") for run in runs]
    return 0 if all(outcomes) else 1


if __name__ == "__main__":
    raise SystemExit(main())
