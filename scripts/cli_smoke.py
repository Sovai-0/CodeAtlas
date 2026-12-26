"""Exercise CLI diagnostics and output contracts on disposable files."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def snapshot(base):
    return {p.relative_to(base): (p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).digest())
            if p.is_file() else None for p in base.rglob("*")}


def check(binary, base):
    home = base / "profile"
    repo = base / "empty project"
    repo.mkdir()
    home.mkdir()
    env = dict(os.environ, CODEATLAS_HOME_DIR=str(home), CODEATLAS_CONFIG_DIR=str(base / "config"))
    env.pop("CODEATLAS_SKIP_REGISTRY", None)

    def run(*args, code=0, cwd=repo):
        p = subprocess.run([binary, *args], cwd=cwd, env=env, capture_output=True,
                           timeout=60, encoding="utf8")
        assert p.returncode == code, (args, p.returncode, p.stderr, p.stdout[:300])
        assert "private-marker" not in p.stdout + p.stderr
        return p.stdout

    commands = ("index update git-ignore export overview search symbol dependencies callers "
                "callees flow impact context delta memory handoff explain changes stats serve "
                "graph source benchmark install-guide setup disconnect uninstall path status doctor")
    help_text = run("--help")
    for name in commands.split():
        assert any(line.strip().startswith(name + " ") and len(line.split()) > 1
                   for line in help_text.splitlines()), name
        assert "Example: codeatlas " + name in run(name, "--help"), name

    verify = ("setup", "--verify", "--client", "codex")
    before = snapshot(base)
    for extra in [("--apply", "test"), ("--add-path",), ("--global-guide",), ("--dry-run",)]:
        run(*verify, *extra, code=2)
    assert not json.loads(run(*verify, code=1))["ok"]
    empty = json.loads(run("status", code=1))
    assert empty["index"]["state"] == "missing" and str(repo) in empty["errors"][0]
    assert snapshot(base) == before

    (repo / "main.py").write_text("def example(): return 7\n", encoding="utf8")
    indexed = json.loads(run("index"))
    assert json.loads(run("update"))["revision"] == indexed["revision"]
    assert json.loads(run("stats")) == json.loads(run("--format", "pretty", "stats"))
    assert run("context", "example", "--format", "acf").startswith("@atlas")
    assert json.loads(run("setup", "--client", "codex"))["clients"][0]["configured"]
    before = snapshot(base)
    status = json.loads(run("status", "--project", str(repo)))
    assert status["watcher"] == "unknown" and status["selection"] == "explicit"
    assert status["index"]["revision"] == indexed["revision"] and status["index"]["date_utc"]
    assert status["memory"]["git"] == "outside_git"
    server = json.loads(run(*verify))["clients"][0]["server"]
    assert server["state"] == "responding" and server["count"] == 7

    def doctor(*args):
        p = subprocess.run([binary, "doctor", *args], cwd=repo, env=env, capture_output=True,
                           timeout=30, encoding="utf8")
        report = json.loads(p.stdout)
        assert p.returncode == (0 if report["model"]["state"] == "present" else 1)
        return report

    assert doctor()["write"]["state"] == "unknown"
    assert snapshot(base) == before
    assert doctor("--test-write")["write"]["state"] == "writable"
    assert snapshot(base) == before

    config = home / ".codex/config.toml"
    config.write_text("private-marker = [", encoding="utf8")
    before = snapshot(base)
    assert json.loads(run(*verify, code=1))["clients"][0]["state"] == "error"
    assert not json.loads(run("doctor", code=1))["ok"]
    assert snapshot(base) == before
    other = base / "second" / ".codeatlas"
    other.mkdir(parents=True)
    (other / "index.db").touch()
    before = snapshot(base)
    ambiguous = json.loads(run("status", cwd=base, code=1))
    assert ambiguous["index"]["state"] == "ambiguous"
    assert len(ambiguous["index"]["candidates"]) == 2 and "--project" in ambiguous["errors"][0]
    assert json.loads(run("status", cwd=other.parent, code=1))["index"]["state"] == "invalid"
    assert snapshot(base) == before


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as profile:
        check(Path(sys.argv[1]).resolve(strict=True), Path(profile))
