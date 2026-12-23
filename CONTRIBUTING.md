# Contributing to CodeAtlas

Thank you for helping improve CodeAtlas!

## Core Engineering Principles

1. **Optimize End-to-End Agent Turns, Not Just Single Tool Payload Bytes:**
   A slightly richer first-turn `atlas_context` (`L2`) that includes `[read]` windows, `[chain]`, `[proof]`, and the target test saves 3–6 redundant agent round-trips — worth 20x–50x more tokens than shaving 100 bytes off an incomplete response.
2. **Keep the MCP Surface Strictly at 7 Tools:**
   `atlas_context`, `atlas_inspect`, `atlas_search`, `atlas_delta`, `atlas_memory`, `atlas_handoff`, and `atlas_refresh`. Expose new capabilities as modes or options rather than multiplying tool definitions.
3. **Zero Repo-Specific Hardcoding:**
   Heuristics in `crates/engine` and `crates/core` must work across arbitrary polyglot repositories and natural languages.
4. **Strict Unindexed Isolation & Privacy:**
   Never create `.codeatlas/` automatically during `codeatlas serve`, never cross `.git` boundaries when walking parent directories, and keep secret redaction (`crates/core/src/privacy.rs`) intact.

## Local Development Setup

Prerequisites:
- **Rust** (stable toolchain with `rustfmt`)
- **Node.js 22+** & `npm`
- **Python 3.10+** (stages the quantized ONNX model and runs the MCP protocol smoke suite)
- On Ubuntu/Debian Linux (for building `codeatlas-desktop` only):
  `sudo apt-get install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf`

### Build & Verify

```sh
# 1. Download and verify the bundled INT8 multilingual-e5-small ONNX model
python scripts/stage_model.py

# 2. Build the React + Cytoscape UI
npm --prefix ui ci
npm --prefix ui run build

# 3. Format check & run all Rust workspace unit/integration tests
cargo fmt --all -- --check
cargo test --workspace --locked

# 4. Build release CLI/MCP binary & run end-to-end 7-tool stdio MCP smoke test
cargo build --release --locked -p codeatlas
python scripts/smoke.py target/release/codeatlas
```

## License

By submitting a pull request, you agree that your contribution is provided under the repository's [LICENSE](LICENSE) (Apache License 2.0 with Commons Clause License Condition v1.0).
