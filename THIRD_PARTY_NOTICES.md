# Third-Party Notices

CodeAtlas bundles or links against open-source components and model weights under permissive licenses:

## 1. Multilingual Embedding Model (`models/multilingual-e5-small-int8`)
- **Upstream Model:** [`intfloat/multilingual-e5-small`](https://huggingface.co/intfloat/multilingual-e5-small) (quantized to INT8 ONNX for local offline inference)
- **Authors:** Liang Wang, Nan Yang, Xiaolong Huang, Linjun Yang, Rangan Majumder, Furu Wei
- **License:** MIT License

## 2. Core Libraries & Grammars
- **Tree-sitter & Language Grammars** (`tree-sitter`, `tree-sitter-rust`, `tree-sitter-typescript`, `tree-sitter-javascript`, `tree-sitter-python`, `tree-sitter-go`, `tree-sitter-c`, `tree-sitter-cpp`, `tree-sitter-c-sharp`, `tree-sitter-java`, `tree-sitter-kotlin-ng`, `tree-sitter-bash`, `tree-sitter-powershell`, `tree-sitter-hlsl`, `tree-sitter-glsl`, `tree-sitter-sequel`, `tree-sitter-html`, `tree-sitter-css`, `tree-sitter-json`, `tree-sitter-toml`, `tree-sitter-yaml-ng`, `tree-sitter-md`) — MIT / Apache-2.0
- **ONNX Runtime (`ort`) & HuggingFace `tokenizers`** — Apache-2.0 / MIT
- **Tauri v2, `rmcp`, `rusqlite`, `tiktoken-rs`, `notify`, `rayon`, React & Cytoscape.js** — MIT / Apache-2.0

Full crate dependency metadata is recorded in `Cargo.lock` and `ui/package-lock.json`.
