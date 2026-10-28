use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::BackendError;
use crate::scope::{FlowEdge, FlowNode, GraphScanHelpers, ScopeHelpers};

/// Upper bound of children returned for one folder so large folders stay readable.
const MAX_CHILDREN: usize = 300;
/// Files larger than this are listed but never parsed for symbols.
const MAX_PARSE_BYTES: u64 = 1024 * 1024;

const SKIP_NAMES: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "build",
    ".git",
    ".next",
    "vendor",
    "__pycache__",
];

pub struct ExploreInput<'a> {
    pub workspace_root: &'a Path,
    /// Workspace-relative folder or file path. `"."` is the repository root.
    pub path: &'a str,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorerLevel {
    pub path: String,
    pub kind: String,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub truncated: bool,
}

struct SymbolEntry {
    name: String,
    kind: String,
    line: u32,
    signature: String,
}

pub struct ExplorerHelpers;

impl ExplorerHelpers {
    /// Returns one drill-down level: folder children, or file symbols.
    pub fn explore_level(input: &ExploreInput<'_>) -> Result<ExplorerLevel, BackendError> {
        let ExploreInput {
            workspace_root,
            path,
        } = *input;
        let rel = ScopeHelpers::normalize_rel_folder(path);
        let abs = Self::resolve_inside(workspace_root, &rel)?;

        if abs.is_file() {
            return Self::explore_file(&rel, &abs);
        }
        if !abs.is_dir() {
            return Err(BackendError::NotFound {
                item: format!("path {rel}"),
            });
        }
        Self::explore_folder(&rel, &abs)
    }

    fn resolve_inside(workspace_root: &Path, rel: &str) -> Result<PathBuf, BackendError> {
        if rel == "." {
            return Ok(workspace_root.to_path_buf());
        }
        if rel.split('/').any(|part| part == ".." || part.is_empty()) {
            return Err(BackendError::InvalidPath {
                reason: format!("path '{rel}' must stay inside the workspace"),
            });
        }
        Ok(workspace_root.join(rel))
    }

    fn explore_folder(rel: &str, dir: &Path) -> Result<ExplorerLevel, BackendError> {
        let entries = std::fs::read_dir(dir).map_err(|source| BackendError::Io {
            path: dir.display().to_string(),
            source,
        })?;

        let mut folders = Vec::new();
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || SKIP_NAMES.contains(&name.as_str()) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                folders.push(name);
            } else if path.is_file() {
                files.push(name);
            }
        }
        folders.sort();
        files.sort();

        let total = folders.len() + files.len();
        let parent_slug = GraphScanHelpers::slug_for(rel);
        let mut nodes = Vec::new();

        for name in folders.iter().take(MAX_CHILDREN) {
            let child_rel = Self::join_rel(rel, name);
            let child_dir = dir.join(name);
            let child_count = Self::count_entries(&child_dir);
            let has_agents_md = child_dir.join("AGENTS.md").exists();
            let has_connor_file = child_dir.join(".connor").exists();
            let is_crate = child_dir.join("Cargo.toml").exists();
            let is_package = child_dir.join("package.json").exists();
            let marker = if is_crate {
                "cargo crate"
            } else if is_package {
                "node package"
            } else {
                "folder"
            };
            nodes.push(FlowNode {
                id: GraphScanHelpers::slug_for(&child_rel),
                slug: GraphScanHelpers::slug_for(&child_rel),
                folder: child_rel.clone(),
                parent: Some(parent_slug.clone()),
                title: name.clone(),
                one_liner: format!("{marker} · {child_count} item(s)"),
                paragraph: format!("Folder '{child_rel}' with {child_count} direct entries."),
                spec: Vec::new(),
                has_agents_md,
                has_connor_file,
                stale: false,
                x: 0.0,
                y: 0.0,
                kind: "folder".to_string(),
                line: None,
                language: None,
                child_count,
                loc: 0,
                signature: None,
                entry: false,
            });
        }

        for name in files.iter().take(MAX_CHILDREN.saturating_sub(nodes.len())) {
            let child_rel = Self::join_rel(rel, name);
            let file_path = dir.join(name);
            let meta = std::fs::metadata(&file_path).ok();
            let size = meta.as_ref().map_or(0, std::fs::Metadata::len);
            let language = Self::language_for(name);
            let human_size = Self::human_size(size);
            let summary = match language.as_deref() {
                Some(lang) => format!("{lang} · {human_size}"),
                None => format!("file · {human_size}"),
            };
            nodes.push(FlowNode {
                id: GraphScanHelpers::slug_for(&child_rel),
                slug: GraphScanHelpers::slug_for(&child_rel),
                folder: child_rel.clone(),
                parent: Some(parent_slug.clone()),
                title: name.clone(),
                one_liner: summary,
                paragraph: format!("File '{child_rel}' ({human_size})."),
                spec: Vec::new(),
                has_agents_md: false,
                has_connor_file: false,
                stale: false,
                x: 0.0,
                y: 0.0,
                kind: "file".to_string(),
                line: None,
                language,
                child_count: 0,
                loc: 0,
                signature: None,
                entry: false,
            });
        }

        let edges = Self::intra_folder_edges(rel, dir, &files);

        Ok(ExplorerLevel {
            path: rel.to_string(),
            kind: "folder".to_string(),
            nodes,
            edges,
            truncated: total > MAX_CHILDREN,
        })
    }

    fn explore_file(rel: &str, path: &Path) -> Result<ExplorerLevel, BackendError> {
        let file_slug = GraphScanHelpers::slug_for(rel);
        let name = rel.rsplit('/').next().unwrap_or(rel).to_string();
        let language = Self::language_for(&name);
        let size = std::fs::metadata(path).map_or(0, |m| m.len());

        let mut nodes = Vec::new();
        if size <= MAX_PARSE_BYTES
            && let Some(lang) = language.as_deref()
            && let Ok(source) = std::fs::read_to_string(path)
        {
            for symbol in Self::collect_symbols(lang, &source) {
                nodes.push(FlowNode {
                    id: format!("{file_slug}::sym::{}::{}", symbol.line, symbol.name),
                    slug: format!("{file_slug}::sym::{}::{}", symbol.line, symbol.name),
                    folder: rel.to_string(),
                    parent: Some(file_slug.clone()),
                    title: symbol.name,
                    one_liner: symbol.signature,
                    paragraph: format!("{} at {rel}:{}", symbol.kind, symbol.line),
                    spec: Vec::new(),
                    has_agents_md: false,
                    has_connor_file: false,
                    stale: false,
                    x: 0.0,
                    y: 0.0,
                    kind: symbol.kind,
                    line: Some(symbol.line),
                    language: language.clone(),
                    child_count: 0,
                    loc: 0,
                    signature: None,
                    entry: false,
                });
            }
        }

        Ok(ExplorerLevel {
            path: rel.to_string(),
            kind: "file".to_string(),
            nodes,
            edges: Vec::new(),
            truncated: size > MAX_PARSE_BYTES,
        })
    }

    fn join_rel(rel: &str, name: &str) -> String {
        if rel == "." {
            name.to_string()
        } else {
            format!("{rel}/{name}")
        }
    }

    fn count_entries(dir: &Path) -> usize {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                !name.starts_with('.') && !SKIP_NAMES.contains(&name.as_str())
            })
            .count()
    }

    fn human_size(bytes: u64) -> String {
        if bytes < 1024 {
            format!("{bytes} B")
        } else if bytes < 1024 * 1024 {
            format!("{:.1} KB", bytes as f64 / 1024.0)
        } else {
            format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
        }
    }

    fn language_for(name: &str) -> Option<String> {
        let ext = name.rsplit_once('.').map(|(_, ext)| ext)?;
        let lang = match ext {
            "rs" => "Rust",
            "ts" | "tsx" | "mts" | "cts" => "TypeScript",
            "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
            "json" | "jsonc" => "JSON",
            "md" | "mdx" => "Markdown",
            "toml" => "TOML",
            "css" => "CSS",
            "html" => "HTML",
            "py" => "Python",
            "sh" => "Shell",
            "yml" | "yaml" => "YAML",
            _ => return None,
        };
        Some(lang.to_string())
    }

    /// Finds import/dependency lines between sibling files inside one folder.
    fn intra_folder_edges(rel: &str, dir: &Path, files: &[String]) -> Vec<FlowEdge> {
        let mut edges = Vec::new();
        let stems: Vec<(String, String)> = files
            .iter()
            .filter_map(|name| {
                let stem = name.rsplit_once('.').map(|(stem, _)| stem.to_string())?;
                if matches!(stem.as_str(), "index" | "mod" | "lib" | "main") {
                    return None;
                }
                Some((stem, name.clone()))
            })
            .collect();

        for source_name in files {
            let Some(source_lang) = Self::language_for(source_name) else {
                continue;
            };
            let source_path = dir.join(source_name);
            let Ok(meta) = std::fs::metadata(&source_path) else {
                continue;
            };
            if meta.len() > MAX_PARSE_BYTES {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(&source_path) else {
                continue;
            };

            for (stem, target_name) in &stems {
                if target_name == source_name {
                    continue;
                }
                let tokens = Self::import_tokens(source_lang.as_str(), stem);
                if let Some(line_no) = Self::first_matching_line(&source, &tokens) {
                    edges.push(FlowEdge {
                        from: GraphScanHelpers::slug_for(&Self::join_rel(rel, source_name)),
                        to: GraphScanHelpers::slug_for(&Self::join_rel(rel, target_name)),
                        kind: "call-import".to_string(),
                        label: Some(format!("imports {stem}")),
                        evidence: Some(format!("{}:{line_no}", Self::join_rel(rel, source_name))),
                        inferred: false,
                        data_type: None,
                    });
                }
            }
        }
        edges
    }

    fn import_tokens(language: &str, stem: &str) -> Vec<String> {
        match language {
            "Rust" => vec![
                format!("::{stem}::"),
                format!("::{stem};"),
                format!("mod {stem};"),
                format!("use {stem}"),
            ],
            "TypeScript" | "JavaScript" => vec![
                format!("./{stem}\""),
                format!("./{stem}'"),
                format!("./{stem}/"),
                format!("/{stem}\""),
                format!("/{stem}'"),
            ],
            _ => Vec::new(),
        }
    }

    fn first_matching_line(source: &str, tokens: &[String]) -> Option<usize> {
        if tokens.is_empty() {
            return None;
        }
        source.lines().enumerate().find_map(|(idx, line)| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") || trimmed.starts_with('*') {
                return None;
            }
            if tokens.iter().any(|token| line.contains(token)) {
                Some(idx + 1)
            } else {
                None
            }
        })
    }

    fn collect_symbols(language: &str, source: &str) -> Vec<SymbolEntry> {
        match language {
            "Rust" => Self::collect_rust_symbols(source),
            "TypeScript" | "JavaScript" => Self::collect_ts_symbols(source),
            _ => Vec::new(),
        }
    }

    fn collect_rust_symbols(source: &str) -> Vec<SymbolEntry> {
        let mut parser = tree_sitter::Parser::new();
        let language = tree_sitter_rust::LANGUAGE.into();
        if parser.set_language(&language).is_err() {
            return Vec::new();
        }
        let Some(tree) = parser.parse(source, None) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        Self::walk_rust(tree.root_node(), source, &mut out);
        out
    }

    fn walk_rust(node: tree_sitter::Node<'_>, source: &str, out: &mut Vec<SymbolEntry>) {
        let kind = node.kind();
        let captured = match kind {
            "function_item" | "struct_item" | "enum_item" | "trait_item" | "type_item"
            | "const_item" | "static_item" | "macro_definition" | "union_item" | "mod_item" => {
                Self::push_symbol(node, source, kind, out);
                true
            }
            "impl_item" => {
                let target = node
                    .child_by_field_name("type")
                    .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                    .unwrap_or("block");
                out.push(SymbolEntry {
                    name: format!("impl {target}"),
                    kind: "impl".to_string(),
                    line: node.start_position().row as u32 + 1,
                    signature: format!("impl {target}"),
                });
                false
            }
            _ => false,
        };

        if captured && kind == "function_item" {
            // Do not descend into function bodies: nested items there are local details.
            return;
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            Self::walk_rust(child, source, out);
        }
    }

    fn collect_ts_symbols(source: &str) -> Vec<SymbolEntry> {
        let mut parser = tree_sitter::Parser::new();
        let language = tree_sitter_typescript::LANGUAGE_TSX.into();
        if parser.set_language(&language).is_err() {
            return Vec::new();
        }
        let Some(tree) = parser.parse(source, None) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        Self::walk_ts(tree.root_node(), source, &mut out);
        out
    }

    fn walk_ts(node: tree_sitter::Node<'_>, source: &str, out: &mut Vec<SymbolEntry>) {
        let kind = node.kind();
        let mut captured = false;
        if matches!(
            kind,
            "function_declaration"
                | "class_declaration"
                | "interface_declaration"
                | "type_alias_declaration"
                | "enum_declaration"
                | "method_definition"
                | "public_field_definition"
                | "abstract_method_signature"
        ) {
            captured = Self::push_symbol(node, source, kind, out);
        } else if kind == "export_statement" {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                Self::walk_ts(child, source, out);
            }
            return;
        }

        if captured && matches!(kind, "function_declaration" | "method_definition") {
            return;
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            Self::walk_ts(child, source, out);
        }
    }

    fn push_symbol(
        node: tree_sitter::Node<'_>,
        source: &str,
        kind: &str,
        out: &mut Vec<SymbolEntry>,
    ) -> bool {
        let Some(name) = node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .map(str::to_string)
        else {
            return false;
        };
        let signature = node
            .utf8_text(source.as_bytes())
            .map(Self::signature_line)
            .unwrap_or_default();
        out.push(SymbolEntry {
            name,
            kind: Self::symbol_kind(kind),
            line: node.start_position().row as u32 + 1,
            signature,
        });
        true
    }

    fn symbol_kind(node_kind: &str) -> String {
        let label = match node_kind {
            "function_item" | "function_declaration" => "fn",
            "struct_item" => "struct",
            "enum_item" | "enum_declaration" => "enum",
            "trait_item" | "interface_declaration" => "trait",
            "impl_item" => "impl",
            "type_item" | "type_alias_declaration" => "type",
            "const_item" => "const",
            "static_item" => "static",
            "macro_definition" => "macro",
            "union_item" => "union",
            "mod_item" => "mod",
            "class_declaration" => "class",
            "method_definition" => "method",
            "public_field_definition" => "field",
            "abstract_method_signature" => "method",
            _ => "item",
        };
        label.to_string()
    }

    fn signature_line(text: &str) -> String {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("//") {
                continue;
            }
            let clipped: String = trimmed.chars().take(88).collect();
            let clipped = clipped.replace('\t', " ");
            if trimmed.ends_with('{') {
                return clipped.trim_end_matches('{').trim_end().to_string() + " …";
            }
            return clipped;
        }
        String::new()
    }
}
