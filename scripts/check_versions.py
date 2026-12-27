"""Fail before packaging if CodeAtlas components or the release tag disagree."""
import json
import os
from pathlib import Path
import tomllib


ROOT = Path(__file__).resolve().parents[1]


def read(name):
    return json.loads((ROOT / name).read_text(encoding="utf8"))


def main():
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf8"))
    version = manifest["workspace"]["package"]["version"]
    server = read("server.json")
    lock = read("ui/package-lock.json")
    versions = {
        "Desktop": read("apps/desktop/tauri.conf.json")["version"],
        "UI": read("ui/package.json")["version"],
        "UI lock": lock["version"],
        "UI root package": lock["packages"][""]["version"],
        "MCP metadata": server["version"],
        "MCP package": server["packages"][0]["version"],
    }
    for name, value in versions.items():
        if value != version:
            raise SystemExit(f"{name} has {value}, expected {version}")
    tag = f"v{version}"
    if not server["packages"][0]["identifier"].endswith("/releases/tag/" + tag):
        raise SystemExit(f"server.json must refer to {tag}")
    ref = os.environ.get("GITHUB_REF", "")
    if ref.startswith("refs/tags/") and ref != "refs/tags/" + tag:
        raise SystemExit(f"Tag {ref} does not match {tag}")
    print(f"CodeAtlas {version} manifests agree")


if __name__ == "__main__":
    main()
