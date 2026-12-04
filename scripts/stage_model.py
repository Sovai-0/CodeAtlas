"""Download and verify the quantized multilingual-e5-small ONNX model for offline bundling."""

from __future__ import annotations

import hashlib
import shutil
import sys
import urllib.request
from pathlib import Path

MODEL_REPO = "https://huggingface.co/Xenova/multilingual-e5-small/resolve/main"
FILES = {
    "model_quantized.onnx": f"{MODEL_REPO}/onnx/model_quantized.onnx",
    "tokenizer.json": f"{MODEL_REPO}/tokenizer.json",
    "config.json": f"{MODEL_REPO}/config.json",
}
MIN_SIZES = {
    "model_quantized.onnx": 100_000_000,
    "tokenizer.json": 10_000_000,
    "config.json": 200,
}


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def stage(target_dir: Path) -> None:
    target_dir.mkdir(parents=True, exist_ok=True)
    manifest_lines = []
    for name, url in FILES.items():
        dest = target_dir / name
        min_bytes = MIN_SIZES[name]
        if dest.is_file() and dest.stat().st_size >= min_bytes:
            digest = sha256_file(dest)
            print(f"[ok] {name} already staged ({dest.stat().st_size:,} bytes, sha256={digest[:16]}...)")
            manifest_lines.append(f"{digest}  {name}")
            continue

        tmp = target_dir / f"{name}.part"
        print(f"[download] {url} -> {dest}")
        req = urllib.request.Request(url, headers={"User-Agent": "CodeAtlas-Builder/0.2"})
        with urllib.request.urlopen(req, timeout=300) as response, tmp.open("wb") as out:
            shutil.copyfileobj(response, out, length=1024 * 1024)
        size = tmp.stat().st_size
        if size < min_bytes:
            tmp.unlink(missing_ok=True)
            raise RuntimeError(f"Downloaded {name} is unexpectedly small ({size} bytes)")
        tmp.replace(dest)
        digest = sha256_file(dest)
        print(f"[staged] {name} ({size:,} bytes, sha256={digest[:16]}...)")
        manifest_lines.append(f"{digest}  {name}")

    (target_dir / "SHA256SUMS").write_text("\n".join(manifest_lines) + "\n", encoding="utf-8")
    print(f"Model ready at {target_dir}")


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else repo_root / "models" / "multilingual-e5-small-int8"
    stage(out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
