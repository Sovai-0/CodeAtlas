"""Run two independent MCP processes against an isolated local activity log."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def check(binary, base):
    cfg = base / "private"
    state = cfg / "activity/state.json"
    roots = [base / "first", base / "second"]
    marker = "private-test-7f23"
    env = dict(os.environ, CODEATLAS_CONFIG_DIR=str(cfg), CODEATLAS_HOME_DIR=str(base / "home"),
               TEST_PRIVATE=marker)
    env.pop("CODEATLAS_SKIP_REGISTRY", None)
    for root in roots:
        root.mkdir()
        (root / "example.py").write_text("def example(): return 0\n", encoding="utf8")
        subprocess.run([binary, "index"], cwd=root, env=env, check=True, capture_output=True, timeout=60)

    def history():
        # Windows can briefly deny a concurrent open during atomic replacement.
        for attempt in range(20):
            try:
                raw = state.read_text(encoding="utf8")
                break
            except PermissionError:
                if attempt == 19:
                    raise
                time.sleep(.01)
        assert marker not in raw
        return json.loads(raw)["events"]

    def wait(count):
        deadline = time.monotonic() + 8
        while len(history()) < count and time.monotonic() < deadline:
            time.sleep(.04)
        rows = history()
        assert len(rows) == count, (len(rows), count)
        return rows

    def server(stack, root, client):
        p = subprocess.Popen([binary, "serve", "--project", root], cwd=root, env=env,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        def close():
            p.stdin.close()
            try:
                p.wait(timeout=5)
            finally:
                if p.poll() is None:
                    p.kill()
                    p.wait()
        stack.callback(close)

        def send(method, params, idx):
            request = dict(jsonrpc="2.0", method=method, params=params)
            if idx:
                request["id"] = idx
            p.stdin.write((json.dumps(request) + "\n").encode())
            p.stdin.flush()
            if idx:
                result = json.loads(p.stdout.readline())
                assert result["id"] == idx
                return result

        send("initialize", dict(protocolVersion="2025-11-25", capabilities={},
                                clientInfo=dict(name=client, version=marker)), 1)
        send("notifications/initialized", {}, None)
        assert len(send("tools/list", {}, 2)["result"]["tools"]) == 7
        return lambda name, args: send("tools/call", dict(name=name, arguments=args), 3)

    with ExitStack() as stack:
        call = server(stack, roots[0], marker)
        assert "result" in call("atlas_delta", {})
    assert not state.exists()
    state.parent.mkdir(parents=True)
    (state.parent / "writer.lock").touch()
    state.write_text('{"enabled":true,"since":0,"events":[]}', encoding="utf8")
    with ExitStack() as stack:
        calls = [server(stack, root, name) for root, name in zip(roots, ["codex-mcp-client", marker])]
        assert sorted(e["operation"] for e in wait(4)) == ["initialize"] * 2 + ["tools/list"] * 2
        assert "result" in calls[0]("atlas_search", {"query": marker})
        failure = calls[1]("atlas_delta", {"project": marker})
        assert marker in json.dumps(failure) and ("error" in failure or failure["result"].get("isError"))
        rows = wait(6)
        assert sum(bool(e["error"]) for e in rows) == 1
        assert next(e for e in rows if e["error"])["client"] is None
        assert next(e for e in rows if e["operation"] == "atlas_search")["project"] == str(roots[0])

        def burst(call):
            for _ in range(60):
                assert "result" in call("atlas_delta", {"since_rev": 1})

        with ThreadPoolExecutor(2) as pool:
            list(pool.map(burst, calls))
        rows = wait(126)
        for root in roots:
            assert sum(e["operation"] == "atlas_delta" and e["project"] == str(root)
                       for e in rows) == 60
        with ThreadPoolExecutor(2) as pool:
            list(pool.map(burst, calls))
    assert len(history()) == 200
    assert all(e["operation"] == "atlas_delta" for e in history())
    for flags in ([], ["--verify"]):
        subprocess.run([binary, "setup", "--client", "codex", *flags], cwd=roots[0], env=env,
                       check=True, capture_output=True, timeout=30)
    rows = history()
    assert rows[-1]["operation"] == "diagnostic" and not rows[-1]["error"]
    assert all(e["operation"] == "atlas_delta" for e in rows[:-1])
    assert all(marker.encode() not in p.read_bytes() for p in state.parent.iterdir() if p.is_file())


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as base:
        check(Path(sys.argv[1]).resolve(strict=True), Path(base))
