//! The tree-sitter walk of one TypeScript file for the `forbid` rules. A test file is never
//! scanned; an in-source test block (`if (import.meta.vitest) { … }`) is skipped.
//!
//! What each rule means in TypeScript:
//! - `unsafe`: what turns the type checker off: the `any` type (also `as any`), a
//!   `@ts-ignore`, `@ts-nocheck` or `@ts-expect-error` comment, `eval(…)` and
//!   `new Function(…)`.
//! - `panic`: a `throw` outside a `try` block of its function, and a non-null assertion
//!   (`x!`). An `as` cast is not a hit (see the C0035 page).
//! - `index`: no hit; `a[i]` is `undefined` when out of range, it does not throw.
//! - `blocking_in_async`: a `*Sync` call of `fs` or `child_process` (also `node:` ones) in
//!   an `async` function, arrow or method.

use std::collections::BTreeMap;

use tree_sitter::Node;

use super::scan::{Hit, StdPath};
use crate::spec::ForbidRule;

/// Node modules whose `*Sync` functions block the event loop.
const BLOCKING_MODULES: [&str; 2] = ["fs", "child_process"];
/// Comments that turn the type checker off.
const TS_PRAGMAS: [&str; 3] = ["@ts-ignore", "@ts-nocheck", "@ts-expect-error"];
/// Function nodes: each starts a new `try` and `async` context.
const FUNCTIONS: [&str; 6] = [
    "function_declaration",
    "function_expression",
    "arrow_function",
    "method_definition",
    "generator_function_declaration",
    "generator_function",
];

/// Where the walk is.
#[derive(Clone, Copy)]
struct Context<'s> {
    /// The enclosing `async` function's name, or "an `async` arrow function".
    in_async: Option<&'s str>,
    /// Inside the block of a `try` of the same function.
    in_try: bool,
}

pub(super) struct TsScan<'s> {
    source: &'s str,
    /// Local names bound to a blocking module: `fs` -> (`fs`, None) for `import * as fs`,
    /// `readFileSync` -> (`fs`, Some(`readFileSync`)) for a named import.
    imports: BTreeMap<&'s str, (&'static str, Option<&'s str>)>,
    hits: Vec<Hit>,
}

impl<'s> TsScan<'s> {
    /// Every hit of every rule in `source` (`.tsx` when `tsx`), sorted by line.
    pub(super) fn scan(source: &'s str, tsx: bool) -> Vec<Hit> {
        let language: tree_sitter::Language = if tsx {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        } else {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        };
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&language).is_err() {
            return Vec::new();
        }
        let Some(tree) = parser.parse(source, None) else {
            return Vec::new();
        };
        let root = tree.root_node();
        let mut scan = Self {
            source,
            imports: BTreeMap::new(),
            hits: Vec::new(),
        };
        scan.collect_imports(root);
        scan.walk(
            root,
            Context {
                in_async: None,
                in_try: false,
            },
        );
        scan.hits.sort_by_key(|h| h.line);
        scan.hits
    }

    /// True for a `.ts` / `.tsx` / `.mts` / `.cts` file that is not a declaration file.
    pub(super) fn is_ts_file(name: &str) -> bool {
        [".ts", ".tsx", ".mts", ".cts"]
            .iter()
            .any(|ext| name.ends_with(ext))
            && ![".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|ext| name.ends_with(ext))
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    fn hit(&mut self, rule: ForbidRule, node: Node<'_>, what: String, std: Option<StdPath>) {
        self.hits.push(Hit {
            rule,
            line: node.start_position().row + 1,
            what,
            std,
        });
    }

    fn walk(&mut self, node: Node<'_>, context: Context<'s>) {
        let Some(context) = self.visit(node, context) else {
            return;
        };
        let mut cursor = node.walk();
        let try_body = node.kind() == "try_statement";
        let mut more = cursor.goto_first_child();
        while more {
            let child = cursor.node();
            if child.is_named() {
                let in_body = try_body && cursor.field_name() == Some("body");
                let child_context = Context {
                    in_try: context.in_try || in_body,
                    ..context
                };
                self.walk(child, child_context);
            }
            more = cursor.goto_next_sibling();
        }
    }

    /// The hits of `node` itself, and the context for its children; `None` skips them.
    fn visit(&mut self, node: Node<'_>, context: Context<'s>) -> Option<Context<'s>> {
        let kind = node.kind();
        if FUNCTIONS.contains(&kind) {
            let is_async = Self::has_token(node, "async");
            let name = node
                .child_by_field_name("name")
                .map_or("an `async` arrow function", |n| self.text(n));
            return Some(Context {
                in_async: is_async.then_some(name),
                in_try: false,
            });
        }
        match kind {
            "predefined_type" if self.text(node) == "any" => {
                self.hit(ForbidRule::Unsafe, node, "the `any` type".to_string(), None);
            }
            "comment" => {
                let text = self.text(node);
                if let Some(pragma) = TS_PRAGMAS.iter().find(|p| text.contains(**p)) {
                    self.hit(ForbidRule::Unsafe, node, format!("`{pragma}`"), None);
                }
            }
            "new_expression"
                if node
                    .child_by_field_name("constructor")
                    .is_some_and(|c| self.text(c) == "Function") =>
            {
                self.hit(
                    ForbidRule::Unsafe,
                    node,
                    "`new Function(…)`".to_string(),
                    None,
                );
            }
            "call_expression" => self.call(node, context),
            "throw_statement" if !context.in_try => {
                self.hit(
                    ForbidRule::Panic,
                    node,
                    "`throw` outside a `try` block".to_string(),
                    None,
                );
            }
            "non_null_expression" => {
                let text: String = self.text(node).chars().take(40).collect();
                self.hit(
                    ForbidRule::Panic,
                    node,
                    format!("non-null assertion `{text}`"),
                    None,
                );
            }
            "if_statement" if self.in_source_tests(node) => return None,
            _ => {}
        }
        Some(context)
    }

    /// `if (import.meta.vitest) { … }`: vitest in-source tests.
    fn in_source_tests(&self, node: Node<'_>) -> bool {
        node.child_by_field_name("condition")
            .is_some_and(|c| self.text(c).contains("import.meta.vitest"))
    }

    fn has_token(node: Node<'_>, token: &str) -> bool {
        let mut cursor = node.walk();
        node.children(&mut cursor).any(|c| c.kind() == token)
    }

    /// `eval(…)`, and in async code a blocking `fs.readFileSync(…)` / `readFileSync(…)`.
    fn call(&mut self, node: Node<'_>, context: Context<'s>) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if function.kind() == "identifier" && self.text(function) == "eval" {
            self.hit(ForbidRule::Unsafe, node, "`eval(…)`".to_string(), None);
            return;
        }
        let Some(within) = context.in_async else {
            return;
        };
        let called = match function.kind() {
            "member_expression" => {
                let object = function.child_by_field_name("object");
                let property = function.child_by_field_name("property");
                match (object, property) {
                    (Some(o), Some(p)) if o.kind() == "identifier" => self
                        .imports
                        .get(self.text(o))
                        .filter(|(_, member)| member.is_none())
                        .map(|(module, _)| (*module, self.text(p))),
                    _ => None,
                }
            }
            "identifier" => self
                .imports
                .get(self.text(function))
                .and_then(|(module, member)| member.map(|m| (*module, m))),
            _ => None,
        };
        let Some((module, name)) = called.filter(|(_, name)| name.ends_with("Sync")) else {
            return;
        };
        let within = if within.starts_with("an ") {
            within.to_string()
        } else {
            format!("`async` function `{within}`")
        };
        let what = format!("blocking `{module}.{name}` inside {within}");
        self.hit(
            ForbidRule::BlockingInAsync,
            node,
            what,
            Some(StdPath::NodeSync),
        );
    }

    /// The blocking module a specifier names: `fs`, `node:fs`, `child_process`.
    fn module(&self, specifier: Node<'_>) -> Option<&'static str> {
        let text = self.text(specifier).trim_matches(['"', '\'', '`']);
        let text = text.strip_prefix("node:").unwrap_or(text);
        BLOCKING_MODULES.into_iter().find(|m| *m == text)
    }

    /// `import … from "fs"` and `const … = require("fs")` anywhere in the file.
    fn collect_imports(&mut self, node: Node<'_>) {
        match node.kind() {
            "import_statement" => {
                if let Some(module) = node
                    .child_by_field_name("source")
                    .and_then(|s| self.module(s))
                {
                    self.import_clause(node, module);
                }
                return;
            }
            "variable_declarator" => {
                if let (Some(name), Some(value)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) && let Some(module) = self.required(value)
                {
                    self.bind_pattern(name, module);
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        for child in children {
            self.collect_imports(child);
        }
    }

    /// The module of `require("fs")`.
    fn required(&self, value: Node<'_>) -> Option<&'static str> {
        if value.kind() != "call_expression" {
            return None;
        }
        let function = value.child_by_field_name("function")?;
        if self.text(function) != "require" {
            return None;
        }
        let arguments = value.child_by_field_name("arguments")?;
        self.module(arguments.named_child(0)?)
    }

    /// `const fs = require("fs")` or `const { readFileSync, execSync: run } = require(…)`.
    fn bind_pattern(&mut self, name: Node<'_>, module: &'static str) {
        match name.kind() {
            "identifier" => {
                self.imports.insert(self.text(name), (module, None));
            }
            "object_pattern" => {
                let mut cursor = name.walk();
                let entries: Vec<Node<'_>> = name.named_children(&mut cursor).collect();
                for entry in entries {
                    match entry.kind() {
                        "shorthand_property_identifier_pattern" => {
                            let local = self.text(entry);
                            self.imports.insert(local, (module, Some(local)));
                        }
                        "pair_pattern" => {
                            if let (Some(key), Some(value)) = (
                                entry.child_by_field_name("key"),
                                entry.child_by_field_name("value"),
                            ) && value.kind() == "identifier"
                            {
                                self.imports
                                    .insert(self.text(value), (module, Some(self.text(key))));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// The names of `import fs, * as fs2, { readFileSync as read } from "fs"`.
    fn import_clause(&mut self, statement: Node<'_>, module: &'static str) {
        let mut cursor = statement.walk();
        let Some(clause) = statement
            .named_children(&mut cursor)
            .find(|c| c.kind() == "import_clause")
        else {
            return;
        };
        let mut inner = clause.walk();
        let parts: Vec<Node<'_>> = clause.named_children(&mut inner).collect();
        for part in parts {
            match part.kind() {
                "identifier" => {
                    self.imports.insert(self.text(part), (module, None));
                }
                "namespace_import" => {
                    if let Some(name) = part.named_child(0) {
                        self.imports.insert(self.text(name), (module, None));
                    }
                }
                "named_imports" => {
                    let mut specs = part.walk();
                    let specifiers: Vec<Node<'_>> = part.named_children(&mut specs).collect();
                    for spec in specifiers {
                        let Some(name) = spec.child_by_field_name("name") else {
                            continue;
                        };
                        let local = spec.child_by_field_name("alias").unwrap_or(name);
                        self.imports
                            .insert(self.text(local), (module, Some(self.text(name))));
                    }
                }
                _ => {}
            }
        }
    }
}
