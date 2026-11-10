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
        let mut scans = Vec::new();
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
                merges: Vec::new(),
            };
            scan.walk(tree.root_node(), Owner::default());
            scans.push(scan.found());
        }
        let mut routes = FileRoutes::prefixed(scans);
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

/// Where a `.route(...)` call is: the nearest enclosing `let <ident> = ...` binding and
/// the nearest enclosing function, if any.
#[derive(Clone, Copy, Default)]
struct Owner<'s> {
    binding: Option<&'s str>,
    function: Option<&'s str>,
}

/// One route and the binding and function that built it.
struct OwnedRoute {
    binding: Option<String>,
    function: Option<String>,
    route: RouteDef,
}

/// One file's route scan. Routes are tagged with the `let` binding and the function that
/// built them. `.nest("/prefix", binding)` calls are keyed by the binding name, and
/// `.merge(Self::f())` calls record that binding's router takes in the routes of `f`.
struct RouteScan<'a> {
    source: &'a str,
    file: &'a str,
    routes: Vec<OwnedRoute>,
    /// `(binding, prefix)` of each `.nest("/prefix", binding)`.
    nests: Vec<(String, String)>,
    /// `(binding, function)` of each `.merge(f())` in a `let binding = ...` chain.
    merges: Vec<(String, String)>,
}

/// What one file's scan found, without the source text.
struct FileRoutes {
    routes: Vec<OwnedRoute>,
    nests: Vec<(String, String)>,
    merges: Vec<(String, String)>,
}

impl RouteScan<'_> {
    fn found(self) -> FileRoutes {
        FileRoutes {
            routes: self.routes,
            nests: self.nests,
            merges: self.merges,
        }
    }

    fn walk<'s>(&mut self, node: tree_sitter::Node<'s>, owner: Owner<'s>)
    where
        Self: 's,
    {
        let source = self.source;
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).unwrap_or("");
        let binding = (node.kind() == "let_declaration")
            .then(|| node.child_by_field_name("pattern"))
            .flatten()
            .filter(|p| p.kind() == "identifier")
            .map(text);
        let function = (node.kind() == "function_item")
            .then(|| node.child_by_field_name("name"))
            .flatten()
            .map(text);
        let owner = Owner {
            // A new function starts without the caller's binding.
            binding: binding.or(if function.is_some() {
                None
            } else {
                owner.binding
            }),
            function: function.or(owner.function),
        };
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
                        self.routes.push(OwnedRoute {
                            binding: owner.binding.map(str::to_string),
                            function: owner.function.map(str::to_string),
                            route: RouteDef {
                                file: self.file.to_string(),
                                line: path_node.start_position().row as u32 + 1,
                                path: path.clone(),
                                method,
                                handler,
                            },
                        });
                    }
                }
                (Some("merge"), [call, ..]) if call.kind() == "call_expression" => {
                    let merged =
                        call.child_by_field_name("function")
                            .and_then(|f| match f.kind() {
                                "identifier" => Some(text(f)),
                                "scoped_identifier" => f.child_by_field_name("name").map(text),
                                _ => None,
                            });
                    if let (Some(binding), Some(merged)) = (owner.binding, merged) {
                        self.merges.push((binding.to_string(), merged.to_string()));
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
}

impl FileRoutes {
    /// Routes with their `.nest` prefix applied, one level: the prefix of the binding that
    /// built the route (same file), else the prefix of a binding that merges the route's
    /// function (`.merge(Self::f())`, in any file).
    fn prefixed(files: Vec<Self>) -> Vec<RouteDef> {
        let mut merged_prefix: Vec<(String, String)> = Vec::new();
        for file in &files {
            for (binding, function) in &file.merges {
                if let Some((_, prefix)) = file.nests.iter().find(|(name, _)| name == binding) {
                    merged_prefix.push((function.clone(), prefix.clone()));
                }
            }
        }
        let mut out = Vec::new();
        for file in files {
            for OwnedRoute {
                binding,
                function,
                mut route,
            } in file.routes
            {
                let own = binding
                    .as_deref()
                    .and_then(|b| file.nests.iter().find(|(name, _)| name == b));
                let merged = function
                    .as_deref()
                    .and_then(|f| merged_prefix.iter().find(|(name, _)| name == f));
                if let Some((_, prefix)) = own.or(merged) {
                    route.path = Self::join_prefix(prefix, &route.path);
                }
                out.push(route);
            }
        }
        out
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
        assert_eq!(FileRoutes::join_prefix("/api", "/graph"), "/api/graph");
        assert_eq!(FileRoutes::join_prefix("/api/", "/graph"), "/api/graph");
        assert_eq!(FileRoutes::join_prefix("/api", "/"), "/api");
        assert_eq!(FileRoutes::join_prefix("/", "/x"), "/x");
    }

    #[test]
    fn a_router_merged_from_another_file_gets_the_nest_prefix() {
        let dir = crate::scope::TestRepo::new("routes-merge");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let main = "fn build() {\n    let api = Router::new()\n        .route(\"/own\", get(Self::own))\n        .merge(Self::extra_routes());\n    Router::new().nest(\"/api\", api)\n}\n";
        let extra = "fn extra_routes() -> Router {\n    Router::new().route(\"/extra\", post(Self::extra))\n}\nfn other() { Router::new().route(\"/loose\", get(Self::loose)); }\n";
        std::fs::write(dir.join("src/main.rs"), main).unwrap();
        std::fs::write(dir.join("src/extra.rs"), extra).unwrap();
        let routes =
            RouteHelpers::extract(&dir, &[dir.join("src/main.rs"), dir.join("src/extra.rs")]);
        let found: Vec<(&str, &str)> = routes
            .iter()
            .map(|r| (r.path.as_str(), r.handler.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("/api/extra", "extra"),
                ("/loose", "loose"),
                ("/api/own", "own")
            ]
        );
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
