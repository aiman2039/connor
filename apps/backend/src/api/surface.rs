use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use scip::types::Descriptor;
use scip::types::descriptor::Suffix;

use super::modules::Reach;
use super::typescript::TsExports;
use super::{ApiBaseline, ApiHelpers, ApiItem, BASELINE_VERSION, ComponentDrift, ItemUsers};
use crate::scip::{ScipGraph, ScipSymbol};

/// SCIP scheme of rust-analyzer symbols.
const RUST_SCHEME: &str = "rust-analyzer ";

/// SCIP scheme of scip-typescript symbols.
const TS_SCHEME: &str = "scip-typescript ";

/// Kinds whose members (fields, methods, associated items) are hidden when the kind
/// itself is not public.
const CONTAINER_KINDS: &[&str] = &["Struct", "Enum", "Union", "Trait", "EnumMember"];

/// Kinds whose members have no own visibility and take the container's.
const INHERITING_KINDS: &[&str] = &["Trait", "EnumMember"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visibility {
    /// `pub `.
    Public,
    /// `pub(crate)`, `pub(super)`, `pub(in …)`, `pub(self)`.
    Restricted,
    /// No visibility keyword: private, or inherited from the enum or trait.
    Unmarked,
}

/// What holds a symbol.
enum Parent<'a> {
    /// A module: the symbol is a module-level item.
    Module,
    /// The item named by the parent descriptor, or the candidates for the type of an
    /// `impl` block.
    Items(Vec<&'a ScipSymbol>),
    /// An `impl` block whose type the index does not define.
    Unknown,
}

/// The Rust symbols of a graph, with what decides if one is public.
struct Visible<'a> {
    by_symbol: BTreeMap<&'a str, &'a ScipSymbol>,
    reach: Reach<'a>,
    /// Types by crate and name, for an `impl` block in another module than its type.
    types: BTreeMap<(String, &'a str), Vec<&'a ScipSymbol>>,
    /// Types a file refers to outside function bodies (the `impl` line among them).
    file_types: BTreeMap<(&'a str, &'a str), BTreeSet<&'a str>>,
}

impl<'a> Visible<'a> {
    fn new(workspace_root: &Path, graph: &'a ScipGraph) -> Self {
        let rust: Vec<&ScipSymbol> = graph
            .symbols
            .iter()
            .filter(|s| s.symbol.starts_with(RUST_SCHEME))
            .collect();
        let by_symbol: BTreeMap<&str, &ScipSymbol> =
            rust.iter().map(|s| (s.symbol.as_str(), *s)).collect();
        let by_id: BTreeMap<&str, &ScipSymbol> = rust.iter().map(|s| (s.id.as_str(), *s)).collect();
        let is_type = |s: &ScipSymbol| CONTAINER_KINDS.contains(&s.kind.as_str());
        let mut types: BTreeMap<(String, &str), Vec<&ScipSymbol>> = BTreeMap::new();
        for symbol in rust.iter().filter(|s| is_type(s)) {
            if let Some(krate) = Self::krate(&symbol.symbol) {
                types
                    .entry((krate, symbol.name.as_str()))
                    .or_default()
                    .push(symbol);
            }
        }
        let mut file_types: BTreeMap<(&str, &str), BTreeSet<&str>> = BTreeMap::new();
        for r in graph.refs.iter().filter(|r| r.from_id.is_none()) {
            if let Some(symbol) = by_id.get(r.to_id.as_str()).filter(|s| is_type(s)) {
                file_types
                    .entry((r.from_file.as_str(), symbol.name.as_str()))
                    .or_default()
                    .insert(symbol.symbol.as_str());
            }
        }
        Self {
            reach: Reach::build(workspace_root, graph, &rust),
            by_symbol,
            types,
            file_types,
        }
    }

    fn krate(symbol: &str) -> Option<String> {
        let parsed = scip::symbol::parse_symbol(symbol).ok()?;
        Some(parsed.package.as_ref()?.name.clone())
    }

    fn is_public(&self, symbol: &'a ScipSymbol) -> bool {
        let parent = self.parent(symbol);
        let containers: Vec<&ScipSymbol> = match &parent {
            Parent::Items(items) => items
                .iter()
                .copied()
                .filter(|c| CONTAINER_KINDS.contains(&c.kind.as_str()))
                .collect(),
            _ => Vec::new(),
        };
        let inherits = symbol.kind == "EnumMember"
            || containers
                .iter()
                .any(|c| INHERITING_KINDS.contains(&c.kind.as_str()));
        if inherits {
            return containers.iter().any(|c| self.is_public(c));
        }
        if ApiHelpers::visibility(&symbol.signature) != Visibility::Public {
            return false;
        }
        match parent {
            Parent::Module | Parent::Unknown => self.reach.holds(&symbol.symbol),
            // An item inside a function has no path from outside.
            Parent::Items(_) => containers.iter().any(|c| self.is_public(c)),
        }
    }

    /// What holds `symbol`: its module, its parent descriptor, or for an item in an
    /// `impl` block (`m/impl#[Type]f().`) the implemented type. The type is the one of
    /// that name in the same module; else the types of that name the file refers to
    /// outside function bodies; else every type of that name in the crate.
    fn parent(&self, symbol: &'a ScipSymbol) -> Parent<'a> {
        if self.reach.place(&symbol.symbol).is_some_and(|p| p.direct) {
            return Parent::Module;
        }
        let Ok(mut parsed) = scip::symbol::parse_symbol(&symbol.symbol) else {
            return Parent::Unknown;
        };
        parsed.descriptors.pop();
        let impl_at = parsed
            .descriptors
            .iter()
            .rposition(|d| d.name == "impl" && ApiHelpers::suffix(d) == Suffix::Type);
        let Some(at) = impl_at else {
            let parent = scip::symbol::format_symbol(parsed);
            let found = self.by_symbol.get(parent.as_str()).copied();
            return Parent::Items(found.into_iter().collect());
        };
        let Some(target) = parsed.descriptors.get(at + 1).map(|d| d.name.clone()) else {
            return Parent::Unknown;
        };
        // `Foo<T>` -> `Foo`.
        let target = target.split('<').next().unwrap_or(&target).to_string();
        let krate = parsed.package.as_ref().map(|p| p.name.clone());
        parsed.descriptors.truncate(at);
        parsed.descriptors.push(Descriptor {
            name: target.clone(),
            suffix: Suffix::Type.into(),
            ..Descriptor::default()
        });
        let same_module = scip::symbol::format_symbol(parsed);
        if let Some(found) = self.by_symbol.get(same_module.as_str()) {
            return Parent::Items(vec![found]);
        }
        let referred: Vec<&ScipSymbol> = self
            .file_types
            .get(&(symbol.file.as_str(), target.as_str()))
            .into_iter()
            .flatten()
            .filter_map(|s| self.by_symbol.get(s).copied())
            .collect();
        if !referred.is_empty() {
            return Parent::Items(referred);
        }
        let in_crate = krate
            .and_then(|k| self.types.get(&(k, target.as_str())))
            .cloned()
            .unwrap_or_default();
        if in_crate.is_empty() {
            Parent::Unknown
        } else {
            Parent::Items(in_crate)
        }
    }
}

/// An item of a component: owner folder, parent path, kind, name.
type UserKey<'a> = (&'a str, String, &'a str, &'a str);

impl ApiHelpers {
    /// The public items of each component in `folders`: the Rust items of
    /// [`ApiHelpers::rust_surface`] and the exported TypeScript items of the component's
    /// entry files (`typescript.rs`), from the TypeScript files in the index.
    pub fn surface(workspace_root: &Path, graph: &ScipGraph, folders: &[&str]) -> ApiBaseline {
        let mut api = Self::rust_surface(workspace_root, graph, folders);
        let mut files: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for symbol in &graph.symbols {
            if symbol.symbol.starts_with(TS_SCHEME)
                && let Some(owner) = Self::owner(folders, &symbol.file)
            {
                files.entry(owner).or_default().insert(&symbol.file);
            }
        }
        let mut exports = TsExports::new(workspace_root);
        for (folder, files) in files {
            let files: Vec<&str> = files.into_iter().collect();
            let mut items = exports.items(folder, &files);
            if items.is_empty() {
                continue;
            }
            let all = api.components.entry(folder.to_string()).or_default();
            all.append(&mut items);
            all.sort();
            all.dedup();
        }
        api
    }

    /// The public Rust items of each component in `folders`. An item belongs to the
    /// deepest component folder that holds its definition file.
    /// Sources are read from `workspace_root` to find `pub use` lines.
    pub fn rust_surface(workspace_root: &Path, graph: &ScipGraph, folders: &[&str]) -> ApiBaseline {
        let visible = Visible::new(workspace_root, graph);
        let mut components: BTreeMap<String, Vec<ApiItem>> = BTreeMap::new();
        for symbol in &graph.symbols {
            if !symbol.symbol.starts_with(RUST_SCHEME) || !visible.is_public(symbol) {
                continue;
            }
            let (Some(owner), Some(path)) = (
                Self::owner(folders, &symbol.file),
                Self::parent_path(&symbol.symbol),
            ) else {
                continue;
            };
            components
                .entry(owner.to_string())
                .or_default()
                .push(ApiItem {
                    path,
                    kind: symbol.kind.clone(),
                    name: symbol.name.clone(),
                    signature: Self::normalize(&symbol.signature),
                });
        }
        for items in components.values_mut() {
            items.sort();
            items.dedup();
        }
        ApiBaseline {
            v: BASELINE_VERSION,
            components,
        }
    }

    /// Fills `users` of each drift: for every removed or changed item, the other
    /// components whose code refers to a Rust symbol with the same path, kind and name,
    /// or to a TypeScript symbol with the same path and name (the index gives no kind).
    /// A removed item that no code defines any more has no users here.
    pub fn add_users(drift: &mut [ComponentDrift], graph: &ScipGraph, folders: &[&str]) {
        let by_id: BTreeMap<&str, &ScipSymbol> =
            graph.symbols.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut users: BTreeMap<UserKey<'_>, BTreeSet<&str>> = BTreeMap::new();
        let mut ts_users: BTreeMap<(&str, String, &str), BTreeSet<&str>> = BTreeMap::new();
        for r in &graph.refs {
            let Some(symbol) = by_id.get(r.to_id.as_str()) else {
                continue;
            };
            if symbol.symbol.starts_with(TS_SCHEME) {
                if let (Some(owner), Some(from), Some(path)) = (
                    Self::owner(folders, &symbol.file),
                    Self::owner(folders, &r.from_file),
                    Self::ts_path(symbol),
                ) && owner != from
                {
                    ts_users
                        .entry((owner, path, symbol.name.as_str()))
                        .or_default()
                        .insert(from);
                }
                continue;
            }
            if !symbol.symbol.starts_with(RUST_SCHEME) {
                continue;
            }
            let (Some(owner), Some(from), Some(path)) = (
                Self::owner(folders, &symbol.file),
                Self::owner(folders, &r.from_file),
                Self::parent_path(&symbol.symbol),
            ) else {
                continue;
            };
            if owner != from {
                users
                    .entry((owner, path, symbol.kind.as_str(), symbol.name.as_str()))
                    .or_default()
                    .insert(from);
            }
        }
        for component in drift {
            let items: Vec<(&str, &str, &str)> = component
                .removed
                .iter()
                .map(|i| (i.path.as_str(), i.kind.as_str(), i.name.as_str()))
                .chain(
                    component
                        .changed
                        .iter()
                        .map(|c| (c.path.as_str(), c.kind.as_str(), c.name.as_str())),
                )
                .collect();
            component.users = items
                .into_iter()
                .filter_map(|(path, kind, name)| {
                    let key = (component.component.as_str(), path.to_string(), kind, name);
                    let ts_key = (component.component.as_str(), path.to_string(), name);
                    let found = users.get(&key).or_else(|| ts_users.get(&ts_key))?;
                    Some(ItemUsers {
                        path: path.to_string(),
                        kind: kind.to_string(),
                        name: name.to_string(),
                        components: found.iter().map(ToString::to_string).collect(),
                    })
                })
                .collect();
        }
    }

    /// The path a TypeScript symbol has as an API item: its file without the extension,
    /// plus `::Type` for a member. `None` for a symbol deeper than a member.
    fn ts_path(symbol: &ScipSymbol) -> Option<String> {
        let parsed = scip::symbol::parse_symbol(&symbol.symbol).ok()?;
        let inner: Vec<&Descriptor> = parsed
            .descriptors
            .iter()
            .skip_while(|d| Self::suffix(d) == Suffix::Namespace)
            .collect();
        let file = symbol
            .file
            .rsplit_once('.')
            .map_or(symbol.file.as_str(), |(stem, _)| stem);
        match inner.as_slice() {
            [_] => Some(file.to_string()),
            [owner, _] => Some(format!("{file}::{}", owner.name)),
            _ => None,
        }
    }

    fn visibility(signature: &str) -> Visibility {
        let text = signature.trim_start();
        let Some(rest) = text.strip_prefix("pub") else {
            return Visibility::Unmarked;
        };
        if rest.trim_start().starts_with('(') {
            Visibility::Restricted
        } else if rest.starts_with(char::is_whitespace) {
            Visibility::Public
        } else {
            Visibility::Unmarked
        }
    }

    /// `crate::module::Type` for the parent of `symbol`; `impl` blocks show as their type.
    fn parent_path(symbol: &str) -> Option<String> {
        let parsed = scip::symbol::parse_symbol(symbol).ok()?;
        let krate = parsed.package.as_ref()?.name.replace('-', "_");
        let (_, parents) = parsed.descriptors.split_last()?;
        let mut parts = vec![krate];
        for descriptor in parents {
            if descriptor.name == "impl" && Self::suffix(descriptor) == Suffix::Type {
                continue;
            }
            parts.push(descriptor.name.clone());
        }
        Some(parts.join("::"))
    }

    fn suffix(descriptor: &Descriptor) -> Suffix {
        descriptor.suffix.enum_value_or_default()
    }

    /// Deepest folder in `folders` that holds `file`.
    fn owner<'a>(folders: &[&'a str], file: &str) -> Option<&'a str> {
        folders
            .iter()
            .copied()
            .filter(|f| *f == "." || file.starts_with(&format!("{f}/")))
            .max_by_key(|f| (*f != ".", f.len()))
    }

    fn normalize(signature: &str) -> String {
        signature.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}
