use atlas_contract::{file_id, Analysis, Confidence, Edge, Node, Reference, Span};
use std::collections::{BTreeMap, BTreeSet};

pub const KIND_CONTAINS: &str = "contains";
pub const KIND_IMPORT: &str = "import";
pub const KIND_CALL: &str = "call";
pub const KIND_INHERITS: &str = "inherits";
pub const KIND_REFERENCES: &str = "references";
pub const KIND_ROUTE: &str = "route";
pub const KIND_API_CLIENT: &str = "api_client";
pub const KIND_DATAFLOW: &str = "dataflow";
pub const KIND_DATABASE: &str = "database";
pub const KIND_TEST: &str = "test";
pub const KIND_ASSET: &str = "asset";
pub const KIND_ENTRY_POINT: &str = "entry_point";
pub const KIND_EXTERNAL_DEPENDENCY: &str = "external_dependency";

pub fn normalize_logical_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    let leading_slash = replaced.starts_with('/');
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last() {
                    if *last != ".." {
                        parts.pop();
                        continue;
                    }
                }
                if !leading_slash {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    if leading_slash {
        format!("/{}", parts.join("/"))
    } else if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

pub fn file_display_name(path: &str) -> String {
    let norm = path.replace('\\', "/");
    norm.rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

pub fn make_span(path: &str, start_line: u32, end_line: u32) -> Span {
    let s = start_line.max(1);
    let e = end_line.max(s);
    Span {
        path: path.to_string(),
        start_line: s,
        end_line: e,
    }
}

pub struct AnalysisBuilder {
    path: String,
    language: String,
    total_lines: u32,
    file_node_id: String,
    id_counts: BTreeMap<String, usize>,
    edge_keys: BTreeSet<(String, String, String, u32, u32)>,
    ref_keys: BTreeSet<(
        String,
        String,
        String,
        u32,
        u32,
        Option<atlas_contract::DataOperation>,
    )>,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub references: Vec<Reference>,
    pub diagnostics: Vec<String>,
}

impl AnalysisBuilder {
    pub fn new(path: &str, language: &str, source: &str) -> Self {
        let total_lines = source.lines().count().max(1) as u32;
        let f_id = file_id(path);
        let mut id_counts = BTreeMap::new();
        id_counts.insert(f_id.clone(), 1);

        let file_node = Node {
            id: f_id.clone(),
            name: file_display_name(path),
            kind: "file".to_string(),
            language: language.to_string(),
            span: make_span(path, 1, total_lines),
            metadata: BTreeMap::new(),
        };

        Self {
            path: path.to_string(),
            language: language.to_string(),
            total_lines,
            file_node_id: f_id,
            id_counts,
            edge_keys: BTreeSet::new(),
            ref_keys: BTreeSet::new(),
            nodes: vec![file_node],
            edges: Vec::new(),
            references: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn file_node_id(&self) -> &str {
        &self.file_node_id
    }

    pub fn set_file_metadata(&mut self, key: &str, value: impl Into<String>) {
        if let Some(first) = self.nodes.first_mut() {
            first.metadata.insert(key.to_string(), value.into());
        }
    }

    pub fn alloc_stable_id(&mut self, base_id: &str) -> String {
        let count = self.id_counts.entry(base_id.to_string()).or_insert(0);
        *count += 1;
        if *count == 1 {
            base_id.to_string()
        } else {
            format!("{base_id}#{}", *count)
        }
    }

    pub fn span(&self, start_line: u32, end_line: u32) -> Span {
        make_span(
            &self.path,
            start_line.min(self.total_lines).max(1),
            end_line.min(self.total_lines).max(start_line.max(1)),
        )
    }

    pub fn add_symbol_node(
        &mut self,
        kind: &str,
        name: &str,
        qualified_name: &str,
        start_line: u32,
        end_line: u32,
        parent_id: Option<&str>,
        mut metadata: BTreeMap<String, String>,
    ) -> String {
        let clean_qname = if qualified_name.is_empty() {
            name
        } else {
            qualified_name
        };
        let prefix = match kind {
            KIND_ROUTE | KIND_API_CLIENT | KIND_DATABASE | KIND_TEST | KIND_ASSET
            | KIND_ENTRY_POINT => kind,
            _ => "symbol",
        };
        let base_id = if prefix == "symbol" {
            format!("symbol:{}:{kind}:{clean_qname}", self.path)
        } else {
            format!("{prefix}:{}:{clean_qname}", self.path)
        };
        let id = self.alloc_stable_id(&base_id);
        if clean_qname != name {
            metadata
                .entry("qualified_name".to_string())
                .or_insert_with(|| clean_qname.to_string());
        }
        let span = self.span(start_line, end_line);
        self.nodes.push(Node {
            id: id.clone(),
            name: name.to_string(),
            kind: kind.to_string(),
            language: self.language.clone(),
            span: span.clone(),
            metadata,
        });

        let container = parent_id.unwrap_or(&self.file_node_id).to_string();
        self.add_edge(
            &container,
            &id,
            KIND_CONTAINS,
            Confidence::Explicit,
            span,
            format!("{} contains {}", container, clean_qname),
        );

        id
    }

    pub fn add_external_dependency(
        &mut self,
        dep_name: &str,
        source_id: Option<&str>,
        line: u32,
        mut metadata: BTreeMap<String, String>,
        reason: impl Into<String>,
    ) -> String {
        let trimmed = dep_name.trim();
        let id = format!("external_dependency:{trimmed}");
        let span = self.span(line, line);
        if !self.nodes.iter().any(|n| n.id == id) {
            metadata
                .entry("source_file".to_string())
                .or_insert_with(|| self.path.clone());
            self.nodes.push(Node {
                id: id.clone(),
                name: trimmed.to_string(),
                kind: KIND_EXTERNAL_DEPENDENCY.to_string(),
                language: self.language.clone(),
                span: span.clone(),
                metadata,
            });
        }
        let from = source_id.unwrap_or(&self.file_node_id).to_string();
        self.add_edge(
            &from,
            &id,
            KIND_EXTERNAL_DEPENDENCY,
            Confidence::Explicit,
            span,
            reason.into(),
        );
        id
    }

    pub fn add_entry_point(
        &mut self,
        name: &str,
        target_symbol_id: Option<&str>,
        line: u32,
        end_line: u32,
    ) -> String {
        let mut meta = BTreeMap::new();
        if let Some(sym) = target_symbol_id {
            meta.insert("symbol_id".to_string(), sym.to_string());
        }
        let ep_id = self.add_symbol_node(KIND_ENTRY_POINT, name, name, line, end_line, None, meta);
        let span = self.span(line, end_line);
        if let Some(sym_id) = target_symbol_id {
            self.add_edge(
                &ep_id,
                sym_id,
                KIND_ENTRY_POINT,
                Confidence::Explicit,
                span,
                format!("entry point '{name}' invokes {sym_id}"),
            );
        } else {
            let f_id = self.file_node_id.clone();
            self.add_edge(
                &f_id,
                &ep_id,
                KIND_ENTRY_POINT,
                Confidence::Explicit,
                span,
                format!("file entry point '{name}'"),
            );
        }
        ep_id
    }

    pub fn add_route(
        &mut self,
        method: &str,
        route_path: &str,
        handler_id: Option<&str>,
        start_line: u32,
        end_line: u32,
    ) -> String {
        let upper_method = method.trim().to_ascii_uppercase();
        let clean_route = if route_path.trim().is_empty() {
            "/"
        } else {
            route_path.trim()
        };
        let display = format!("{upper_method} {clean_route}");
        let qname = format!("{upper_method}:{clean_route}");
        let mut meta = BTreeMap::new();
        meta.insert("method".to_string(), upper_method);
        meta.insert("route_path".to_string(), clean_route.to_string());
        let parent = handler_id.map(|s| s.to_string());
        let route_id = self.add_symbol_node(
            KIND_ROUTE,
            &display,
            &qname,
            start_line,
            end_line,
            parent.as_deref(),
            meta,
        );
        let owner = parent.unwrap_or_else(|| self.file_node_id.clone());
        let span = self.span(start_line, end_line);
        self.add_edge(
            &owner,
            &route_id,
            KIND_ROUTE,
            Confidence::Explicit,
            span,
            format!("defines HTTP route {display}"),
        );
        route_id
    }

    pub fn add_asset_reference(
        &mut self,
        asset_path: &str,
        owner_id: Option<&str>,
        line: u32,
    ) -> String {
        let trimmed = asset_path.trim();
        let owner = owner_id
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.file_node_id.clone());
        if is_external_url(trimmed) {
            return self.add_external_dependency(
                trimmed,
                Some(&owner),
                line,
                BTreeMap::new(),
                format!("external asset URL '{trimmed}'"),
            );
        }
        let mut meta = BTreeMap::new();
        meta.insert("asset_path".to_string(), trimmed.to_string());
        let asset_id =
            self.add_symbol_node(KIND_ASSET, trimmed, trimmed, line, line, Some(&owner), meta);
        let span = self.span(line, line);
        self.add_edge(
            &owner,
            &asset_id,
            KIND_ASSET,
            Confidence::Explicit,
            span.clone(),
            format!("declares asset '{trimmed}'"),
        );
        self.add_reference(&asset_id, trimmed, KIND_ASSET, span);
        asset_id
    }

    pub fn add_edge(
        &mut self,
        source: &str,
        target: &str,
        kind: &str,
        confidence: Confidence,
        evidence: Span,
        reason: impl Into<String>,
    ) {
        if source.is_empty() || target.is_empty() {
            return;
        }
        let key = (
            source.to_string(),
            target.to_string(),
            kind.to_string(),
            evidence.start_line,
            evidence.end_line,
        );
        if self.edge_keys.insert(key) {
            self.edges.push(Edge {
                source: source.to_string(),
                target: target.to_string(),
                kind: kind.to_string(),
                confidence,
                evidence,
                reason: reason.into(),
                operation: None,
            });
        }
    }

    pub fn add_reference(&mut self, source: &str, query: &str, kind: &str, evidence: Span) {
        self.add_reference_with_operation(source, query, kind, evidence, None);
    }

    pub fn add_reference_with_operation(
        &mut self,
        source: &str,
        query: &str,
        kind: &str,
        evidence: Span,
        operation: Option<atlas_contract::DataOperation>,
    ) {
        let q = query.trim();
        if source.is_empty() || q.is_empty() {
            return;
        }
        let key = (
            source.to_string(),
            q.to_string(),
            kind.to_string(),
            evidence.start_line,
            evidence.end_line,
            operation,
        );
        if self.ref_keys.insert(key) {
            self.references.push(Reference {
                source: source.to_string(),
                query: q.to_string(),
                kind: kind.to_string(),
                evidence,
                operation,
            });
        }
    }

    pub fn add_diagnostic(&mut self, msg: impl Into<String>) {
        self.diagnostics.push(msg.into());
    }

    /// Resolves unambiguous intra-file symbol edges (`call`, `inherits`, `database`, `test`, `references`)
    /// while leaving imported, missing, or multi-candidate ambiguous symbols as `Reference`s.
    pub fn build(self) -> Analysis {
        Analysis {
            language: self.language,
            nodes: self.nodes,
            edges: self.edges,
            references: self.references,
            diagnostics: self.diagnostics,
        }
    }
}

pub fn symbol_matches_kind(node_kind: &str, edge_kind: &str) -> bool {
    match edge_kind {
        KIND_DATABASE => node_kind == KIND_DATABASE,
        KIND_ROUTE | KIND_API_CLIENT => node_kind == KIND_ROUTE,
        KIND_INHERITS => matches!(
            node_kind,
            "class" | "struct" | "interface" | "trait" | "enum" | "type"
        ),
        KIND_CALL => matches!(
            node_kind,
            "function" | "method" | "class" | "struct" | KIND_ENTRY_POINT | KIND_TEST
        ),
        _ => node_kind != "file" && node_kind != KIND_EXTERNAL_DEPENDENCY,
    }
}

pub fn is_external_url(s: &str) -> bool {
    s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("//")
        || s.starts_with("npm:")
        || s.starts_with("jsr:")
        || s.starts_with("node:")
}
