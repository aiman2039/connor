//! Rust module privacy: the modules and re-exported items that code outside a crate can
//! name.
//!
//! A module is reachable when it is the crate root, a `pub mod` in a reachable module, or
//! the target of a `pub use` (also `pub use m::*`) in a reachable module. An item that
//! sits directly in a module is reachable when its module is, or when a `pub use` in a
//! reachable module names it.
//!
//! Module declarations come from the SCIP index (rust-analyzer writes `pub mod a` /
//! `mod a` as the module's signature). `pub use` lines come from tree-sitter; their
//! targets come from the SCIP references on those lines, so a chain of re-exports
//! resolves to the definition. A `pub use` of an item in the same file has no such
//! reference and is resolved by its path (`crate::`, `self::`, `super::`, or a child
//! module). No project code runs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use scip::types::descriptor::Suffix;

use crate::scip::{ScipGraph, ScipRef, ScipSymbol};

/// A module: its crate (`cargo x 0.1.0`) and the module names from the crate root.
type ModKey = (String, Vec<String>);

/// Where a symbol sits in its crate's module tree.
#[derive(Clone)]
pub(super) struct Place {
    /// The module that holds the symbol; for a module, its parent.
    module: ModKey,
    /// The symbol is a module-level item (or a module), not a member of another item.
    pub(super) direct: bool,
    /// The module itself, when the symbol is a module.
    own: Option<ModKey>,
}

/// A `mod` item of one file.
struct ModSpan {
    name: String,
    start: u32,
    end: u32,
    /// `mod a { … }`; false for `mod a;`.
    inline: bool,
}

/// One name of a `pub use`: `a::B`, or `a::*` when `glob`.
struct Leaf {
    path: Vec<String>,
    glob: bool,
}

/// One `pub use` declaration.
struct PubUse {
    start: u32,
    end: u32,
    leaves: Vec<Leaf>,
}

#[derive(Default)]
struct RustFile {
    mods: Vec<ModSpan>,
    uses: Vec<PubUse>,
}

impl RustFile {
    /// Names of the inline modules that hold `line`, outermost first. `skip` leaves out
    /// the module that starts on `line` with that name (the module being placed).
    fn chain(&self, line: u32, skip: Option<&str>) -> Vec<&str> {
        let mut spans: Vec<&ModSpan> = self
            .mods
            .iter()
            .filter(|m| m.inline && m.start <= line && line <= m.end)
            .filter(|m| !(m.start == line && skip == Some(m.name.as_str())))
            .collect();
        spans.sort_by_key(|m| m.start);
        spans.into_iter().map(|m| m.name.as_str()).collect()
    }

    fn is_inline_at(&self, line: u32, name: &str) -> bool {
        self.mods
            .iter()
            .any(|m| m.inline && m.start == line && m.name == name)
    }

    fn declares_at(&self, line: u32, name: &str) -> bool {
        self.mods
            .iter()
            .any(|m| !m.inline && m.start == line && m.name == name)
    }
}

/// What a `pub use` name stands for.
enum Target<'a> {
    /// `pub use a::b`: the module itself.
    Module(ModKey),
    /// `pub use a::b::*`: what the module holds, not the module.
    Content(ModKey),
    Item(&'a str),
}

/// The reachable modules and re-exported items of every Rust crate in a graph.
pub(super) struct Reach<'a> {
    places: BTreeMap<&'a str, Place>,
    /// Modules that have a public path.
    modules: BTreeSet<ModKey>,
    /// Modules whose content has a public path: `modules`, and the targets of a glob.
    open: BTreeSet<ModKey>,
    exported: BTreeSet<&'a str>,
}

/// Lookup tables over the Rust symbols of a graph.
struct Tables<'a> {
    places: BTreeMap<&'a str, Place>,
    by_id: BTreeMap<&'a str, &'a ScipSymbol>,
    by_file: BTreeMap<&'a str, Vec<&'a ScipSymbol>>,
    /// Module-level items and modules by their module and name.
    direct: BTreeMap<(ModKey, &'a str), Vec<&'a ScipSymbol>>,
    /// Module to "declared `pub mod`". A module the index has no declaration for is
    /// absent here and counts as `pub`.
    declared: BTreeMap<ModKey, bool>,
    /// References made outside a function body, per file.
    refs: BTreeMap<&'a str, Vec<&'a ScipRef>>,
}

impl<'a> Reach<'a> {
    /// `rust` holds the rust-analyzer symbols of `graph`; sources are read from
    /// `workspace_root`. A file that cannot be read gives no `pub use`.
    pub(super) fn build(
        workspace_root: &Path,
        graph: &'a ScipGraph,
        rust: &[&'a ScipSymbol],
    ) -> Self {
        let tables = Tables::new(graph, rust);
        let mut uses: Vec<(ModKey, Vec<Target<'a>>)> = Vec::new();
        let files: BTreeSet<&str> = tables
            .by_file
            .keys()
            .chain(tables.refs.keys())
            .copied()
            .collect();
        for file in files {
            let Some(parsed) = Self::parse(workspace_root, file) else {
                continue;
            };
            let Some(file_module) = tables.file_module(file, &parsed) else {
                continue;
            };
            for pub_use in &parsed.uses {
                let (krate, mut mods) = file_module.clone();
                mods.extend(
                    parsed
                        .chain(pub_use.start, None)
                        .into_iter()
                        .map(str::to_string),
                );
                let module = (krate, mods);
                let targets = pub_use
                    .leaves
                    .iter()
                    .flat_map(|leaf| tables.targets(file, pub_use, leaf, &module))
                    .collect();
                uses.push((module, targets));
            }
        }

        // Every module: the declared ones, and each module on the way to a symbol.
        let mut all: BTreeSet<ModKey> = tables.declared.keys().cloned().collect();
        for place in tables.places.values() {
            let (krate, mods) = &place.module;
            for len in 0..=mods.len() {
                all.insert((krate.clone(), mods[..len].to_vec()));
            }
        }
        let mut modules: BTreeSet<ModKey> = BTreeSet::new();
        let mut open: BTreeSet<ModKey> = BTreeSet::new();
        let mut exported: BTreeSet<&'a str> = BTreeSet::new();
        loop {
            let mut changed = false;
            for key in &all {
                let (krate, mods) = key;
                let public = match mods.split_last() {
                    None => true,
                    Some((_, parent)) => {
                        tables.declared.get(key).copied().unwrap_or(true)
                            && open.contains(&(krate.clone(), parent.to_vec()))
                    }
                };
                if public {
                    changed |= modules.insert(key.clone());
                    changed |= open.insert(key.clone());
                }
            }
            for (module, targets) in &uses {
                if !open.contains(module) {
                    continue;
                }
                for target in targets {
                    changed |= match target {
                        Target::Module(key) => {
                            let named = modules.insert(key.clone());
                            open.insert(key.clone()) || named
                        }
                        Target::Content(key) => open.insert(key.clone()),
                        Target::Item(symbol) => exported.insert(symbol),
                    };
                }
            }
            if !changed {
                break;
            }
        }
        Self {
            places: tables.places,
            modules,
            open,
            exported,
        }
    }

    pub(super) fn place(&self, symbol: &str) -> Option<&Place> {
        self.places.get(symbol)
    }

    /// True when code outside the crate can name `symbol` by a path: a reachable module,
    /// an item directly in one, or a re-exported item. For a member of another item, true
    /// when its module is reachable.
    pub(super) fn holds(&self, symbol: &str) -> bool {
        let Some(place) = self.places.get(symbol) else {
            return false;
        };
        match &place.own {
            Some(own) => self.modules.contains(own),
            None => self.open.contains(&place.module) || self.exported.contains(symbol),
        }
    }

    fn parse(workspace_root: &Path, file: &str) -> Option<RustFile> {
        if !file.ends_with(".rs") {
            return None;
        }
        let source = std::fs::read_to_string(workspace_root.join(file)).ok()?;
        if !source.contains("pub use") {
            return None;
        }
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .ok()?;
        let tree = parser.parse(&source, None)?;
        let mut out = RustFile::default();
        Self::walk(tree.root_node(), &source, &mut out);
        Some(out)
    }

    /// Collects `mod` items and `pub use` declarations at module level.
    fn walk(node: tree_sitter::Node<'_>, source: &str, out: &mut RustFile) {
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).unwrap_or("");
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            let start = child.start_position().row as u32 + 1;
            let end = child.end_position().row as u32 + 1;
            match child.kind() {
                "mod_item" => {
                    let Some(name) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let body = child.child_by_field_name("body");
                    out.mods.push(ModSpan {
                        name: text(name).to_string(),
                        // Attributes are siblings, so the item starts at `mod` or `pub`.
                        start,
                        end,
                        inline: body.is_some(),
                    });
                    if let Some(body) = body {
                        Self::walk(body, source, out);
                    }
                }
                "use_declaration" => {
                    let mut inner = child.walk();
                    let public = child
                        .children(&mut inner)
                        .any(|c| c.kind() == "visibility_modifier" && text(c).trim() == "pub");
                    let Some(argument) = child.child_by_field_name("argument") else {
                        continue;
                    };
                    if public {
                        let mut leaves = Vec::new();
                        Self::leaves(argument, &[], source, &mut leaves);
                        out.uses.push(PubUse { start, end, leaves });
                    }
                }
                _ => {}
            }
        }
    }

    /// Flattens a use tree: `a::{B, c::*}` gives `a::B` and the glob `a::c`.
    fn leaves(node: tree_sitter::Node<'_>, prefix: &[String], source: &str, out: &mut Vec<Leaf>) {
        let segments = |n: tree_sitter::Node<'_>| -> Vec<String> {
            n.utf8_text(source.as_bytes())
                .unwrap_or("")
                .split("::")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let mut path = prefix.to_vec();
        match node.kind() {
            "use_as_clause" => {
                if let Some(inner) = node.child_by_field_name("path") {
                    Self::leaves(inner, prefix, source, out);
                }
            }
            "use_list" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    Self::leaves(child, prefix, source, out);
                }
            }
            "scoped_use_list" => {
                if let Some(inner) = node.child_by_field_name("path") {
                    path.extend(segments(inner));
                }
                if let Some(list) = node.child_by_field_name("list") {
                    Self::leaves(list, &path, source, out);
                }
            }
            "use_wildcard" => {
                if let Some(inner) = node.named_child(0) {
                    path.extend(segments(inner));
                }
                out.push(Leaf { path, glob: true });
            }
            _ => {
                path.extend(segments(node));
                out.push(Leaf { path, glob: false });
            }
        }
    }
}

impl<'a> Tables<'a> {
    fn new(graph: &'a ScipGraph, rust: &[&'a ScipSymbol]) -> Self {
        let mut tables = Self {
            places: BTreeMap::new(),
            by_id: BTreeMap::new(),
            by_file: BTreeMap::new(),
            direct: BTreeMap::new(),
            declared: BTreeMap::new(),
            refs: BTreeMap::new(),
        };
        for symbol in rust {
            let Some(place) = Self::place(&symbol.symbol) else {
                continue;
            };
            tables.by_id.insert(symbol.id.as_str(), symbol);
            tables
                .by_file
                .entry(symbol.file.as_str())
                .or_default()
                .push(symbol);
            if place.direct {
                tables
                    .direct
                    .entry((place.module.clone(), symbol.name.as_str()))
                    .or_default()
                    .push(symbol);
            }
            if let Some(own) = &place.own {
                let public = symbol.signature.trim_start().starts_with("pub mod ");
                tables.declared.insert(own.clone(), public);
            }
            tables.places.insert(symbol.symbol.as_str(), place);
        }
        for r in &graph.refs {
            if r.from_id.is_none() && r.from_file.ends_with(".rs") {
                tables.refs.entry(r.from_file.as_str()).or_default().push(r);
            }
        }
        tables
    }

    fn place(symbol: &str) -> Option<Place> {
        let parsed = scip::symbol::parse_symbol(symbol).ok()?;
        let package = parsed.package.as_ref()?;
        let krate = format!("{} {} {}", package.manager, package.name, package.version);
        let mut names: Vec<String> = parsed
            .descriptors
            .iter()
            .take_while(|d| d.suffix.enum_value_or_default() == Suffix::Namespace)
            .map(|d| d.name.clone())
            .collect();
        let rest = parsed.descriptors.len() - names.len();
        if rest > 0 {
            return Some(Place {
                module: (krate, names),
                direct: rest == 1,
                own: None,
            });
        }
        // rust-analyzer names the crate root `crate/`.
        if names == ["crate"] {
            names.clear();
        }
        let own = (krate.clone(), names.clone());
        names.pop();
        Some(Place {
            module: (krate, names),
            direct: true,
            own: Some(own),
        })
    }

    /// The module that `file` is the source of: from a symbol the file defines, else from
    /// a `mod a;` line in it.
    fn file_module(&self, file: &str, parsed: &RustFile) -> Option<ModKey> {
        let strip = |key: &ModKey, chain: Vec<&str>| -> Option<ModKey> {
            let (krate, mods) = key;
            let keep = mods.len().checked_sub(chain.len())?;
            mods[keep..]
                .iter()
                .map(String::as_str)
                .eq(chain)
                .then(|| (krate.clone(), mods[..keep].to_vec()))
        };
        let from_symbols = self
            .by_file
            .get(file)
            .into_iter()
            .flatten()
            .find_map(|symbol| {
                let place = self.places.get(symbol.symbol.as_str())?;
                match &place.own {
                    // rust-analyzer defines a file module at the top of its own file.
                    Some(own) if !parsed.is_inline_at(symbol.line, &symbol.name) => {
                        Some(own.clone())
                    }
                    Some(_) => strip(&place.module, parsed.chain(symbol.line, Some(&symbol.name))),
                    None => strip(&place.module, parsed.chain(symbol.line, None)),
                }
            });
        from_symbols.or_else(|| {
            self.refs.get(file).into_iter().flatten().find_map(|r| {
                let module = self.by_id.get(r.to_id.as_str())?;
                let place = self.places.get(module.symbol.as_str())?;
                place.own.as_ref()?;
                parsed
                    .declares_at(r.line, &module.name)
                    .then(|| strip(&place.module, parsed.chain(r.line, None)))
                    .flatten()
            })
        })
    }

    /// The symbols one `pub use` name stands for, in `module`.
    fn targets(
        &self,
        file: &str,
        pub_use: &PubUse,
        leaf: &Leaf,
        module: &ModKey,
    ) -> Vec<Target<'a>> {
        // `a::{self}` names the module `a`.
        let path = match leaf.path.split_last() {
            Some((last, rest)) if last == "self" && !rest.is_empty() && !leaf.glob => rest,
            _ => leaf.path.as_slice(),
        };
        let name = path
            .last()
            .filter(|n| !matches!(n.as_str(), "crate" | "self" | "super"));
        let from_refs: Vec<Target<'a>> = name
            .into_iter()
            .flat_map(|name| {
                self.refs
                    .get(file)
                    .into_iter()
                    .flatten()
                    .filter(move |r| {
                        pub_use.start <= r.line && r.line <= pub_use.end && r.callee_name == *name
                    })
                    .filter_map(|r| self.by_id.get(r.to_id.as_str()).copied())
            })
            .filter_map(|symbol| self.target(symbol, leaf.glob))
            .collect();
        if from_refs.is_empty() {
            self.by_path(module, path, leaf.glob)
        } else {
            from_refs
        }
    }

    /// A glob re-exports the content of a module; a glob of an enum adds no item (its
    /// variants are public with it).
    fn target(&self, symbol: &'a ScipSymbol, glob: bool) -> Option<Target<'a>> {
        let place = self.places.get(symbol.symbol.as_str())?;
        match &place.own {
            Some(own) if glob => Some(Target::Content(own.clone())),
            Some(own) => Some(Target::Module(own.clone())),
            None if glob => None,
            None => Some(Target::Item(symbol.symbol.as_str())),
        }
    }

    /// Resolves a use path from `module` through modules of the same crate.
    fn by_path(&self, module: &ModKey, path: &[String], glob: bool) -> Vec<Target<'a>> {
        let (krate, mut mods) = module.clone();
        let mut rest = path;
        match rest.first().map(String::as_str) {
            Some("crate") => {
                mods.clear();
                rest = &rest[1..];
            }
            Some("self") => rest = &rest[1..],
            Some("super") => {
                while rest.first().is_some_and(|s| s == "super") {
                    if mods.pop().is_none() {
                        return Vec::new();
                    }
                    rest = &rest[1..];
                }
            }
            _ => {}
        }
        let (through, last) = if glob {
            (rest, None)
        } else {
            match rest.split_last() {
                Some((last, through)) => (through, Some(last)),
                None => return Vec::new(),
            }
        };
        for segment in through {
            mods.push(segment.clone());
            if !self.declared.contains_key(&(krate.clone(), mods.clone())) {
                return Vec::new();
            }
        }
        let key = (krate, mods);
        match last {
            None => vec![Target::Content(key)],
            Some(name) => self
                .direct
                .get(&(key, name.as_str()))
                .into_iter()
                .flatten()
                .filter_map(|symbol| self.target(symbol, false))
                .collect(),
        }
    }
}
