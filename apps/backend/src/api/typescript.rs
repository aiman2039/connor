//! The exported TypeScript items of a component, from tree-sitter `export` analysis.
//!
//! scip-typescript sets no symbol visibility, so the index cannot say what a module
//! exports. The source text can: an item is public when an entry file of its component
//! exports it.
//!
//! - Entry files: the `index.*` file in the component's folder when there is one; else
//!   every source file the component owns (each can be imported). Test files
//!   (`*.test.*`, `*.spec.*`, `__tests__`) and `*.d.ts` files are not entries.
//! - Items: exported functions, classes (with their members that are not `private`,
//!   `protected` or `#private`), interfaces and enums (with their members), type aliases,
//!   namespaces, and `const` / `let` bindings. A binding whose value is a function is a
//!   `Function`.
//! - `export { a as b }` lists the declaration of `a` under the name `b`. `export … from
//!   './x'` and `export * from './x'` follow a relative path into that file. A re-export
//!   that cannot be followed (a package, an imported name) is listed as a `Reexport`.
//! - Signatures are the declaration text without the body, whitespace collapsed. A type
//!   that TypeScript infers is not in the text, so `const x = f()` is `const x`.
//! - An item's path is its defining file without the extension
//!   (`apps/web/src/chart/layout`), plus `::Type` for a member.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use tree_sitter::Node;

use super::ApiItem;

/// Extensions of files that can hold exports, in the order an import tries them.
const EXTENSIONS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];

/// Re-export chains longer than this are cut (a cycle ends earlier, at the repeated file).
const MAX_DEPTH: usize = 16;

/// One declaration of a file: its item and the items of its members.
#[derive(Clone)]
struct Declared {
    item: ApiItem,
    members: Vec<ApiItem>,
}

/// What one file exports.
#[derive(Clone, Default)]
struct FileExports {
    /// Exported name to its declarations (overloads give more than one).
    named: BTreeMap<String, Vec<Declared>>,
    /// Re-exports that could not be followed.
    opaque: Vec<ApiItem>,
}

/// Reads and parses files once.
pub(super) struct TsExports<'a> {
    workspace_root: &'a Path,
    cache: BTreeMap<String, FileExports>,
}

impl<'a> TsExports<'a> {
    pub(super) fn new(workspace_root: &'a Path) -> Self {
        Self {
            workspace_root,
            cache: BTreeMap::new(),
        }
    }

    /// True for a file that can be an entry: TypeScript or JavaScript source, not a test
    /// and not a declaration file.
    pub(super) fn is_source(file: &str) -> bool {
        let name = file.rsplit('/').next().unwrap_or(file);
        let known = name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext));
        let test = [".test.", ".spec."].iter().any(|m| name.contains(m))
            || file
                .split('/')
                .rev()
                .skip(1)
                .any(|seg| matches!(seg, "__tests__" | "tests" | "test"));
        known && !test && !name.contains(".d.")
    }

    /// The exported items of the component `folder`, which owns `files`
    /// (workspace-relative).
    pub(super) fn items(&mut self, folder: &str, files: &[&str]) -> Vec<ApiItem> {
        let sources: Vec<&str> = files
            .iter()
            .copied()
            .filter(|f| Self::is_source(f))
            .collect();
        let index: Vec<&str> = sources
            .iter()
            .copied()
            .filter(|f| {
                let (dir, name) = f.rsplit_once('/').unwrap_or((".", f));
                dir == folder && name.split('.').next() == Some("index")
            })
            .collect();
        let entries = if index.is_empty() { sources } else { index };
        let mut out = Vec::new();
        for entry in entries {
            let exports = self.exports(entry, &mut BTreeSet::new());
            for declared in exports.named.into_values().flatten() {
                out.push(declared.item);
                out.extend(declared.members);
            }
            out.extend(exports.opaque);
        }
        out
    }

    /// What `file` exports, with its re-exports followed. `open` holds the files on the
    /// way here.
    fn exports(&mut self, file: &str, open: &mut BTreeSet<String>) -> FileExports {
        if let Some(done) = self.cache.get(file) {
            return done.clone();
        }
        if open.len() >= MAX_DEPTH || !open.insert(file.to_string()) {
            return FileExports::default();
        }
        let exports = self.parse(file, open);
        open.remove(file);
        // A result cut by a cycle is not complete, so only a top-level result is kept.
        if open.is_empty() {
            self.cache.insert(file.to_string(), exports.clone());
        }
        exports
    }

    fn parse(&mut self, file: &str, open: &mut BTreeSet<String>) -> FileExports {
        let mut out = FileExports::default();
        let Ok(source) = std::fs::read_to_string(self.workspace_root.join(file)) else {
            return out;
        };
        let ext = file.rsplit_once('.').map_or("", |(_, ext)| ext);
        let language: tree_sitter::Language = if matches!(ext, "ts" | "mts" | "cts") {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        } else {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        };
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&language).is_err() {
            return out;
        }
        let Some(tree) = parser.parse(&source, None) else {
            return out;
        };
        let reader = Reader {
            source: &source,
            path: file.rsplit_once('.').map_or(file, |(stem, _)| stem),
        };
        let root = tree.root_node();
        // Every top-level declaration by name, for `export { a }`.
        let mut local: BTreeMap<String, Vec<Declared>> = BTreeMap::new();
        let mut cursor = root.walk();
        for child in root.named_children(&mut cursor) {
            let node = if child.kind() == "export_statement" {
                child.child_by_field_name("declaration")
            } else {
                Some(child)
            };
            for declared in node.into_iter().flat_map(|n| reader.declarations(n)) {
                local
                    .entry(declared.item.name.clone())
                    .or_default()
                    .push(declared);
            }
        }
        let mut cursor = root.walk();
        for child in root.named_children(&mut cursor) {
            if child.kind() != "export_statement" {
                continue;
            }
            let statement = Reader::collapse(reader.text(child).trim_end_matches(';'));
            let opaque = |name: &str| ApiItem {
                path: reader.path.to_string(),
                kind: "Reexport".to_string(),
                name: name.to_string(),
                signature: statement.clone(),
            };
            let target = child
                .child_by_field_name("source")
                .map(|s| reader.text(s).trim_matches(['"', '\'', '`']).to_string());
            let from = target.as_deref().map(|t| {
                Self::resolve(self.workspace_root, file, t).map(|f| self.exports(&f, open))
            });
            let is_default = Reader::has_token(child, "default");
            if let Some(declaration) = child.child_by_field_name("declaration") {
                for mut declared in reader.declarations(declaration) {
                    if is_default {
                        declared.item.name = "default".to_string();
                    }
                    out.named
                        .entry(declared.item.name.clone())
                        .or_default()
                        .push(declared);
                }
            } else if let Some(value) = child.child_by_field_name("value") {
                // `export default <expression>`.
                let named = local.get(reader.text(value)).cloned().unwrap_or_default();
                let found = if named.is_empty() {
                    vec![Declared {
                        item: ApiItem {
                            path: reader.path.to_string(),
                            kind: "Value".to_string(),
                            name: "default".to_string(),
                            signature: Reader::collapse(&reader.head(child, value)),
                        },
                        members: Vec::new(),
                    }]
                } else {
                    named
                };
                out.named
                    .entry("default".to_string())
                    .or_default()
                    .extend(found.into_iter().map(|mut d| {
                        d.item.name = "default".to_string();
                        d
                    }));
            } else if let Some(clause) = Reader::child_of_kind(child, "export_clause") {
                let mut inner = clause.walk();
                for specifier in clause.named_children(&mut inner) {
                    let Some(name) = specifier.child_by_field_name("name") else {
                        continue;
                    };
                    let name = reader.text(name);
                    let shown = specifier
                        .child_by_field_name("alias")
                        .map_or(name, |a| reader.text(a));
                    let found = match &from {
                        None => local.get(name).cloned(),
                        Some(Some(exports)) => exports.named.get(name).cloned(),
                        Some(None) => None,
                    };
                    match found {
                        Some(found) if !found.is_empty() => {
                            out.named.entry(shown.to_string()).or_default().extend(
                                found.into_iter().map(|mut d| {
                                    d.item.name = shown.to_string();
                                    d
                                }),
                            );
                        }
                        _ => out.opaque.push(opaque(shown)),
                    }
                }
            } else if target.is_some() {
                // `export * from` and `export * as ns from`.
                let namespace = Reader::child_of_kind(child, "namespace_export")
                    .and_then(|n| n.named_child(0))
                    .map(|n| reader.text(n));
                match (namespace, from) {
                    (None, Some(Some(exports))) => {
                        for (name, found) in exports.named {
                            if name != "default" {
                                out.named.entry(name).or_default().extend(found);
                            }
                        }
                        out.opaque.extend(exports.opaque);
                    }
                    (namespace, _) => out.opaque.push(opaque(namespace.unwrap_or("*"))),
                }
            }
        }
        out
    }

    /// The file a relative import of `from` means; `None` for a package or a missing file.
    fn resolve(workspace_root: &Path, from: &str, target: &str) -> Option<String> {
        if !target.starts_with('.') {
            return None;
        }
        let mut parts: Vec<&str> = from.split('/').collect();
        parts.pop();
        for segment in target.split('/') {
            match segment {
                "." | "" => {}
                ".." => {
                    parts.pop()?;
                }
                other => parts.push(other),
            }
        }
        let base = parts.join("/");
        // `./x.js` in TypeScript source means `./x.ts`.
        let stem = base
            .rsplit_once('.')
            .filter(|(_, ext)| EXTENSIONS.contains(ext))
            .map_or(base.as_str(), |(stem, _)| stem);
        let mut candidates = vec![base.clone()];
        for ext in EXTENSIONS {
            candidates.push(format!("{stem}.{ext}"));
        }
        for ext in EXTENSIONS {
            candidates.push(format!("{base}/index.{ext}"));
        }
        candidates
            .into_iter()
            .find(|c| Self::is_source(c) && workspace_root.join(c).is_file())
    }
}

/// Reads declarations of one parsed file.
struct Reader<'s> {
    source: &'s str,
    /// The file without its extension.
    path: &'s str,
}

impl<'s> Reader<'s> {
    fn text(&self, node: Node<'_>) -> &'s str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    fn collapse(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The text of `node` before `end` starts (a body or a value).
    fn head(&self, node: Node<'_>, end: Node<'_>) -> String {
        self.source
            .get(node.start_byte()..end.start_byte())
            .unwrap_or("")
            .to_string()
    }

    /// The declaration text without its body: up to the field `body` when there is one.
    fn signature(&self, node: Node<'_>) -> String {
        let text = match node.child_by_field_name("body") {
            Some(body) => self.head(node, body),
            None => self.text(node).to_string(),
        };
        Self::collapse(text.trim().trim_end_matches([';', ',']))
    }

    fn has_token(node: Node<'_>, token: &str) -> bool {
        let mut cursor = node.walk();
        node.children(&mut cursor).any(|c| c.kind() == token)
    }

    fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
        let mut cursor = node.walk();
        node.children(&mut cursor).find(|c| c.kind() == kind)
    }

    fn item(path: &str, kind: &str, name: &str, signature: String) -> ApiItem {
        ApiItem {
            path: path.to_string(),
            kind: kind.to_string(),
            name: name.to_string(),
            signature,
        }
    }

    /// The items a top-level declaration makes: one, or one per binding of a `const`.
    fn declarations(&self, node: Node<'_>) -> Vec<Declared> {
        let kind = match node.kind() {
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                "Function"
            }
            "class_declaration" | "abstract_class_declaration" => "Class",
            "interface_declaration" => "Interface",
            "type_alias_declaration" => "TypeAlias",
            "enum_declaration" => "Enum",
            "internal_module" | "module" => "Namespace",
            "lexical_declaration" | "variable_declaration" => return self.bindings(node),
            // `declare function f(): void` and the like.
            "ambient_declaration" => {
                let mut cursor = node.walk();
                return node
                    .named_children(&mut cursor)
                    .flat_map(|c| self.declarations(c))
                    .collect();
            }
            _ => return Vec::new(),
        };
        let Some(name) = node.child_by_field_name("name").map(|n| self.text(n)) else {
            return Vec::new();
        };
        let members = match kind {
            "Class" | "Interface" | "Enum" => self.members(node, name),
            _ => Vec::new(),
        };
        vec![Declared {
            item: Self::item(self.path, kind, name, self.signature(node)),
            members,
        }]
    }

    /// `const a = …, b: T = …`: one item per binding.
    fn bindings(&self, node: Node<'_>) -> Vec<Declared> {
        let keyword = node.child(0).map_or("const", |k| self.text(k)).to_string();
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .filter(|c| c.kind() == "variable_declarator")
            .filter_map(|declarator| {
                let name = self.text(declarator.child_by_field_name("name")?);
                let value = declarator.child_by_field_name("value");
                let function = value.filter(|v| {
                    matches!(
                        v.kind(),
                        "arrow_function" | "function_expression" | "generator_function"
                    )
                });
                let (kind, text) = match (function, value) {
                    // `const f = (a: A): R =>`: the value's parameters are the signature.
                    (Some(function), _) => {
                        let end = function.child_by_field_name("body").unwrap_or(function);
                        ("Function", self.head(declarator, end))
                    }
                    (None, Some(value)) => {
                        let kind = if keyword == "const" {
                            "Constant"
                        } else {
                            "Variable"
                        };
                        (kind, self.head(declarator, value))
                    }
                    (None, None) => ("Variable", self.text(declarator).to_string()),
                };
                let text = text.trim().trim_end_matches("=>").trim();
                let text = text.trim_end_matches('=').trim();
                let signature = Self::collapse(&format!("{keyword} {text}"));
                Some(Declared {
                    item: Self::item(self.path, kind, name, signature),
                    members: Vec::new(),
                })
            })
            .collect()
    }

    /// The members of a class, interface or enum that code outside can use.
    fn members(&self, node: Node<'_>, owner: &str) -> Vec<ApiItem> {
        let Some(body) = node.child_by_field_name("body") else {
            return Vec::new();
        };
        let path = format!("{}::{owner}", self.path);
        let mut cursor = body.walk();
        body.named_children(&mut cursor)
            .filter_map(|member| {
                let kind = match member.kind() {
                    "method_definition" | "method_signature" | "abstract_method_signature" => {
                        "Method"
                    }
                    "public_field_definition" | "property_signature" => "Field",
                    "enum_assignment" | "property_identifier" => "EnumMember",
                    "call_signature" | "construct_signature" | "index_signature" => "Signature",
                    _ => return None,
                };
                let hidden = Self::child_of_kind(member, "accessibility_modifier")
                    .is_some_and(|m| self.text(m) != "public");
                let name_node = member.child_by_field_name("name");
                let private_name =
                    name_node.is_some_and(|n| n.kind() == "private_property_identifier");
                if hidden || private_name {
                    return None;
                }
                let signature = match member.child_by_field_name("value") {
                    // A field's initializer, an enum member's value: `x: T`, `A = 1`.
                    Some(value) if kind == "Field" => {
                        let head = self.head(member, value);
                        Self::collapse(head.trim().trim_end_matches('=').trim())
                    }
                    _ => self.signature(member),
                };
                let name = match (kind, name_node) {
                    ("EnumMember", None) => self.text(member).to_string(),
                    ("Signature", _) => signature.clone(),
                    (_, Some(name)) => self.text(name).to_string(),
                    (_, None) => return None,
                };
                let kind = if name == "constructor" {
                    "Constructor"
                } else {
                    kind
                };
                Some(Self::item(&path, kind, &name, signature))
            })
            .collect()
    }
}
