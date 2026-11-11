//! The tree-sitter walk of one Rust file for the `forbid` rules. Test items (under a test
//! attribute) are skipped; a file that is all test code is never scanned.

use std::collections::BTreeMap;

use tree_sitter::Node;

use crate::scip::ScipHelpers;
use crate::spec::ForbidRule;

/// Macros that panic.
const PANIC_MACROS: [&str; 4] = ["panic", "todo", "unimplemented", "unreachable"];
/// Methods that panic on `None` / `Err`.
const PANIC_METHODS: [&str; 2] = ["unwrap", "expect"];
/// `std::sync` lock methods that return a guard (`Mutex::lock`, `RwLock::read` / `write`).
const LOCK_METHODS: [&str; 3] = ["lock", "read", "write"];

/// The standard library module a hit rests on. The SCIP index confirms it when it has the
/// file (a local `fs` module or a `tokio` lock is then no hit).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum StdPath {
    Fs,
    ThreadSleep,
    SyncLock,
    /// A Node `*Sync` call (`fs.readFileSync`): the index must reference `@types/node`.
    NodeSync,
}

/// One construct a `forbid` rule names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hit {
    pub rule: ForbidRule,
    /// 1-based line.
    pub line: usize,
    /// What it is, for the message: "`.unwrap()`".
    pub what: String,
    pub std: Option<StdPath>,
}

/// Where the walk is.
#[derive(Clone, Copy)]
struct Context<'s> {
    /// The enclosing `async fn` name, or "an `async` block"; `None` outside async code.
    in_async: Option<&'s str>,
}

pub(super) struct RustScan<'s> {
    source: &'s str,
    /// `use` aliases: `fs` -> `std::fs`, `File` -> `std::fs::File`.
    uses: BTreeMap<String, String>,
    hits: Vec<Hit>,
}

impl<'s> RustScan<'s> {
    /// Every hit of every rule in `source`, sorted by line. Test items are skipped.
    pub(super) fn scan(source: &'s str) -> Vec<Hit> {
        let mut parser = tree_sitter::Parser::new();
        if parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .is_err()
        {
            return Vec::new();
        }
        let Some(tree) = parser.parse(source, None) else {
            return Vec::new();
        };
        let root = tree.root_node();
        let mut scan = Self {
            source,
            uses: BTreeMap::new(),
            hits: Vec::new(),
        };
        if scan.inner_test_attribute(root) {
            return Vec::new();
        }
        scan.collect_uses(root);
        scan.walk(root, Context { in_async: None });
        scan.hits.sort_by_key(|h| h.line);
        scan.hits
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    fn line(node: Node<'_>) -> usize {
        node.start_position().row + 1
    }

    fn hit(&mut self, rule: ForbidRule, node: Node<'_>, what: String, std: Option<StdPath>) {
        self.hits.push(Hit {
            rule,
            line: Self::line(node),
            what,
            std,
        });
    }

    /// `#![cfg(test)]` at the top of the file.
    fn inner_test_attribute(&self, root: Node<'_>) -> bool {
        let mut cursor = root.walk();
        root.children(&mut cursor)
            .filter(|c| c.kind() == "inner_attribute_item")
            .any(|c| ScipHelpers::is_test_attribute(&self.text(c).replacen("#![", "#[", 1)))
    }

    fn walk(&mut self, node: Node<'_>, context: Context<'s>) {
        let context = self.visit(node, context);
        let mut cursor = node.walk();
        // Test attributes are siblings of the item they mark.
        let mut marked = false;
        for child in node.children(&mut cursor) {
            if child.kind() == "attribute_item" {
                marked |= ScipHelpers::is_test_attribute(self.text(child));
            } else if child.is_named() {
                if !marked {
                    self.walk(child, context);
                }
                marked = false;
            }
        }
    }

    /// The hits of `node` itself, and the context for its children.
    fn visit(&mut self, node: Node<'_>, context: Context<'s>) -> Context<'s> {
        match node.kind() {
            "unsafe_block" => {
                self.hit(
                    ForbidRule::Unsafe,
                    node,
                    "an `unsafe` block".to_string(),
                    None,
                );
            }
            "function_item" | "function_signature_item" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                let modifiers = Self::modifiers(node);
                if modifiers.contains(&"unsafe") {
                    self.hit(
                        ForbidRule::Unsafe,
                        node,
                        format!("`unsafe fn {name}`"),
                        None,
                    );
                }
                return Context {
                    in_async: modifiers.contains(&"async").then_some(name),
                };
            }
            "impl_item" | "trait_item" if Self::has_token(node, "unsafe") => {
                let what = if node.kind() == "impl_item" {
                    "an `unsafe impl`"
                } else {
                    "an `unsafe trait`"
                };
                self.hit(ForbidRule::Unsafe, node, what.to_string(), None);
            }
            "async_block" => {
                return Context {
                    in_async: Some("an `async` block"),
                };
            }
            // A plain closure runs where it is called (`spawn_blocking(|| …)`).
            "closure_expression" if !Self::has_token(node, "async") => {
                return Context { in_async: None };
            }
            "closure_expression" => {
                return Context {
                    in_async: Some("an `async` closure"),
                };
            }
            "macro_invocation" => self.macro_call(node),
            "call_expression" => self.call(node, context),
            "index_expression" => {
                let text: String = self.text(node).chars().take(40).collect();
                self.hit(ForbidRule::Index, node, format!("indexing `{text}`"), None);
            }
            "block" if context.in_async.is_some() => self.guards(node, context),
            _ => {}
        }
        context
    }

    /// Keywords of a function's `function_modifiers` (`async`, `unsafe`, `const`).
    fn modifiers(node: Node<'_>) -> Vec<&'static str> {
        let mut cursor = node.walk();
        let Some(modifiers) = node
            .children(&mut cursor)
            .find(|c| c.kind() == "function_modifiers")
        else {
            return Vec::new();
        };
        let mut inner = modifiers.walk();
        modifiers
            .children(&mut inner)
            .map(|c| c.kind())
            .filter_map(|k| ["async", "unsafe"].into_iter().find(|w| *w == k))
            .collect()
    }

    /// True when `node` has the keyword `token` as a direct child.
    fn has_token(node: Node<'_>, token: &str) -> bool {
        let mut cursor = node.walk();
        node.children(&mut cursor).any(|c| c.kind() == token)
    }

    /// `panic!` and the other panicking macros; `.unwrap()` inside a macro's arguments
    /// (tree-sitter keeps them as tokens).
    fn macro_call(&mut self, node: Node<'_>) {
        let name = node
            .child_by_field_name("macro")
            .map(|m| m.child_by_field_name("name").unwrap_or(m))
            .map_or("", |m| self.text(m));
        if PANIC_MACROS.contains(&name) {
            self.hit(ForbidRule::Panic, node, format!("`{name}!`"), None);
        }
        let mut cursor = node.walk();
        let trees: Vec<Node<'_>> = node
            .children(&mut cursor)
            .filter(|c| c.kind() == "token_tree")
            .collect();
        for tree in trees {
            self.tokens(tree);
        }
    }

    /// `. unwrap (…)`, `. expect (…)` and `panic ! (…)` in a macro's token tree.
    fn tokens(&mut self, tree: Node<'_>) {
        let mut cursor = tree.walk();
        let tokens: Vec<Node<'_>> = tree.children(&mut cursor).collect();
        for (i, token) in tokens.iter().enumerate() {
            if token.kind() == "token_tree" {
                self.tokens(*token);
                continue;
            }
            if token.kind() != "identifier" {
                continue;
            }
            let name = self.text(*token);
            let before = i.checked_sub(1).and_then(|b| tokens.get(b));
            let after = tokens.get(i + 1);
            let called = after.is_some_and(|a| self.text(*a).starts_with('('));
            if PANIC_METHODS.contains(&name) && called && before.is_some_and(|b| b.kind() == ".") {
                let what = Self::method_text(name);
                self.hit(ForbidRule::Panic, *token, what, None);
            } else if PANIC_MACROS.contains(&name) && after.is_some_and(|a| a.kind() == "!") {
                self.hit(ForbidRule::Panic, *token, format!("`{name}!`"), None);
            }
        }
    }

    fn method_text(name: &str) -> String {
        if name == "expect" {
            "`.expect(…)`".to_string()
        } else {
            format!("`.{name}()`")
        }
    }

    /// `.unwrap()` / `.expect(…)`, and in async code a blocking `std` call.
    fn call(&mut self, node: Node<'_>, context: Context<'s>) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if function.kind() == "field_expression" {
            // The line of the method name, not of the start of a chain.
            if let Some(field) = function.child_by_field_name("field")
                && PANIC_METHODS.contains(&self.text(field))
            {
                let what = Self::method_text(self.text(field));
                self.hit(ForbidRule::Panic, field, what, None);
            }
            return;
        }
        let Some(within) = context.in_async else {
            return;
        };
        let path = match function.kind() {
            "generic_function" => function.child_by_field_name("function"),
            "identifier" | "scoped_identifier" => Some(function),
            _ => None,
        };
        let Some(path) = path.map(|p| self.resolve(self.text(p))) else {
            return;
        };
        let blocking = if path.starts_with("std::fs::") {
            Some(StdPath::Fs)
        } else if path == "std::thread::sleep" {
            Some(StdPath::ThreadSleep)
        } else {
            None
        };
        if let Some(std) = blocking {
            let what = format!("blocking `{path}` inside {}", Self::within(within));
            self.hit(ForbidRule::BlockingInAsync, node, what, Some(std));
        }
    }

    fn within(name: &str) -> String {
        if name.starts_with("an ") {
            name.to_string()
        } else {
            format!("`async fn {name}`")
        }
    }

    /// The full path of `text` (`fs::read`, `File::open`, `sleep`) through the `use`
    /// aliases of the file.
    fn resolve(&self, text: &str) -> String {
        let text: String = text.split_whitespace().collect();
        let (head, tail) = text.split_once("::").unwrap_or((text.as_str(), ""));
        let head = self.uses.get(head).map_or(head, String::as_str);
        if tail.is_empty() {
            head.to_string()
        } else {
            format!("{head}::{tail}")
        }
    }

    /// Every `use` of the file, as alias -> full path.
    fn collect_uses(&mut self, node: Node<'_>) {
        if node.kind() == "use_declaration" {
            if let Some(argument) = node.child_by_field_name("argument") {
                self.use_tree(argument, "");
            }
            return;
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        for child in children {
            self.collect_uses(child);
        }
    }

    fn use_tree(&mut self, node: Node<'_>, prefix: &str) {
        let join = |path: &str| {
            if prefix.is_empty() {
                path.to_string()
            } else if path == "self" {
                prefix.to_string()
            } else {
                format!("{prefix}::{path}")
            }
        };
        match node.kind() {
            "identifier" | "scoped_identifier" | "self" => {
                let full = join(self.text(node));
                let alias = full.rsplit("::").next().unwrap_or(&full).to_string();
                self.uses.insert(alias, full);
            }
            "use_as_clause" => {
                let (Some(path), Some(alias)) = (
                    node.child_by_field_name("path"),
                    node.child_by_field_name("alias"),
                ) else {
                    return;
                };
                let full = join(self.text(path));
                self.uses.insert(self.text(alias).to_string(), full);
            }
            "scoped_use_list" => {
                let path = node
                    .child_by_field_name("path")
                    .map_or("", |p| self.text(p));
                let prefix = join(path);
                if let Some(list) = node.child_by_field_name("list") {
                    self.use_tree(list, &prefix);
                }
            }
            "use_list" => {
                let mut cursor = node.walk();
                let items: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                for item in items {
                    self.use_tree(item, prefix);
                }
            }
            _ => {}
        }
    }

    /// In async code: a `let` that holds a lock guard (`let g = m.lock().unwrap();`) while a
    /// later statement of the same block awaits, before `drop(g)`.
    fn guards(&mut self, block: Node<'_>, context: Context<'s>) {
        let mut cursor = block.walk();
        let statements: Vec<Node<'_>> = block.named_children(&mut cursor).collect();
        for (i, statement) in statements.iter().enumerate() {
            let Some(name) = self.guard_binding(*statement) else {
                continue;
            };
            for later in statements.iter().skip(i + 1) {
                if self.releases(*later, name) {
                    break;
                }
                if let Some(at) = Self::first_await(*later) {
                    let what = format!(
                        "lock guard `{name}` held across `.await` (line {}) inside {}",
                        Self::line(at),
                        Self::within(context.in_async.unwrap_or("an `async` block"))
                    );
                    self.hit(
                        ForbidRule::BlockingInAsync,
                        *statement,
                        what,
                        Some(StdPath::SyncLock),
                    );
                    break;
                }
            }
        }
    }

    /// The name a `let` binds to a lock guard: `m.lock()`, with `.unwrap()`, `.expect(…)`
    /// or `?` after it, not awaited.
    fn guard_binding(&self, statement: Node<'_>) -> Option<&'s str> {
        if statement.kind() != "let_declaration" {
            return None;
        }
        let pattern = statement.child_by_field_name("pattern")?;
        if pattern.kind() != "identifier" {
            return None;
        }
        let mut value = statement.child_by_field_name("value")?;
        loop {
            match value.kind() {
                "try_expression" => value = value.named_child(0)?,
                "call_expression" => {
                    let function = value.child_by_field_name("function")?;
                    let field = function.child_by_field_name("field")?;
                    let name = self.text(field);
                    let receiver = function.child_by_field_name("value")?;
                    if PANIC_METHODS.contains(&name) {
                        value = receiver;
                        continue;
                    }
                    let no_args = value
                        .child_by_field_name("arguments")
                        .is_some_and(|a| a.named_child_count() == 0);
                    return (LOCK_METHODS.contains(&name) && no_args).then_some(self.text(pattern));
                }
                _ => return None,
            }
        }
    }

    /// `drop(name);` or a new `let name` that shadows the guard.
    fn releases(&self, statement: Node<'_>, name: &str) -> bool {
        let text: String = self.text(statement).split_whitespace().collect();
        text.starts_with(&format!("drop({name})"))
            || (statement.kind() == "let_declaration"
                && statement
                    .child_by_field_name("pattern")
                    .is_some_and(|p| self.text(p) == name))
    }

    /// The first `.await` in `node`, not inside a closure, an `async` block or a nested
    /// function.
    fn first_await(node: Node<'_>) -> Option<Node<'_>> {
        if node.kind() == "await_expression" {
            return Some(node);
        }
        if matches!(
            node.kind(),
            "closure_expression" | "async_block" | "function_item"
        ) {
            return None;
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        children.into_iter().find_map(Self::first_await)
    }
}
