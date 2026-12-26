"""Check pinned bilingual download links against GitHub release metadata."""
import json
import re
import subprocess
import sys
from pathlib import Path


def check(tag):
    release = json.loads(subprocess.check_output([
        "gh", "release", "view", tag, "--json", "url,assets"
    ]))
    urls = {asset["url"] for asset in release["assets"] if asset["size"] > 0}
    if len(urls) < 7:
        raise SystemExit(f"Incomplete release {tag}")
    for name in ("README.md", "README.ru.md"):
        text = (Path(__file__).resolve().parents[1] / name).read_text(encoding="utf8")
        links = set(re.findall(r"\]\((https://github\.com/[^)]+/releases/[^)]+)\)", text))
        if release["url"] not in links or links - {release["url"]} != urls:
            raise SystemExit(f"{name}: check release tag and download links against {tag}")
        print(f"{name}: {len(urls)} published assets verified")


if __name__ == "__main__":
    check(sys.argv[1])
