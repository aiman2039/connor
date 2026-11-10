//! Public API baseline: each component's public Rust items and exported TypeScript items,
//! from the SCIP index and the source text.
//!
//! `connor api snapshot` writes the surface to [`BASELINE_FILE`] (the approved baseline);
//! `connor api diff` and checks C0013 / C0020 compare the current surface against it. A
//! component's change is [`Bump::Major`] when an item was removed or changed, else
//! [`Bump::Minor`].
//!
//! Visibility rule (rust-analyzer writes the declaration, with its visibility, as the
//! symbol signature):
//! - An item is public when its signature starts with `pub ` (`pub fn`, `pub struct`,
//!   `pub mod`, a `pub` field). `pub(crate)`, `pub(super)`, `pub(in …)`, `pub(self)` and no
//!   visibility are not public.
//! - Enum variants, their fields, and trait items have no own visibility: they are public
//!   when their enum or trait is public.
//! - A member (field, method, associated item) of a struct, enum, union or trait that is
//!   not public is not public.
//! - Module privacy is followed from the crate root (`modules.rs`): a `pub` item counts
//!   only when its module has a public path (`pub mod` in each step), or when a `pub use`
//!   in such a module re-exports the item, its module, or the content of its module
//!   (`pub use m::*`). So a `pub fn` in a private `mod` is not public, and a binary crate
//!   whose modules are all private has no public items. `pub use` lines are found with
//!   tree-sitter and resolved with the SCIP references on them; no project code runs.
//! - A re-exported item keeps the path of its definition (`krate::private::Item`), so
//!   moving the `pub use` does not change the baseline.
//! - A module the index has no declaration for counts as `pub`.
//! - scip-typescript gives no visibility, so TypeScript items come from tree-sitter
//!   `export` analysis of each component's entry files (`typescript.rs`): exported
//!   functions, classes, interfaces, enums, type aliases and bindings, with the
//!   declaration text as the signature. The index only says which files are TypeScript
//!   sources of the project.

mod diff;
mod modules;
mod semver;
mod surface;
mod typescript;
mod wire;
mod wire_diff;
mod wire_parse;

pub use semver::{SEMVER_INSTALL, SEMVER_TOOL, SemverBreak, SemverHelpers, SemverOutcome};
pub use wire::{
    Direction, WIRE_FILE, WIRE_VERSION, WireChange, WireDef, WireHelpers, WireObject, WireSnapshot,
    WireType,
};

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::BackendError;

/// The approved baseline, at the repo root.
pub const BASELINE_FILE: &str = "connor-api.json";

/// The baseline format version (`v`).
pub const BASELINE_VERSION: u32 = 1;

/// One public item of a component.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ApiItem {
    /// Module path of the item's parent, e.g. `connor_backend::scip::ScipIndex`. For a
    /// TypeScript item: its file without the extension (`apps/web/src/chart/layout`),
    /// plus `::Type` for a member.
    pub path: String,
    /// SCIP kind, e.g. `Function`, `Struct`, `Field`. For a TypeScript item, the kind of
    /// its declaration: `Function`, `Class`, `Interface`, `TypeAlias`, `Enum`, …
    pub kind: String,
    pub name: String,
    /// Declaration as rust-analyzer writes it (TypeScript: the source text without the
    /// body), whitespace collapsed.
    pub signature: String,
}

/// The public API of every component: the content of [`BASELINE_FILE`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiBaseline {
    pub v: u32,
    /// Component folder to its items, sorted by path, kind, name, signature. Components
    /// without public items are left out.
    pub components: BTreeMap<String, Vec<ApiItem>>,
}

/// One item whose signature changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ApiChange {
    pub path: String,
    pub kind: String,
    pub name: String,
    pub before: String,
    pub after: String,
}

/// The semver class of a component's change: what a version number would need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Bump {
    /// Items were only added: nothing that uses the component breaks.
    Minor,
    /// An item was removed or its signature changed: a user can break.
    Major,
}

impl Bump {
    pub fn name(self) -> &'static str {
        match self {
            Self::Minor => "minor",
            Self::Major => "major",
        }
    }
}

/// The other components that use one removed or changed item today (SCIP references).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ItemUsers {
    pub path: String,
    pub kind: String,
    pub name: String,
    pub components: Vec<String>,
}

/// What changed in one component since the baseline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ComponentDrift {
    pub component: String,
    pub bump: Bump,
    pub added: Vec<ApiItem>,
    pub removed: Vec<ApiItem>,
    pub changed: Vec<ApiChange>,
    /// Users of the removed and changed items, from [`ApiHelpers::add_users`]; items with
    /// no user in other components are left out.
    pub users: Vec<ItemUsers>,
}

impl ComponentDrift {
    /// `1 added, 0 removed, 2 changed`.
    pub fn summary(&self) -> String {
        format!(
            "{} added, {} removed, {} changed",
            self.added.len(),
            self.removed.len(),
            self.changed.len()
        )
    }

    /// Every component that uses a removed or changed item, sorted.
    pub fn all_users(&self) -> Vec<&str> {
        let users: std::collections::BTreeSet<&str> = self
            .users
            .iter()
            .flat_map(|u| u.components.iter().map(String::as_str))
            .collect();
        users.into_iter().collect()
    }
}

pub struct ApiHelpers;

impl ApiHelpers {
    /// The baseline in `workspace_root`; `None` when there is no baseline file.
    pub fn read(workspace_root: &Path) -> Result<Option<ApiBaseline>, BackendError> {
        let path = workspace_root.join(BASELINE_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(&path).map_err(|source| BackendError::Io {
            path: BASELINE_FILE.to_string(),
            source,
        })?;
        let baseline: ApiBaseline =
            serde_json::from_str(&raw).map_err(|err| BackendError::Jsonc {
                path: BASELINE_FILE.to_string(),
                reason: err.to_string(),
            })?;
        if baseline.v != BASELINE_VERSION {
            return Err(BackendError::Jsonc {
                path: BASELINE_FILE.to_string(),
                reason: format!(
                    "unsupported version {}; expected {BASELINE_VERSION}",
                    baseline.v
                ),
            });
        }
        Ok(Some(baseline))
    }

    /// Writes `baseline` to [`BASELINE_FILE`]: pretty JSON, stable order, final newline.
    pub fn write(workspace_root: &Path, baseline: &ApiBaseline) -> Result<(), BackendError> {
        let text = serde_json::to_string_pretty(baseline).map_err(|err| BackendError::Jsonc {
            path: BASELINE_FILE.to_string(),
            reason: err.to_string(),
        })?;
        std::fs::write(workspace_root.join(BASELINE_FILE), text + "\n").map_err(|source| {
            BackendError::Io {
                path: BASELINE_FILE.to_string(),
                source,
            }
        })
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod wire_tests;
