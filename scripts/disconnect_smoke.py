"""Run the integration lifecycle in a disposable profile, never the user's PATH."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def check(binary, base):
    home, cfg, repo = base / "home", base / "config", base / "sample"
    repo.mkdir()
    home.mkdir()
    env = dict(os.environ, CODEATLAS_HOME_DIR=str(home), CODEATLAS_CONFIG_DIR=str(cfg))
    marker = "not-for-preview"

    def run(*args, fails=False):
        p = subprocess.run([binary, *args], cwd=repo, capture_output=True, env=env,
                           encoding="utf8", timeout=40)
        assert (p.returncode != 0) == fails, (args, p.stdout, p.stderr)
        assert marker not in p.stdout + p.stderr
        return json.loads(p.stdout) if p.stdout else None

    codex = home / ".codex/config.toml"
    codex.parent.mkdir()
    old = f'# local\r\nsecret = "{marker}"\r\n[mcp_servers.other]\r\ncommand = "other"'
    codex.write_bytes(old.encode())
    cursor = home / ".cursor/mcp.json"
    cursor.parent.mkdir()
    json_text = '{"z":1.2300, "mcpServers": { "other":{"args":["}",","]}}, "a":2}'
    cursor.write_bytes(json_text.encode())
    snapshot = run("setup", "--client", "codex", "--dry-run")
    assert not cfg.exists()
    token = snapshot["changes"][0]["token"]
    old += "\r\n# new comment"
    codex.write_bytes(old.encode())
    run("setup", "--client", "codex", "--apply", token, fails=True)
    assert codex.read_bytes() == old.encode()
    current = run("setup", "--client", "codex", "--dry-run")["changes"][0]
    run("setup", "--client", "codex", "--apply", current["token"])
    run("disconnect", "--client", "codex")
    assert codex.read_bytes() == old.encode()
    setup = run("setup", "--client", "all", "--global-guide")
    assert len(setup["clients"]) == 8
    assert all(c["updated"] for c in setup["clients"])
    assert not any(c["updated"] for c in run("setup", "--client", "all")["clients"])
    assert all(marker.encode() not in f.read_bytes() for f in cfg.rglob("*.json"))
    cursor.write_bytes(cursor.read_bytes().replace(b'"a":2', b'"a":4'))
    args = ["disconnect", "--client", "codex"]
    review = run(*args, "--dry-run")["changes"][0]
    assert review["action"] == "remove"
    added = codex.read_bytes()
    codex.write_bytes(added + b"\r\n[extra]\r\nflag=true\r\n")
    run(*args, "--apply", review["token"], fails=True)
    assert codex.read_bytes().startswith(added)
    changed = added + f'env = {{ KEY = "{marker}" }}\n'.encode()
    codex.write_bytes(changed)
    assert run(*args, "--dry-run")["changes"][0]["action"] == "review"
    run(*args, fails=True)
    assert codex.read_bytes() == changed
    codex.write_bytes(added)
    run(*args)
    assert codex.read_bytes() == old.encode()
    run("disconnect", "--client", "all")
    assert cursor.read_bytes() == json_text.replace('"a":2', '"a":4').encode()
    # Existing configurations cannot be claimed just because the command matches.
    codex.write_bytes(added)
    run(*args, fails=True)
    assert codex.read_bytes() == added
    codex.write_bytes(old.encode())
    guide = repo / "AGENTS.md"
    guide.write_bytes(b"# Personal\r\n")
    run("install-guide", "--confirm", "agents")
    expected = guide.read_bytes()
    guide.write_bytes(expected.replace(b"CodeAtlas", b"Custom", 1))
    run("disconnect", "--project-guide", "agents", fails=True)
    guide.write_bytes(expected)
    atlas = repo / ".codeatlas"
    (atlas / "memory").mkdir(parents=True)
    (atlas / "index.db").write_bytes(b"preserve")
    inventory = run("uninstall", "--dry-run", "--project", str(repo))
    assert inventory["projects"][0]["memory"] and inventory["projects"][0]["index"]
    assert guide.read_bytes() == expected and (atlas / "index.db").read_bytes() == b"preserve"
    run("disconnect", "--project-guide", "agents")
    assert guide.read_bytes() == b"# Personal\r\n"
    run("disconnect", "--global-guide", "all")
    assert not (home / ".codex/AGENTS.md").exists()
    cursor.write_text('{"mcpServers":{"codeatlas":{"command":"other","args":["' + marker + '"]}}}')
    blocked = run("setup", "--client", "cursor", "--dry-run")["changes"][0]
    assert blocked["action"] == "review" and "[hidden]" in blocked["diff"]
    run("setup", "--client", "cursor", fails=True)
    assert marker in cursor.read_text()
    cursor.write_text('{"broken":')
    batch = run("setup", fails=True)
    assert batch["errors"] and any(c["updated"] for c in batch["clients"])
    assert cursor.read_text() == '{"broken":'
    cursor.write_text(json_text)
    run("disconnect", "--client", "all")
    win = os.name == "nt"
    entry = home / ("isolated-user-path" if win else ".local/bin/codeatlas")
    raw = b"ExpandString|%SystemRoot%;test;;other;"
    if win:
        entry.write_bytes(raw)
    else:
        entry.parent.mkdir(parents=True, exist_ok=True)
        entry.write_bytes(b"unrelated")
        run("path", "--install", fails=True)
        assert entry.read_bytes() == b"unrelated"
        entry.unlink()
    run("path", "--install")
    assert entry.exists()
    cursor.write_text('{"mcpServers":{"other":{"command":"codeatlas","args":["serve"]}}}')
    run("disconnect", "--path", fails=True)
    assert entry.exists()
    cursor.write_text(json_text)
    run("disconnect", "--path")
    assert entry.read_bytes() == raw if win else not entry.is_symlink()
    print("Integration preview, conflict, ownership, uninstall and disposable PATH checks passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
