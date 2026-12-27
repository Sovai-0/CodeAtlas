"""Exercise the packaged CLI and the 7-tool MCP stdio protocol."""

import json
import os
import queue
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

TOOLS = {
    "atlas_context",
    "atlas_inspect",
    "atlas_search",
    "atlas_delta",
    "atlas_memory",
    "atlas_handoff",
    "atlas_refresh",
}


def cli_json(binary, root, *args):
    result = subprocess.run(
        [binary, "--project", str(root), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
        timeout=60,
    )
    return json.loads(result.stdout)


def cli_acf(binary, root, *args):
    result = subprocess.run(
        [binary, "--project", str(root), "--format", "acf", *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
        timeout=60,
    )
    return result.stdout


def mcp(binary, root):
    with subprocess.Popen(
        [binary, "serve", "--project", str(root)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        encoding="utf-8",
        text=True,
    ) as server:
        responses = queue.Queue()

        def read():
            for line in server.stdout:
                responses.put(line)

        threading.Thread(target=read, daemon=True).start()

        def send(method, params=None, request_id=None):
            req = {"jsonrpc": "2.0", "method": method}
            if params is not None:
                req["params"] = params
            if request_id is not None:
                req["id"] = request_id
            server.stdin.write(json.dumps(req) + "\n")
            server.stdin.flush()
            if request_id is not None:
                while True:
                    response = json.loads(responses.get(timeout=30))
                    if response.get("id") == request_id:
                        assert "error" not in response, response
                        return response["result"]
            return None

        def call_text(name, arguments, request_id):
            response = send("tools/call", {"name": name, "arguments": arguments}, request_id)
            assert not response.get("isError"), response
            assert "structuredContent" not in response or response["structuredContent"] is None, (
                "MCP tools should emit single-copy text without duplicate structuredContent"
            )
            return response["content"][0]["text"]

        try:
            hello = send(
                "initialize",
                {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "codeatlas-smoke", "version": "2"},
                },
                1,
            )
            assert hello["serverInfo"]["name"] == "codeatlas"
            manifest = Path(__file__).resolve().parents[1] / "server.json"
            assert hello["serverInfo"]["version"] == json.loads(manifest.read_text(encoding="utf8"))["version"]
            send("notifications/initialized")

            listed = {tool["name"] for tool in send("tools/list", {}, 2)["tools"]}
            assert listed == TOOLS, f"Unexpected tools: {listed}"

            # 1. Record project memory
            mem_out = call_text(
                "atlas_memory",
                {
                    "action": "record",
                    "kind": "solved_bug",
                    "title": "Status race condition",
                    "summary": "Always lock booking row before status update",
                    "anchors": ["change_booking_status"],
                },
                3,
            )
            assert "@atlas memory recorded" in mem_out, mem_out

            # 2. L2 Context with session registration
            ctx_out = call_text(
                "atlas_context",
                {
                    "query": "change booking status",
                    "level": "L2",
                    "max_tokens": 900,
                    "session_id": "codex-smoke",
                },
                4,
            )
            assert "@atlas project=" in ctx_out and "booking.py" in ctx_out and "[memory]" in ctx_out, ctx_out

            context = {"query": "change booking status", "level": "L2", "max_tokens": 900}
            automatic = call_text("atlas_context", context, 20)
            assert "[chain]" in automatic and "[read]" in automatic and "repeat=1" not in automatic, automatic
            repeated = call_text("atlas_context", {**context, "session_id": " "}, 21)
            assert "repeat=1" in repeated and "booking.py:1-" in repeated, repeated
            followup = call_text("atlas_context", {**context, "query": "booking status change"}, 22)
            assert "[seen]" in followup and "repeat=1" not in followup, followup
            (root / "staff.py").write_text((root / "staff.py").read_text(encoding="utf-8") + "\n# local change\n", encoding="utf-8")
            stale = call_text("atlas_context", {**context, "query": "booking status change"}, 23)
            assert "stale=1" in stale and "repeat=1" not in stale, stale

            # 3. Inspect execution flow
            flow_out = call_text(
                "atlas_inspect",
                {"target": "close", "mode": "flow"},
                5,
            )
            assert "change_booking_status" in flow_out, flow_out

            # 4. Create & claim Handoff task
            handoff_out = call_text(
                "atlas_handoff",
                {
                    "action": "create",
                    "title": "Update booking close logic",
                    "role": "backend",
                    "goal": "Add reason parameter to close_booking",
                    "scope_paths": ["booking.py"],
                },
                6,
            )
            assert "id=T-001" in handoff_out, handoff_out

            # 5. Edit file, refresh index, and verify AST Delta
            (root / "booking.py").write_text(
                "def change_booking_status(reason: str = 'done'):\n    return reason\n",
                encoding="utf-8",
            )
            refreshed = call_text("atlas_refresh", {}, 7)
            assert "parsed=2" in refreshed, refreshed

            after_refresh = call_text("atlas_context", context, 24)
            assert "rev=2" in after_refresh and "repeat=1" not in after_refresh and "[seen]" not in after_refresh, after_refresh

            delta_out = call_text("atlas_delta", {"session_id": "codex-smoke"}, 8)
            assert "!sig_changed:" in delta_out and "change_booking_status" in delta_out, delta_out

            # 6. Hybrid search
            search_out = call_text("atlas_search", {"query": "change_booking_status"}, 9)
            assert "booking.py" in search_out, search_out
        finally:
            server.stdin.close()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.terminate()


def verify_branch_switch(binary, root):
    def git(*args):
        subprocess.run(
            [
                "git",
                "-c",
                "user.name=CodeAtlas QA",
                "-c",
                "user.email=239540422+Sovai-0@users.noreply.github.com",
                "-C",
                str(root),
                *args,
            ],
            check=True,
            capture_output=True,
            timeout=10,
        )

    git("init", "-b", "main")
    git("add", "--", "booking.py", "staff.py")
    git("commit", "-m", "Initial fixture")
    git("switch", "-c", "alternate")
    (root / "alternate.py").write_text("def alternate_only(): return 1\n", encoding="utf-8")
    git("add", "--", "alternate.py")
    git("commit", "-m", "Add alternate fixture")
    assert cli_json(binary, root, "update")["added"] == 1
    git("switch", "main")
    result = cli_json(binary, root, "update")
    assert result["removed"] == 1 and result["paths"]["removed"] == ["alternate.py"], result


def verify_auto_workspace(binary, root):
    """Global `codeatlas serve` (no --project): silent in unindexed folders, auto-detects indexed ones."""
    search = ("atlas_search", {"query": "change_booking_status"})

    def session(cwd, calls, *, client_name="codeatlas-smoke-auto", expected_tools=TOOLS):
        with subprocess.Popen(
            [binary, "serve"],
            cwd=str(cwd),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            encoding="utf-8",
            text=True,
        ) as server:
            lines = queue.Queue()
            threading.Thread(target=lambda: [lines.put(l) for l in server.stdout], daemon=True).start()

            def rpc(method, params, request_id=None):
                req = {"jsonrpc": "2.0", "method": method, "params": params}
                if request_id is not None:
                    req["id"] = request_id
                server.stdin.write(json.dumps(req) + "\n")
                server.stdin.flush()
                while request_id is not None:
                    response = json.loads(lines.get(timeout=30))
                    if response.get("id") == request_id:
                        return response

            try:
                hello = rpc(
                    "initialize",
                    {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {},
                        "clientInfo": {"name": client_name, "version": "2"},
                    },
                    1,
                )["result"]
                rpc("notifications/initialized", {})
                listed = rpc("tools/list", {}, 2)["result"]["tools"]
                assert {tool["name"] for tool in listed} == expected_tools, listed
                results = [rpc("tools/call", {"name": n, "arguments": a}, 10 + i) for i, (n, a) in enumerate(calls)]
                return hello.get("instructions", ""), results
            finally:
                server.stdin.close()
                try:
                    server.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    server.terminate()

    with tempfile.TemporaryDirectory(prefix="codeatlas-unindexed-") as other:
        other = Path(other)
        (other / "main.py").write_text("def hello():\n    return 1\n", encoding="utf-8")
        instructions, (miss, refresh, hit, cached) = session(
            other,
            [
                ("atlas_search", {"query": "hello"}),
                ("atlas_refresh", {}),
                ("atlas_search", {"query": "change_booking_status", "project": str(root)}),
                ("atlas_search", {"query": "change_booking_status"}),
            ],
        )
        assert "Do not call CodeAtlas tools" in instructions and "atlas_context" not in instructions, instructions
        assert "error" in miss and "not indexed" in miss["error"]["message"], miss
        assert "error" in refresh and "not indexed" in refresh["error"]["message"], refresh
        assert "booking.py" in hit["result"]["content"][0]["text"], hit
        assert "booking.py" in cached["result"]["content"][0]["text"], cached
        assert not (other / ".codeatlas").exists(), "unindexed folders must never get an index"
        instructions, _ = session(other, [], client_name="codex-mcp-client", expected_tools=set())
        assert "Do not call CodeAtlas tools" in instructions, instructions

        index = root / ".codeatlas"
        moved = root / ".codeatlas-offline"

        def remove_and_restore_index():
            yield ("atlas_search", {"query": "change_booking_status", "project": str(root)})
            index.rename(moved)
            yield search
            yield search
            moved.rename(index)
            yield search

        try:
            _, (_, missing, still_missing, restored) = session(other, remove_and_restore_index())
        finally:
            if moved.exists():
                moved.rename(index)
        for reply in (missing, still_missing):
            assert "error" in reply and "not indexed" in reply["error"]["message"], reply
        assert "booking.py" in restored["result"]["content"][0]["text"], restored

    nested = root / "nested-repo"
    nested.mkdir()
    (nested / ".git").write_text("gitdir: ../worktree-metadata\n", encoding="utf-8")
    instructions, (auto,) = session(root, [search], client_name="codex-mcp-client")
    assert "[read]" in instructions and "one focused `atlas_inspect`" in instructions, instructions
    assert "booking.py" in auto["result"]["content"][0]["text"], auto
    instructions, (isolated,) = session(nested, [search], client_name="codex-mcp-client", expected_tools=set())
    assert "Do not call CodeAtlas tools" in instructions, instructions
    assert "error" in isolated and "not indexed" in isolated["error"]["message"], isolated

    ctx = ("atlas_context", {"query": "change booking status"})
    explicit = (ctx[0], {**ctx[1], "session_id": "durable-smoke"})

    def body(response):
        return response["result"]["content"][0]["text"]

    with tempfile.TemporaryDirectory(prefix="codeatlas-other-index-") as directory:
        other = Path(directory)
        (other / "booking.py").write_text("def change_booking_status():\n    return 'other'\n", encoding="utf-8")
        cli_json(binary, other, "index")
        other_ctx = (ctx[0], {**ctx[1], "project": str(other)})
        back_ctx = (ctx[0], {**ctx[1], "project": str(root)})
        _, (first, repeat, first_other, repeat_other, back, explicit_first) = session(
            root, [ctx, ctx, other_ctx, other_ctx, back_ctx, explicit]
        )
        assert "repeat=1" in body(repeat) and "repeat=1" in body(repeat_other) and "repeat=1" in body(back)
        for fresh in (first, first_other, explicit_first):
            assert "repeat=1" not in body(fresh) and "[seen]" not in body(fresh), fresh
        assert not (other / ".codeatlas/runtime/sessions.jsonl").exists()

    _, (new_process, explicit_repeat) = session(root, [ctx, explicit])
    assert "repeat=1" not in body(new_process) and "[seen]" not in body(new_process), new_process
    assert "repeat=1" in body(explicit_repeat), explicit_repeat

    with tempfile.TemporaryDirectory(prefix="codeatlas-umbrella-") as directory:
        umbrella = Path(directory)
        (umbrella / ".git").mkdir()
        alpha = umbrella / "Repo" / "alpha-service"
        beta = umbrella / "Repo" / "beta-service"
        alpha.mkdir(parents=True)
        beta.mkdir(parents=True)
        (alpha / "alpha.py").write_text("def alpha_entry():\n    return 'alpha'\n", encoding="utf-8")
        (beta / "beta.py").write_text("def beta_entry():\n    return 'beta'\n", encoding="utf-8")
        cli_json(binary, alpha, "index")
        cli_json(binary, beta, "index")

        instructions, (missing_project, hit_alpha, missing_after_alpha, hit_beta) = session(
            umbrella,
            [
                ("atlas_search", {"query": "alpha_entry"}),
                ("atlas_search", {"query": "alpha_entry", "project": "alpha-service"}),
                ("atlas_search", {"query": "beta_entry"}),
                ("atlas_search", {"query": "beta_entry", "project": "Repo/beta-service"}),
            ],
            client_name="codex-mcp-client",
            expected_tools=TOOLS,
        )
        assert (
            "alpha-service (Repo/alpha-service)" in instructions
            and "beta-service (Repo/beta-service)" in instructions
        ), instructions
        assert "error" in missing_project and "pass `project`" in missing_project["error"]["message"], missing_project
        assert "alpha.py" in body(hit_alpha), hit_alpha
        assert (
            "error" in missing_after_alpha
            and "pass `project`" in missing_after_alpha["error"]["message"]
        ), "multi-repo workspace must not sticky-cache the previous repository when `project` is omitted"
        assert "beta.py" in body(hit_beta), hit_beta


def verify_setup_and_global_guides(binary):
    with tempfile.TemporaryDirectory(prefix="codeatlas-setup-smoke-") as tmp:
        home = Path(tmp) / "home"
        cfg = Path(tmp) / "cfg"
        (home / ".config" / "opencode").mkdir(parents=True)
        (home / ".codex").mkdir(parents=True)
        (home / ".claude").mkdir(parents=True)
        env = {
            **os.environ,
            "CODEATLAS_HOME_DIR": str(home),
            "CODEATLAS_CONFIG_DIR": str(cfg),
        }
        dry = subprocess.run(
            [str(binary), "setup", "--dry-run"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            env=env,
            check=True,
            timeout=30,
        )
        dry_json = json.loads(dry.stdout)
        assert dry_json["dry_run"] is True
        assert {c["id"] for c in dry_json["clients"]} >= {"opencode", "codex", "claude"}, dry_json

        live = subprocess.run(
            [str(binary), "setup", "--global-guide"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            env=env,
            check=True,
            timeout=30,
        )
        live_json = json.loads(live.stdout)
        assert all(c["configured"] for c in live_json["clients"]), live_json
        assert (home / ".config" / "opencode" / "opencode.json").is_file()
        assert (home / ".codex" / "config.toml").is_file()
        assert (home / ".claude.json").is_file()
        assert "<!-- codeatlas:begin -->" in (home / ".codex" / "AGENTS.md").read_text(encoding="utf-8")


def main():
    import activity_smoke
    import cli_smoke
    import disconnect_smoke

    # Match the CLI's canonical project paths even with Windows short names.
    tempfile.tempdir = str(Path(tempfile.gettempdir()).resolve(strict=True))
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as profile:
        activity_smoke.check(binary, Path(profile))
    with tempfile.TemporaryDirectory() as profile:
        cli_smoke.check(binary, Path(profile))
    with tempfile.TemporaryDirectory() as profile:
        disconnect_smoke.check(binary, Path(profile))
    verify_setup_and_global_guides(binary)
    with tempfile.TemporaryDirectory(prefix="codeatlas-smoke-") as directory:
        root = Path(directory)
        (root / "booking.py").write_text(
            "def change_booking_status():\n    return 'open'\n", encoding="utf-8"
        )
        (root / "staff.py").write_text(
            "from booking import change_booking_status\n\ndef close():\n    return change_booking_status()\n",
            encoding="utf-8",
        )
        first = cli_json(binary, root, "index")
        assert first["parsed"] == 2 and first["revision"] == 1, first
        assert cli_json(binary, root, "update")["parsed"] == 0
        assert (
            cli_json(binary, root, "symbol", "change_booking_status")["result"]["node"]["span"]["path"]
            == "booking.py"
        )
        assert cli_json(binary, root, "callers", "change_booking_status")["result"]["edges"]
        acf_ctx = cli_acf(binary, root, "context", "change booking status")
        assert "@atlas" in acf_ctx and "[focus]" in acf_ctx, acf_ctx

        mcp(binary, root)
        assert cli_json(binary, root, "overview")["revision"] == 2
        verify_auto_workspace(binary, root)
        verify_branch_switch(binary, root)
    print("CLI and 7 v0.2 MCP tools passed the end-to-end protocol smoke test!")


if __name__ == "__main__":
    main()
