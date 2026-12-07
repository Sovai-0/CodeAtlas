use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 2;
pub const GRAPH_KINDS: [&str; 8] = [
    "files",
    "dependencies",
    "calls",
    "architecture",
    "dataflow",
    "api",
    "impact",
    "tests",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Span {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub language: String,
    pub span: Span,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Edge {
    pub source: String,
    pub target: String,
    pub kind: String,
    pub confidence: Confidence,
    pub evidence: Span,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<DataOperation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataOperation {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Explicit,
    Resolved,
    Inferred,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reference {
    pub source: String,
    pub query: String,
    pub kind: String,
    pub evidence: Span,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<DataOperation>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Analysis {
    pub language: String,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub references: Vec<Reference>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub unresolved: Vec<Reference>,
    pub truncated: bool,
}

pub fn file_id(path: &str) -> String {
    format!("file:{path}")
}

pub fn module_id(path: &str) -> String {
    format!("module:{path}")
}
