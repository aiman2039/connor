mod git_status;

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::BackendError;
pub use git_status::{TreeGitStatus, TreeStatus, TreeStatusEntry, TreeStatusHelpers};

use crate::scope::{FlowEdge, FlowNode, GraphScanHelpers, META_FILE, ScopeHelpers};

/// Upper bound of children returned for one folder so large folders stay readable.
const MAX_CHILDREN: usize = 300;
/// The same for the Files tree (`all`), which shows a folder as it is.
const MAX_TREE_CHILDREN: usize = 5000;
/// Folders that tools own: shown in the Files tree, never written from the UI.
const READ_ONLY_DIRS: &[&str] = &[
    ".git",
    ".connor-state",
    ".connor-cache",
    "target",
    "node_modules",
    ".next",
    "__pycache__",
];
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

/// A file's first bytes for the Inspector.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FilePreview {
    pub path: String,
    /// SHA-256 of the whole file; send it back when saving to detect conflicts.
    pub sha: String,
    pub size: u64,
    pub binary: bool,
    pub truncated: bool,
    pub text: String,
    /// Under a folder a tool owns (`.git`, `.connor-state`, `target`, …): saving is refused.
    pub read_only: bool,
}

pub struct ExploreInput<'a> {
    pub workspace_root: &'a Path,
    /// Workspace-relative folder or file path. `"."` is the repository root.
    pub path: &'a str,
    /// The Files tree: every entry (build output, VCS and Connor folders, secrets by name),
    /// up to [`MAX_TREE_CHILDREN`]. The chart leaves the noise out.
    pub all: bool,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ExploredLevel"))]
#[serde(rename_all = "camelCase")]
pub struct ExplorerLevel {
    pub path: String,
    pub kind: String,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub truncated: bool,
    /// Paths of the children under a tool-owned folder ([`ExplorerHelpers::read_only`]).
    pub read_only: Vec<String>,
    /// Paths of the children named like secrets (`.env*`): listed, never read.
    pub secrets: Vec<String>,
}

struct SymbolEntry {
    name: String,
    kind: String,
    line: u32,
    signature: String,
}

/// Code files of a folder, and the `(importer, imported)` pairs between them.
pub type SiblingImports = (Vec<String>, Vec<(String, String)>);

pub struct ExplorerHelpers;

impl ExplorerHelpers {
    /// Returns one drill-down level: folder children, or file symbols.
    pub fn explore_level(input: &ExploreInput<'_>) -> Result<ExplorerLevel, BackendError> {
        let ExploreInput {
            workspace_root,
            path,
            all,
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
        Self::explore_folder(&rel, &abs, all)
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

    fn explore_folder(rel: &str, dir: &Path, all: bool) -> Result<ExplorerLevel, BackendError> {
        let entries = std::fs::read_dir(dir).map_err(|source| BackendError::Io {
            path: dir.display().to_string(),
            source,
        })?;

        let mut folders = Vec::new();
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !all && Self::hidden(&name) {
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
        let cap = if all { MAX_TREE_CHILDREN } else { MAX_CHILDREN };
        let parent_slug = GraphScanHelpers::slug_for(rel);
        let mut nodes = Vec::new();

        for name in folders.iter().take(cap) {
            let child_rel = Self::join_rel(rel, name);
            let child_dir = dir.join(name);
            let child_count = Self::count_entries(&child_dir);
            let has_agents_md = child_dir.join("AGENTS.md").exists();
            let has_connor_file = child_dir.join(META_FILE).exists();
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
                status: Default::default(),
                freshness: Default::default(),
                x: 0.0,
                y: 0.0,
                kind: "folder".to_string(),
                line: None,
                language: None,
                child_count,
                loc: 0,
                signature: None,
                entry: false,
                role: None,
            });
        }

        for name in files.iter().take(cap.saturating_sub(nodes.len())) {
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
                status: Default::default(),
                freshness: Default::default(),
                x: 0.0,
                y: 0.0,
                kind: "file".to_string(),
                line: None,
                language,
                child_count: 0,
                loc: 0,
                signature: None,
                entry: false,
                role: None,
            });
        }

        let edges = Self::intra_folder_edges(rel, dir, &files);
        let read_only = nodes
            .iter()
            .filter(|n| Self::read_only(&n.folder))
            .map(|n| n.folder.clone())
            .collect();
        let secrets = nodes
            .iter()
            .filter(|n| n.kind == "file" && ScopeHelpers::secret_name(&n.title))
            .map(|n| n.folder.clone())
            .collect();

        Ok(ExplorerLevel {
            path: rel.to_string(),
            kind: "folder".to_string(),
            nodes,
            edges,
            truncated: total > cap,
            read_only,
            secrets,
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
                    status: Default::default(),
                    freshness: Default::default(),
                    x: 0.0,
                    y: 0.0,
                    kind: symbol.kind,
                    line: Some(symbol.line),
                    language: language.clone(),
                    child_count: 0,
                    loc: 0,
                    signature: None,
                    entry: false,
                    role: None,
                });
            }
        }

        Ok(ExplorerLevel {
            path: rel.to_string(),
            kind: "file".to_string(),
            nodes,
            edges: Vec::new(),
            truncated: size > MAX_PARSE_BYTES,
            read_only: Vec::new(),
            secrets: Vec::new(),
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
                !Self::hidden(&name)
            })
            .count()
    }

    /// Names the chart leaves out: build output, VCS internals, secrets (`.env*`), OS noise
    /// and Connor's own cache/state. Other dotfiles (`.connor.jsonc`, `.connor.md`,
    /// `.gitignore`, …) are shown. The Files tree (`all`) shows these too.
    pub fn hidden(name: &str) -> bool {
        SKIP_NAMES.contains(&name)
            || crate::scope::ScopeHelpers::secret_name(name)
            || matches!(
                name,
                ".DS_Store" | ".connor-cache" | ".connor-state" | ".idea" | ".vscode"
            )
    }

    /// True for a repo-relative path inside a folder a tool owns ([`READ_ONLY_DIRS`]): the
    /// UI shows it and refuses to save it.
    pub fn read_only(rel: &str) -> bool {
        rel.split('/').any(|part| READ_ONLY_DIRS.contains(&part))
    }

    /// A repo-relative path to an existing file inside the repo (no `..`, no absolute
    /// paths, no secret names, no symlink escapes) and its canonical path.
    fn resolve_file(
        workspace_root: &Path,
        path: &str,
    ) -> Result<(String, std::path::PathBuf), BackendError> {
        let rel = path.trim().trim_start_matches("./").to_string();
        let bad = |reason: &str| BackendError::InvalidPath {
            reason: format!("`{rel}`: {reason}"),
        };
        if rel.is_empty()
            || Path::new(&rel).is_absolute()
            || rel.split('/').any(|s| s == ".." || s.is_empty())
        {
            return Err(bad("not a repo-relative file path"));
        }
        if rel.split('/').any(ScopeHelpers::secret_name) {
            return Err(bad(
                "secret file (`.env*`): never read or written from the UI",
            ));
        }
        let root = workspace_root
            .canonicalize()
            .map_err(|source| BackendError::Io {
                path: workspace_root.display().to_string(),
                source,
            })?;
        let full = root
            .join(&rel)
            .canonicalize()
            .map_err(|_| bad("not found"))?;
        if !full.starts_with(&root) || !full.is_file() {
            return Err(bad("not a file in the repo"));
        }
        Ok((rel, full))
    }

    /// Replaces an existing text file. `expected_sha` must match the current content, so a
    /// change made since the editor loaded the file (e.g. by an agent) is never overwritten.
    pub fn save(
        workspace_root: &Path,
        path: &str,
        text: &str,
        expected_sha: &str,
    ) -> Result<String, BackendError> {
        let (rel, full) = Self::resolve_file(workspace_root, path)?;
        if Self::read_only(&rel) {
            return Err(BackendError::BadRequest {
                reason: format!(
                    "`{rel}` is read-only: a tool owns this folder (git, Connor, a build)"
                ),
            });
        }
        let current = std::fs::read(&full).map_err(|source| BackendError::Io {
            path: full.display().to_string(),
            source,
        })?;
        if current.contains(&0) {
            return Err(BackendError::BadRequest {
                reason: format!("`{rel}` is binary"),
            });
        }
        let current_sha =
            crate::scope::ScopeHelpers::sha256_hex(&String::from_utf8_lossy(&current));
        if current_sha != expected_sha {
            return Err(BackendError::Conflict {
                reason: format!("`{rel}` changed since it was opened; reload before saving"),
            });
        }
        std::fs::write(&full, text).map_err(|source| BackendError::Io {
            path: full.display().to_string(),
            source,
        })?;
        Ok(crate::scope::ScopeHelpers::sha256_hex(text))
    }

    /// First `max` bytes of a repo file as text, for the Inspector preview. Refuses paths
    /// outside the repo and hidden names (secrets, `.git`).
    pub fn preview(
        workspace_root: &Path,
        path: &str,
        max: usize,
    ) -> Result<FilePreview, BackendError> {
        let (rel, full) = Self::resolve_file(workspace_root, path)?;
        let io_error = |source| BackendError::Io {
            path: full.display().to_string(),
            source,
        };
        let file = std::fs::File::open(&full).map_err(io_error)?;
        let size = file.metadata().map_err(io_error)?.len();
        // One byte past `max` shows whether the file is larger. For a truncated file the
        // `sha` covers only these bytes; the editor is read-only then and never sends it.
        let mut bytes = Vec::new();
        file.take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        let truncated = bytes.len() > max;
        let head = &bytes[..bytes.len().min(max)];
        let binary = head.contains(&0);
        Ok(FilePreview {
            read_only: Self::read_only(&rel),
            path: rel,
            size,
            binary,
            truncated,
            sha: crate::scope::ScopeHelpers::sha256_hex(&String::from_utf8_lossy(&bytes)),
            text: if binary {
                String::new()
            } else {
                String::from_utf8_lossy(head).to_string()
            },
        })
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

    /// Rust, TypeScript and JavaScript files directly in `dir`, sorted, and the
    /// `(importer, imported)` pairs between them. `None` when `dir` cannot be read.
    pub fn sibling_imports(dir: &Path) -> Option<SiblingImports> {
        let mut files: Vec<String> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| {
                Self::language_for(name)
                    .is_some_and(|l| matches!(l.as_str(), "Rust" | "TypeScript" | "JavaScript"))
            })
            .collect();
        files.sort();
        let by_slug: std::collections::HashMap<String, &String> = files
            .iter()
            .map(|f| (GraphScanHelpers::slug_for(&Self::join_rel("x", f)), f))
            .collect();
        let imports = Self::intra_folder_edges("x", dir, &files)
            .iter()
            .filter_map(|e| {
                Some((
                    (*by_slug.get(&e.from)?).clone(),
                    (*by_slug.get(&e.to)?).clone(),
                ))
            })
            .collect();
        Some((files, imports))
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
                        marks: Default::default(),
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
            "TypeScript" | "JavaScript" => ["", ".js", ".jsx", ".mjs", ".ts", ".tsx"]
                .iter()
                .flat_map(|ext| [format!("/{stem}{ext}\""), format!("/{stem}{ext}'")])
                .chain([format!("./{stem}/")])
                .collect(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typescript_imports_match_with_or_without_an_extension() {
        for line in [
            "import { a } from './density.js';",
            "import { a } from \"./density.ts\";",
            "import { a } from './density';",
        ] {
            let tokens = ExplorerHelpers::import_tokens("TypeScript", "density");
            assert_eq!(ExplorerHelpers::first_matching_line(line, &tokens), Some(1));
        }
        let tokens = ExplorerHelpers::import_tokens("TypeScript", "density");
        assert_eq!(
            ExplorerHelpers::first_matching_line("import './densityMap.js';", &tokens),
            None
        );
    }

    #[test]
    fn dotfiles_show_but_secrets_and_git_stay_hidden() {
        for shown in [".connor.jsonc", ".connor.md", ".gitignore"] {
            assert!(!ExplorerHelpers::hidden(shown), "{shown}");
        }
        for hidden in [
            ".git",
            ".env",
            ".env.local",
            ".connor-state",
            "target",
            "node_modules",
        ] {
            assert!(ExplorerHelpers::hidden(hidden), "{hidden}");
        }
    }

    #[test]
    fn preview_reads_repo_files_and_refuses_the_rest() {
        let dir = crate::scope::TestRepo::new("preview");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/.connor.jsonc"), "{ \"title\": \"A\" }").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        std::fs::write(dir.join("big.txt"), "x".repeat(100)).unwrap();
        let p = ExplorerHelpers::preview(&dir, "a/.connor.jsonc", 1000).unwrap();
        assert_eq!(
            (p.text.as_str(), p.truncated, p.binary),
            ("{ \"title\": \"A\" }", false, false)
        );
        assert!(
            ExplorerHelpers::preview(&dir, "big.txt", 10)
                .unwrap()
                .truncated
        );
        // A sparse file far larger than memory: only the first bytes are read.
        let huge = std::fs::File::create(dir.join("huge.log")).unwrap();
        huge.set_len(1 << 33).unwrap();
        let p = ExplorerHelpers::preview(&dir, "huge.log", 1000).unwrap();
        assert_eq!((p.size, p.truncated), (1 << 33, true));
        std::fs::remove_file(dir.join("huge.log")).unwrap();
        for bad in [".env", "../x", "/etc/passwd", "a", "missing.txt"] {
            assert!(ExplorerHelpers::preview(&dir, bad, 1000).is_err(), "{bad}");
        }
    }

    #[test]
    fn files_tree_shows_everything_and_marks_tool_folders_read_only() {
        let dir = crate::scope::TestRepo::new("explore-all");
        for folder in [".git", ".connor-state/threads", "target/debug", "src"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        std::fs::write(dir.join(".connor-state/threads/t.jsonl"), "{}\n").unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn a() {}\n").unwrap();
        let level = |path: &str, all: bool| {
            ExplorerHelpers::explore_level(&ExploreInput {
                workspace_root: &dir,
                path,
                all,
            })
            .unwrap()
        };
        let names = |l: &ExplorerLevel| l.nodes.iter().map(|n| n.title.clone()).collect::<Vec<_>>();
        // The chart leaves tool folders and secrets out; the Files tree shows them.
        let chart = level(".", false);
        assert_eq!(names(&chart), vec!["src"]);
        let tree = level(".", true);
        for shown in [".connor-state", ".git", "target", "src", ".env"] {
            assert!(names(&tree).contains(&shown.to_string()), "{shown}");
        }
        assert_eq!(tree.read_only, vec![".connor-state", ".git", "target"]);
        assert_eq!(tree.secrets, vec![".env"]);
        assert_eq!(
            level(".connor-state/threads", true).read_only,
            vec![".connor-state/threads/t.jsonl"]
        );
        // A tool's file reads, marked read-only; saving it is refused. Secrets never read.
        let p = ExplorerHelpers::preview(&dir, ".connor-state/threads/t.jsonl", 1000).unwrap();
        assert!(p.read_only);
        assert!(
            !ExplorerHelpers::preview(&dir, "src/a.rs", 1000)
                .unwrap()
                .read_only
        );
        assert!(ExplorerHelpers::save(&dir, ".connor-state/threads/t.jsonl", "x", &p.sha).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join(".connor-state/threads/t.jsonl")).unwrap(),
            "{}\n"
        );
        assert!(ExplorerHelpers::preview(&dir, ".env", 1000).is_err());
    }
}
