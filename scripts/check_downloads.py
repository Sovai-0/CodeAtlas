"""Verify the latest release and the stable download links in both guides."""
import json
import re
import subprocess
import sys
from pathlib import Path


def check(tag):
    release = json.loads(subprocess.check_output([
        "gh", "release", "view", "--json", "tagName,assets"
    ]))
    if release["tagName"] != tag:
        raise SystemExit(f"{tag} is not the latest stable release")
    version = tag.removeprefix("v")
    installers = {f"CodeAtlas_{version}_{suffix}" for suffix in (
        "x64-setup.exe", "aarch64.dmg", "amd64.deb"
    )}
    portable = {"codeatlas-windows-x64.zip", "codeatlas-macos-arm64.tar.gz",
                "codeatlas-linux-x64.tar.gz", "SHA256SUMS.txt"}
    assets = {asset["name"] for asset in release["assets"] if asset["size"] > 0}
    missing = (installers | portable) - assets
    if missing:
        raise SystemExit(f"Missing release assets for {tag}: {sorted(missing)}")
    latest = "https://github.com/Sovai-0/CodeAtlas/releases/latest"
    expected = {latest} | {f"{latest}/download/{file}" for file in (installers | portable)}
    for name in ("README.md", "README.ru.md"):
        text = (Path(__file__).resolve().parents[1] / name).read_text(encoding="utf8")
        links = set(re.findall(r"\]\((https://github\.com/[^)]+/releases/[^)]+)\)", text))
        if links != expected:
            raise SystemExit(f"{name}: check release tag and download links against {tag}")
        print(f"{name}: download links and 7 assets verified for {tag}")


if __name__ == "__main__":
    check(sys.argv[1])
