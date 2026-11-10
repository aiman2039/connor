//! HTTP routes: Axum `.route("/path", get(handler))` calls, found with tree-sitter. The
//! graph draws them as entry points and `connor check` asks for a flow at each one.

use std::path::{Path, PathBuf};

/// Axum method routers that take a handler as their first argument.
const ROUTE_METHODS: &[&str] = &[
    "get", "post", "put", "delete", "patch", "head", "options", "trace", "any",
];

/// One HTTP route registration, found with tree-sitter.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RouteDef {
    /// Workspace-relative file of the `.route(...)` call.
    pub file: String,
    pub line: u32,
    pub path: String,
    /// Upper-case HTTP method (`GET`, `POST`, ...).
    pub method: String,
    pub handler: String,
}

pub struct RouteHelpers;

impl RouteHelpers {
    /// The routes of the Rust `files` (absolute, or relative to the current folder), one
    /// entry per method, with paths relative to `workspace_root`. Sorted.
    pub fn extract(workspace_root: &Path, files: &[PathBuf]) -> Vec<RouteDef> {
        let mut parser = tree_sitter::Parser::new();
        if parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .is_err()
        {
            return Vec::new();
        }
        let mut routes = Vec::new();
        for file in files {
            let Ok(source) = std::fs::read_to_string(file) else {
                continue;
            };
            if !source.contains(".route(") {
                continue;
            }
            let Some(tree) = parser.parse(&source, None) else {
                continue;
            };
            let rel = file
                .strip_prefix(workspace_root)
                .unwrap_or(file)
                .to_string_lossy()
                .replace('\\', "/");
            let mut scan = RouteScan {
                source: &source,
                file: &rel,
                routes: Vec::new(),
                nests: Vec::new(),
            };
            scan.walk(tree.root_node(), None);
            routes.extend(scan.prefixed());
        }
        routes.sort();
        routes.dedup();
        routes
    }

    fn walk_method_handlers(
        node: tree_sitter::Node<'_>,
        source: &str,
        out: &mut Vec<(String, String)>,
    ) {
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).unwrap_or("");
        if node.kind() == "call_expression"
            && let Some(function) = node.child_by_field_name("function")
        {
            let method = match function.kind() {
                "identifier" => Some(text(function)),
                "field_expression" => function.child_by_field_name("field").map(text),
                "scoped_identifier" => function.child_by_field_name("name").map(text),
                _ => None,
            };
            let handler = node.child_by_field_name("arguments").and_then(|args| {
                let mut cursor = args.walk();
                let first = args.named_children(&mut cursor).next()?;
                match first.kind() {
                    "identifier" => Some(text(first)),
                    "scoped_identifier" => first.child_by_field_name("name").map(text),
                    _ => None,
                }
            });
            if let (Some(method), Some(handler)) = (method, handler)
                && ROUTE_METHODS.contains(&method)
            {
                out.push((method.to_uppercase(), handler.to_string()));
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            Self::walk_method_handlers(child, source, out);
        }
    }
}

/// One file's route scan. Routes are tagged with the `let` binding that built them, and
/// `.nest("/prefix", binding)` calls are keyed by the same binding name.
struct RouteScan<'a> {
    source: &'a str,
    file: &'a str,
    routes: Vec<(Option<String>, RouteDef)>,
    nests: Vec<(String, String)>,
}

impl RouteScan<'_> {
    /// `owner` is the nearest enclosing `let <ident> = ...` binding, if any.
    fn walk(&mut self, node: tree_sitter::Node<'_>, owner: Option<&str>) {
        let source = self.source;
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).unwrap_or("");
        let binding = (node.kind() == "let_declaration")
            .then(|| node.child_by_field_name("pattern"))
            .flatten()
            .filter(|p| p.kind() == "identifier")
            .map(text);
        let owner = binding.or(owner);
        if node.kind() == "call_expression"
            && let Some(function) = node.child_by_field_name("function")
            && function.kind() == "field_expression"
            && let Some(args) = node.child_by_field_name("arguments")
        {
            let method = function.child_by_field_name("field").map(text);
            let mut cursor = args.walk();
            let named: Vec<_> = args.named_children(&mut cursor).collect();
            match (method, named.as_slice()) {
                (Some("route"), [path_node, handler_node, ..])
                    if path_node.kind() == "string_literal" =>
                {
                    let path = text(*path_node).trim_matches('"').to_string();
                    let mut handlers = Vec::new();
                    RouteHelpers::walk_method_handlers(*handler_node, source, &mut handlers);
                    for (method, handler) in handlers {
                        self.routes.push((
                            owner.map(str::to_string),
                            RouteDef {
                                file: self.file.to_string(),
                                line: path_node.start_position().row as u32 + 1,
                                path: path.clone(),
                                method,
                                handler,
                            },
                        ));
                    }
                }
                (Some("nest"), [path_node, router_node, ..])
                    if path_node.kind() == "string_literal"
                        && router_node.kind() == "identifier" =>
                {
                    self.nests.push((
                        text(*router_node).to_string(),
                        text(*path_node).trim_matches('"').to_string(),
                    ));
                }
                _ => {}
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.walk(child, owner);
        }
    }

    /// Routes with the `.nest` prefix of their binding applied (same file, one level).
    fn prefixed(self) -> Vec<RouteDef> {
        let Self { routes, nests, .. } = self;
        routes
            .into_iter()
            .map(|(owner, mut route)| {
                if let Some((_, prefix)) = owner
                    .as_deref()
                    .and_then(|o| nests.iter().find(|(name, _)| name == o))
                {
                    route.path = Self::join_prefix(prefix, &route.path);
                }
                route
            })
            .collect()
    }

    /// Applies an Axum `.nest` prefix: `("/api", "/graph")` -> `/api/graph`.
    fn join_prefix(prefix: &str, path: &str) -> String {
        let base = prefix.trim_end_matches('/');
        if path == "/" && !base.is_empty() {
            base.to_string()
        } else {
            format!("{base}{path}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nest_prefix_joins_cleanly() {
        assert_eq!(RouteScan::join_prefix("/api", "/graph"), "/api/graph");
        assert_eq!(RouteScan::join_prefix("/api/", "/graph"), "/api/graph");
        assert_eq!(RouteScan::join_prefix("/api", "/"), "/api");
        assert_eq!(RouteScan::join_prefix("/", "/x"), "/x");
    }

    #[test]
    fn only_the_given_files_are_read() {
        let dir = crate::scope::TestRepo::new("routes-test");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let source = "fn r() { Router::new().route(\"/a\", get(Self::a)); }\n";
        std::fs::write(dir.join("src/one.rs"), source).unwrap();
        std::fs::write(dir.join("src/two.rs"), source).unwrap();
        let routes = RouteHelpers::extract(&dir, &[dir.join("src/one.rs")]);
        let found: Vec<(&str, u32, &str)> = routes
            .iter()
            .map(|r| (r.file.as_str(), r.line, r.handler.as_str()))
            .collect();
        assert_eq!(found, [("src/one.rs", 1, "a")]);
    }
}
