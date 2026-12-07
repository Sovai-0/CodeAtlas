"""
Compare Codex token usage and tool events. Subscription counters are observed
values and can include activity from other chats.

Usage:
  python scripts/compare_codex_sessions.py --limit 4
  python scripts/compare_codex_sessions.py --cwd "saas-booking-monolith" --limit 4
"""

from __future__ import annotations

import argparse
import json
import re
from collections import Counter
from datetime import datetime
from pathlib import Path


def parse_session(path: Path, execution_events: dict | None = None) -> dict | None:
    meta = {}
    first_limit_5h = None
    last_limit_5h = None
    first_limit_week = None
    last_limit_week = None
    final_usage = None
    tool_calls: Counter[str] = Counter()
    estimated_nested: Counter[str] = Counter()
    usage_snapshots = set()
    call_ids = set()
    turns = 0
    first_ts = None
    last_ts = None

    try:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return None

    for raw in lines:
        if not raw.strip():
            continue
        try:
            obj = json.loads(raw)
        except json.JSONDecodeError:
            continue

        ts = obj.get("timestamp")
        if ts:
            if first_ts is None:
                first_ts = ts
            last_ts = ts

        kind = obj.get("type")
        payload = obj.get("payload") or {}
        sub = payload.get("type")

        if kind == "session_meta":
            meta = payload
        elif kind == "turn_context":
            turns += 1
        elif kind == "response_item" and sub in ("function_call", "custom_tool_call"):
            call_id = payload.get("call_id")
            if call_id and call_id in call_ids:
                continue
            if call_id:
                call_ids.add(call_id)
            name = payload.get("name") or "unknown_tool"
            tool_calls[name] += 1
            script = str(payload.get("input") or payload.get("arguments") or "")
            for m in re.findall(r"mcp__codeatlas__([a-z_]+)", script):
                estimated_nested[f"atlas:{m}"] += 1
            for _ in re.findall(r"tools\.exec_command\b", script):
                estimated_nested["shell:exec_command"] += 1
        elif kind == "event_msg" and sub == "token_count":
            info = payload.get("info") or {}
            if info.get("total_token_usage"):
                final_usage = info["total_token_usage"]
                usage_snapshots.add(tuple(sorted(final_usage.items())))
            rl = payload.get("rate_limits") or {}
            p_used = (rl.get("primary") or {}).get("used_percent")
            s_used = (rl.get("secondary") or {}).get("used_percent")
            if p_used is not None:
                if first_limit_5h is None:
                    first_limit_5h = float(p_used)
                last_limit_5h = float(p_used)
            if s_used is not None:
                if first_limit_week is None:
                    first_limit_week = float(s_used)
                last_limit_week = float(s_used)

    if not final_usage:
        return None

    inp = int(final_usage.get("input_tokens", 0))
    cached = int(final_usage.get("cached_input_tokens", 0))
    uncached = max(0, inp - cached)
    out = int(final_usage.get("output_tokens", 0))
    reasoning = int(final_usage.get("reasoning_output_tokens", 0))
    total = int(final_usage.get("total_tokens", inp + out))

    session_id = meta.get("session_id") or meta.get("id") or path.stem
    completed = (execution_events or {}).get(session_id)
    actual_tools = completed if completed is not None else tool_calls
    atlas_calls = sum(v for k, v in actual_tools.items() if k.startswith(("codeatlas/", "mcp__codeatlas__")))
    total_tools = sum(tool_calls.values())

    duration_s = None
    if first_ts and last_ts:
        try:
            t0 = datetime.fromisoformat(first_ts.replace("Z", "+00:00"))
            t1 = datetime.fromisoformat(last_ts.replace("Z", "+00:00"))
            duration_s = round((t1 - t0).total_seconds(), 1)
        except ValueError:
            pass

    return {
        "file": path.name,
        "mtime": path.stat().st_mtime,
        "session_id": session_id,
        "cwd": meta.get("cwd") or "",
        "started_at": first_ts or "",
        "duration_s": duration_s,
        "turns": turns,
        "uses_codeatlas": atlas_calls > 0 or (completed is None and any(
            name.startswith("atlas:") for name in estimated_nested
        )),
        "atlas_calls": atlas_calls,
        "total_tool_calls": total_tools,
        "tools": dict(tool_calls),
        "completed_tools": dict(completed) if completed is not None else None,
        "estimated_nested_calls": dict(estimated_nested) if completed is None else None,
        "model_requests": len(usage_snapshots),
        "input_tokens": inp,
        "cached_input_tokens": cached,
        "uncached_input_tokens": uncached,
        "output_tokens": out,
        "reasoning_tokens": reasoning,
        "total_tokens": total,
        "delta_5h_pct": round(last_limit_5h - first_limit_5h, 2)
        if (first_limit_5h is not None and last_limit_5h is not None)
        else None,
        "delta_week_pct": round(last_limit_week - first_limit_week, 2)
        if (first_limit_week is not None and last_limit_week is not None)
        else None,
    }


def read_exec_events(directory: Path) -> dict:
    from live_codex_ab import events

    completed = {}
    for log in directory.rglob("*.jsonl"):
        thread_id = None
        counts = Counter()
        for event in events(log):
            if event.get("type") == "thread.started":
                thread_id = event["thread_id"]
            if event.get("type") != "item.completed":
                continue
            item = event["item"]
            if item["type"] == "mcp_tool_call":
                counts[f"{item['server']}/{item['tool']}"] += 1
            elif item["type"] == "command_execution":
                counts["shell"] += 1
        if thread_id:
            completed[thread_id] = counts
    return completed


def main() -> int:
    parser = argparse.ArgumentParser(description="Compare real Codex session token & quota usage")
    parser.add_argument("--sessions-dir", type=Path, default=Path.home() / ".codex" / "sessions")
    parser.add_argument("--exec-logs", type=Path, help="Match completed tool events from codex exec --json logs")
    parser.add_argument("--cwd", type=str, default="", help="Filter sessions by project path substring")
    parser.add_argument("--limit", type=int, default=6, help="Number of recent sessions to display")
    parser.add_argument("--json", action="store_true", help="Print JSON output")
    args = parser.parse_args()

    if not args.sessions_dir.is_dir():
        print(f"No Codex sessions directory found at {args.sessions_dir}")
        return 1

    files = sorted(args.sessions_dir.rglob("*.jsonl"), key=lambda p: p.stat().st_mtime, reverse=True)
    parsed = []
    execution_events = read_exec_events(args.exec_logs) if args.exec_logs else {}
    for f in files:
        if len(parsed) >= args.limit:
            break
        row = parse_session(f, execution_events)
        if not row:
            continue
        if args.cwd and args.cwd.lower() not in row["cwd"].lower():
            continue
        parsed.append(row)

    if args.json:
        print(json.dumps(parsed, ensure_ascii=False, indent=2))
        return 0

    print(f"Found {len(parsed)} recent Codex session(s):\n")
    for idx, s in enumerate(parsed, 1):
        mode = "WITH CodeAtlas" if s["uses_codeatlas"] else "WITHOUT CodeAtlas"
        print(f"[{idx}] {mode} | {s['started_at']} | cwd={s['cwd']}")
        print(
            f"    Total: {s['total_tokens']:,} tok | Uncached In: {s['uncached_input_tokens']:,} | "
            f"Cached In: {s['cached_input_tokens']:,} | Out: {s['output_tokens']:,} (Reason: {s['reasoning_tokens']:,})"
        )
        print(
            f"    Requests: {s['model_requests']} | Top-level tool calls: {s['total_tool_calls']} | "
            f"Time: {s['duration_s']}s"
        )
        print(f"    Top-level calls: {s['tools']}")
        if s["completed_tools"] is not None:
            print(f"    Completed tool events: {s['completed_tools']}\n")
        elif s["estimated_nested_calls"]:
            print(f"    Estimated nested calls (script text): {s['estimated_nested_calls']}\n")

    # If there is at least one WITH and one WITHOUT session in the shown list, print direct comparison!
    with_atlas = next((x for x in parsed if x["uses_codeatlas"]), None)
    without_atlas = next((x for x in parsed if not x["uses_codeatlas"]), None)
    if with_atlas and without_atlas:
        tot_save = (1.0 - with_atlas["total_tokens"] / max(1, without_atlas["total_tokens"])) * 100.0
        print("=== DIRECT A/B COMPARISON (Latest With vs Latest Without) ===")
        print(f"  Total Tokens Savings:         {tot_save:+.1f}% ({without_atlas['total_tokens']:,} -> {with_atlas['total_tokens']:,})")
        print(
            f"  Uncached Fresh Input:         {without_atlas['uncached_input_tokens']:,} -> {with_atlas['uncached_input_tokens']:,}"
        )
        print(f"  Top-level Tool Calls:         {without_atlas['total_tool_calls']} -> {with_atlas['total_tool_calls']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
