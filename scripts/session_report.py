"""Aggregate private paired_metrics logs without exporting prompts, paths, IDs or answers."""
import argparse
import json
import os
import tempfile
import hashlib
from pathlib import Path
import statistics
import subprocess
import time

from live_codex_ab import events
from paired_metrics import evaluate, TASKS


def schema_payload(binary):
    """Measure compact wire JSON separately from client-specific tool injection."""
    calls = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25",
         "capabilities": {}, "clientInfo": {"name": "metrics", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/list", "params": {}},
    ]
    with tempfile.TemporaryDirectory() as folder:
        env = dict(os.environ, CODEATLAS_SKIP_REGISTRY="1", CODEATLAS_HOME_DIR=folder, CODEATLAS_CONFIG_DIR=folder)
        payload = "".join(json.dumps({"jsonrpc":"2.0", **call}) + "\n" for call in calls)
        lines = subprocess.check_output([binary.resolve(), "serve"], input=payload,
                                        cwd=folder, env=env, encoding="utf8", timeout=15).splitlines()
        tools = next(r["result"]["tools"] for r in map(json.loads,lines) if r.get("id") == 2)
    return json.dumps(tools, ensure_ascii=False, separators=(",", ":")), len(tools)


def summarize(runs):
    result = {}
    for arm in ("control", "atlas"):
        group = [row for row in runs if row["arm"] == arm]
        summary = {"runs": len(group), "passed": sum(row["success"] for row in group)}
        for field in ("input_tokens", "cached_input_tokens", "uncached_input_tokens", "output_tokens",
                      "total_tokens", "shell", "mcp", "shell_output_bytes", "stdout_bytes", "acf_bpe",
                      "wall_s", "cold_index_s", "update_s", "index_bytes", "cost"):
            values = [r[field] for r in group if r.get(field) is not None]
            summary[field] = dict(n=len(values), median=statistics.median(values),
                                  min=min(values), max=max(values)) if values else None
        result[arm] = summary
    return result


def extract(meta, prices=None):
    info = json.loads(meta.read_text(encoding="utf8"))
    row = {key: info.get(key) for key in ("task", "order", "arm", "access", "started_at",
           "exit", "wall_s", "cold_index_s", "update_s", "index_bytes", "prompt_sha256")}
    log = meta.with_name(meta.name.removesuffix(".meta.json") + ".jsonl")
    calls = dict(shell=0, mcp=0, atlas_calls=0, failed_calls=0, shell_output_bytes=0, stdout_bytes=0)
    usage, answer, contexts = {}, "", []
    complete = False
    if log.exists():
        for event in events(log):
            if event["type"] == "turn.completed":
                complete = True
                usage = event.get("usage") or {}
            if event["type"] != "item.completed":
                continue
            item = event["item"]
            kind = item["type"]
            if kind == "agent_message":
                answer = item.get("text", "")
                continue
            if kind not in ("command_execution", "mcp_tool_call"):
                continue
            reply = item.get("result") or {}
            failed = item.get("status") != "completed" or bool(reply.get("isError"))
            calls["failed_calls"] += int(failed)
            if kind == "command_execution":
                calls["shell"] += 1
                for field, dest in (("aggregated_output", "shell_output_bytes"), ("stdout", "stdout_bytes")):
                    if calls[dest] is not None:
                        calls[dest] = calls[dest] + len(item[field].encode()) if isinstance(item.get(field),str) else None
            else:
                calls["mcp"] += 1
                if item.get("server") == "codeatlas":
                    calls["atlas_calls"] += 1
                    if item.get("tool") == "atlas_context" and not failed:
                        contexts.extend(part["text"] for part in reply.get("content", [])
                                        if part.get("type") == "text" and part.get("text", "").startswith("@atlas"))
    row.update(calls if complete or log.exists() and log.stat().st_size else dict.fromkeys(calls))
    row["completed"] = complete and row["exit"] == 0
    row["success"] = row["completed"] and evaluate(row["task"], answer)
    for key in ("input_tokens", "cached_input_tokens", "output_tokens"):
        row[key] = usage.get(key)
    inp, cached, out = (row[k] for k in ("input_tokens", "cached_input_tokens", "output_tokens"))
    row["total_tokens"] = inp + out if None not in (inp, out) else None
    row["uncached_input_tokens"] = inp - cached if None not in (inp, cached) and inp >= cached else None
    row["cost"] = None
    if prices and None not in (row["uncached_input_tokens"], cached, out):
        row["cost"] = (row["uncached_input_tokens"] * prices[0] + cached * prices[1] + out * prices[2]) / 1e6
    return row, contexts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directories", nargs="+", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--counter", type=Path, help="Path to the measure_bpe example")
    parser.add_argument("--server", type=Path, help="Trusted CLI to measure its tools/list array")
    parser.add_argument("--prices", type=float, nargs=3, help="Rates per million uncached, cached and output tokens")
    args = parser.parse_args()
    runs, texts, batches, setup_errors = [], [], [], []
    conditions = None
    for directory in args.directories:
        manifest = json.loads((directory / "manifest.json").read_text())
        manifest.pop("shell", None)
        if conditions is not None and manifest != conditions:
            parser.error("Incompatible experiment conditions")
        conditions = manifest
        for path in sorted(directory.glob("*.meta.json")):
            row, contexts = extract(path, args.prices)
            if not path.with_name(path.name.removesuffix(".meta.json") + ".jsonl").exists():
                setup_errors.append({"task": row["task"], "arm": row["arm"], "stage": "before launch"})
                continue
            runs.append(row)
            batches.append((row, len(texts), len(contexts)))
            texts.extend(contexts)
    if not runs:
        parser.error("No run records found")
    schema = {}
    if args.server:
        if hashlib.sha256(args.server.read_bytes()).hexdigest() != conditions["binary_sha256"]:
            parser.error("Use the CLI recorded in the run manifest")
        body, size = schema_payload(args.server)
        schema.update(tools=size, bytes=len(body.encode()))
        texts.append(body)
    if args.counter:
        payload = "".join(json.dumps(t) + "\n" for t in texts)
        counts = list(map(int,subprocess.check_output([args.counter],input=payload,text=True).splitlines()))
        if len(counts) != len(texts):
            parser.error("Incomplete tokenizer output")
        if schema:
            schema["bpe"] = counts[-1]
    for row, offset, size in batches:
        row["acf_bpe"] = sum(counts[offset:offset+size]) if args.counter and size else (
            0 if row["atlas_calls"] == 0 else None)
    runs.sort(key=lambda row: row["started_at"])
    for name in TASKS:
        if len({row["prompt_sha256"] for row in runs if row["task"] == name}) > 1:
            parser.error("Mismatched prompt pair")
    output = dict(format="paired-v1", generated_at=int(time.time()), **conditions, prices=args.prices,
                  summary=summarize(runs), runs=runs, setup_errors=setup_errors, tool_schema=schema)
    args.out.write_text(json.dumps(output, indent=2, allow_nan=False) + "\n",encoding="utf8")
    print(len(runs), "runs,", sum(row["success"] for row in runs), "passed")


if __name__ == "__main__":
    main()
