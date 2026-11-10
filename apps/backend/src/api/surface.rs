use std::collections::{BTreeMap, BTreeSet};

use scip::types::Descriptor;
use scip::types::descriptor::Suffix;

use super::{ApiBaseline, ApiHelpers, ApiItem, BASELINE_VERSION, ComponentDrift, ItemUsers};
use crate::scip::{ScipGraph, ScipSymbol};

/// SCIP scheme of rust-analyzer symbols.
const RUST_SCHEME: &str = "rust-analyzer ";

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

/// Symbol string to its symbol, for container lookup.
type BySymbol<'a> = BTreeMap<&'a str, &'a ScipSymbol>;

/// An item of a component: owner folder, parent path, kind, name.
type UserKey<'a> = (&'a str, String, &'a str, &'a str);

impl ApiHelpers {
    /// The public Rust items of each component in `folders`. An item belongs to the
    /// deepest component folder that holds its definition file.
    pub fn surface(graph: &ScipGraph, folders: &[&str]) -> ApiBaseline {
        let by_symbol: BySymbol<'_> = graph
            .symbols
            .iter()
            .map(|s| (s.symbol.as_str(), s))
            .collect();
        let mut components: BTreeMap<String, Vec<ApiItem>> = BTreeMap::new();
        for symbol in &graph.symbols {
            if !symbol.symbol.starts_with(RUST_SCHEME) || !Self::is_public(symbol, &by_symbol) {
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
    /// components whose code refers to a Rust symbol with the same path, kind and name.
    /// A removed item that no code defines any more has no users here.
    pub fn add_users(drift: &mut [ComponentDrift], graph: &ScipGraph, folders: &[&str]) {
        let by_id: BTreeMap<&str, &ScipSymbol> =
            graph.symbols.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut users: BTreeMap<UserKey<'_>, BTreeSet<&str>> = BTreeMap::new();
        for r in &graph.refs {
            let Some(symbol) = by_id.get(r.to_id.as_str()) else {
                continue;
            };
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
                    let found = users.get(&key)?;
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

    fn is_public(symbol: &ScipSymbol, by_symbol: &BySymbol<'_>) -> bool {
        let container = Self::container(&symbol.symbol).and_then(|c| by_symbol.get(c.as_str()));
        let inherits = symbol.kind == "EnumMember"
            || container.is_some_and(|c| INHERITING_KINDS.contains(&c.kind.as_str()));
        if inherits {
            return container.is_some_and(|c| Self::is_public(c, by_symbol));
        }
        if Self::visibility(&symbol.signature) != Visibility::Public {
            return false;
        }
        match container {
            Some(c) if CONTAINER_KINDS.contains(&c.kind.as_str()) => Self::is_public(c, by_symbol),
            _ => true,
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

    /// The symbol that contains `symbol`: its parent descriptor, or for an item in an
    /// `impl` block (`m/impl#[Type]f().`) the implemented type in the same module.
    fn container(symbol: &str) -> Option<String> {
        let mut parsed = scip::symbol::parse_symbol(symbol).ok()?;
        parsed.descriptors.pop()?;
        let impl_at = parsed
            .descriptors
            .iter()
            .rposition(|d| d.name == "impl" && Self::suffix(d) == Suffix::Type);
        if let Some(at) = impl_at {
            let target = parsed.descriptors.get(at + 1)?.name.clone();
            parsed.descriptors.truncate(at);
            parsed.descriptors.push(Descriptor {
                name: target,
                suffix: Suffix::Type.into(),
                ..Descriptor::default()
            });
        }
        if parsed.descriptors.is_empty() {
            return None;
        }
        Some(scip::symbol::format_symbol(parsed))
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
