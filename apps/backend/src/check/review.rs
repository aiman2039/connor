//! Review of a component's description against its code facts. The facts are the
//! component's real dependencies (from the same edges as C0004), its top-level public Rust
//! items, and its manifest packages. `connor approve` stores their fingerprint
//! (`factsHash`) and the lists (`facts`) in `.connor.jsonc` with `status: approved`.
//! C0027 (a warning; C0028 under the root `require reviewed`) reports an approved
//! component whose facts changed since, or that has no fingerprint.
//!
//! Fingerprint format: `uses:<count>:<hash> items:<count>:<hash> packages:<count>:<hash>`.
//! Each hash is the first 12 hex digits of SHA-256 over the sorted lines of that part.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;

use super::components::{Component, ComponentHelpers};
use super::deps::Edge;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::api::ApiHelpers;
use crate::scip::ScipGraph;
use crate::scope::{ApprovedFacts, ComponentStatus, META_FILE, ScopeHelpers};
use crate::spec::Requirement;

/// API kinds that are members of another item. The facts list only top-level items.
const MEMBER_KINDS: &[&str] = &[
    "Field",
    "Method",
    "StaticMethod",
    "EnumMember",
    "TraitMethod",
    "AssociatedType",
    "AssociatedConst",
    "TypeParameter",
];

/// Names listed per change in a message at most.
const MAX_NAMED: usize = 3;

/// The current code facts of one component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentFacts {
    pub fingerprint: String,
    pub facts: ApprovedFacts,
}

/// What one input to the facts holds.
pub(super) struct FactsInput<'a> {
    pub workspace_root: &'a Path,
    pub folders: &'a [&'a str],
    pub graph: &'a ScipGraph,
    pub edges: &'a [Edge],
}

pub(super) struct ReviewHelpers;

impl ReviewHelpers {
    /// Component folder → its current facts.
    pub(super) fn facts(input: &FactsInput<'_>) -> BTreeMap<String, ComponentFacts> {
        let FactsInput {
            workspace_root,
            folders,
            graph,
            edges,
        } = *input;
        // Rust only: TypeScript exports are in the API baseline, not in the approved facts.
        let api = ApiHelpers::rust_surface(workspace_root, graph, folders);
        folders
            .iter()
            .map(|folder| {
                let uses: BTreeSet<String> = edges
                    .iter()
                    .filter(|e| e.from == *folder)
                    .map(|e| e.to.clone())
                    .collect();
                let items: BTreeSet<String> = api
                    .components
                    .get(*folder)
                    .into_iter()
                    .flatten()
                    .filter(|i| !MEMBER_KINDS.contains(&i.kind.as_str()))
                    .map(|i| format!("{} {}", i.kind, i.name))
                    .collect();
                let facts = ApprovedFacts {
                    uses: uses.into_iter().collect(),
                    items: items.into_iter().collect(),
                    packages: Self::packages(workspace_root, folder),
                };
                let current = ComponentFacts {
                    fingerprint: Self::fingerprint(&facts),
                    facts,
                };
                ((*folder).to_string(), current)
            })
            .collect()
    }

    /// C0027 (C0028 when the root spec says `require reviewed`): an approved component
    /// whose fingerprint is absent or differs from the current one.
    pub(super) fn check(
        components: &[Component],
        current: &BTreeMap<String, ComponentFacts>,
    ) -> Vec<Diagnostic> {
        let required = components
            .iter()
            .find(|c| c.folder == ".")
            .and_then(|c| c.spec.as_ref())
            .is_some_and(|spec| {
                spec.requires
                    .iter()
                    .any(|r| r.rule == Requirement::Reviewed)
            });
        let code = if required { Code::C0028 } else { Code::C0027 };
        let mut out = Vec::new();
        for component in components {
            let Some(meta) = &component.meta else {
                continue;
            };
            let (Some(ComponentStatus::Approved), Some(now)) =
                (meta.status, current.get(&component.folder))
            else {
                continue;
            };
            let message = match &meta.facts_hash {
                None => "approved, but never reviewed against the code facts (no `factsHash`)"
                    .to_string(),
                Some(stored) if *stored == now.fingerprint => continue,
                Some(stored) => format!(
                    "approved, but the code facts changed since: {}",
                    Self::changes(stored, meta.facts.as_ref(), now)
                ),
            };
            let folder = component.folder.as_str();
            out.push(Diagnostic {
                file: ComponentHelpers::rel_file(folder, META_FILE),
                line: None,
                code,
                message,
                help: Some(format!(
                    "review the description (`purpose`, spec) against the code, then run `connor approve {folder}` (or Approve in the chart)"
                )),
                component: Some(folder.to_string()),
                target: Some(folder.to_string()),
                stage: Stage::Dependencies,
            });
        }
        out
    }

    /// What changed from the approved facts to `now`, e.g. "2 new dependencies (`a`,
    /// `b`), 1 new public item (`Struct X`)". Without a stored list, the parts of the
    /// fingerprints are compared ("uses 3→4").
    pub(super) fn changes(
        stored_hash: &str,
        stored: Option<&ApprovedFacts>,
        now: &ComponentFacts,
    ) -> String {
        let listed = stored.map(|old| {
            let mut parts = Vec::new();
            for (before, after, noun) in [
                (&old.uses, &now.facts.uses, ("dependency", "dependencies")),
                (
                    &old.items,
                    &now.facts.items,
                    ("public item", "public items"),
                ),
                (&old.packages, &now.facts.packages, ("package", "packages")),
            ] {
                parts.extend(Self::list_change(before, after, noun));
            }
            parts
        });
        match listed {
            Some(parts) if !parts.is_empty() => parts.join(", "),
            _ => Self::part_changes(stored_hash, &now.fingerprint),
        }
    }

    /// "2 new dependencies (`a`, `b`)" and "1 removed dependency (`c`)" for one list.
    fn list_change(before: &[String], after: &[String], noun: (&str, &str)) -> Vec<String> {
        let before: BTreeSet<&String> = before.iter().collect();
        let after: BTreeSet<&String> = after.iter().collect();
        let added: Vec<&String> = after.difference(&before).copied().collect();
        let removed: Vec<&String> = before.difference(&after).copied().collect();
        [("new", added), ("removed", removed)]
            .into_iter()
            .filter(|(_, names)| !names.is_empty())
            .map(|(what, names)| {
                let word = if names.len() == 1 { noun.0 } else { noun.1 };
                let mut shown: Vec<String> = names
                    .iter()
                    .take(MAX_NAMED)
                    .map(|n| format!("`{n}`"))
                    .collect();
                if names.len() > MAX_NAMED {
                    shown.push("…".to_string());
                }
                format!("{} {what} {word} ({})", names.len(), shown.join(", "))
            })
            .collect()
    }

    /// Part-wise comparison of two fingerprints: "uses 3→4, items changed".
    fn part_changes(stored: &str, current: &str) -> String {
        // In fingerprint order.
        let parts = |text: &str| -> Vec<(String, (String, String))> {
            text.split_whitespace()
                .filter_map(|part| {
                    let mut fields = part.splitn(3, ':');
                    let name = fields.next()?.to_string();
                    let count = fields.next()?.to_string();
                    let hash = fields.next()?.to_string();
                    Some((name, (count, hash)))
                })
                .collect()
        };
        let old: BTreeMap<String, (String, String)> = parts(stored).into_iter().collect();
        let new = parts(current);
        let changes: Vec<String> = new
            .iter()
            .filter_map(|(name, (count, hash))| {
                let (old_count, old_hash) = old.get(name)?;
                (old_hash != hash).then(|| {
                    if old_count == count {
                        format!("{name} changed")
                    } else {
                        format!("{name} {old_count}→{count}")
                    }
                })
            })
            .collect();
        if changes.is_empty() {
            "facts changed".to_string()
        } else {
            changes.join(", ")
        }
    }

    fn fingerprint(facts: &ApprovedFacts) -> String {
        [
            ("uses", &facts.uses),
            ("items", &facts.items),
            ("packages", &facts.packages),
        ]
        .iter()
        .map(|(name, lines)| {
            let hash = ScopeHelpers::sha256_hex(&lines.join("\n"));
            format!("{name}:{}:{}", lines.len(), &hash[..12])
        })
        .collect::<Vec<_>>()
        .join(" ")
    }

    /// Dependency names from the component's own `Cargo.toml` and `package.json`, as
    /// `cargo|<section>|<name>` / `npm|<section>|<name>`, sorted.
    fn packages(workspace_root: &Path, folder: &str) -> Vec<String> {
        let dir = workspace_root.join(folder);
        let mut out = BTreeSet::new();
        if let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml"))
            && let Ok(table) = toml::from_str::<toml::Table>(&text)
        {
            for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(deps) = table.get(section).and_then(toml::Value::as_table) {
                    out.extend(deps.keys().map(|name| format!("cargo|{section}|{name}")));
                }
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("package.json"))
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            for section in ["dependencies", "devDependencies", "peerDependencies"] {
                if let Some(deps) = value.get(section).and_then(Value::as_object) {
                    out.extend(deps.keys().map(|name| format!("npm|{section}|{name}")));
                }
            }
        }
        out.into_iter().collect()
    }
}

#[cfg(test)]
#[path = "review_test.rs"]
mod tests;
