# Security Policy

## Local-First Privacy Architecture

CodeAtlas is designed from the ground up to operate **locally and offline**:

- **Zero Cloud Calls or Telemetry:** Source files, AST symbols, SQLite databases (`.codeatlas/index.db`), and semantic vector embeddings never leave your machine. Semantic search runs locally via a bundled quantized INT8 ONNX model (`multilingual-e5-small`).
- **Pre-Index Secret Redaction (`crates/core/src/privacy.rs`):** `.env*`, private keys (`.pem`, `.key`, `.p12`, `.pfx`), credentials files, and high-entropy API token literals are automatically skipped or redacted before entering the SQLite FTS5 index, `[proof]` excerpts, or ONNX embeddings.
- **Symlink & Reparse-Point Guardrails:** Both indexing and `source` inspection verify `symlink_metadata()` (and Windows NTFS reparse points) on every path component so symlinks or junctions cannot escape a repository root or trick `.codeatlas` deletion into following external links.
- **Unindexed Workspace Silence:** Global `codeatlas serve` never creates `.codeatlas/` directories automatically behind your back and exposes `0` tools to Codex in unindexed directories.

## Supported Versions

| Version | Supported |
| --- | --- |
| `0.6.x` | Yes |
| `0.5.x` | Yes |
| `< 0.5.0` | Upgrade to `0.5.0+` |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities (such as path traversal, secret redaction bypasses, or MCP stdio injection).

Instead, use GitHub's [**Report a vulnerability**](https://github.com/Sovai-0/CodeAtlas/security/advisories/new) private advisory form in this repository. Include:
1. Affected CodeAtlas version and OS (`Windows`, `macOS`, or `Linux`).
2. Minimal reproduction steps or fixture repository layout.
3. Expected vs. observed behavior.

We aim to acknowledge reports within 72 hours and ship a verified fix before disclosure.
