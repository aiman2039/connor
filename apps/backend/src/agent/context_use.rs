//! What a thread used of its context (#728): tool calls per tool, and how many tool calls
//! named something a scope context pack section lists. Recorded to tune the pack budgets;
//! nothing changes the budgets on its own.
//!
//! A section counts as used by a tool call when the call's input names a path, a
//! `file:line` file, a `Type::member` or a type-like name (`ScopePack`) that the section
//! lists. The scope folder and its parents are left out, since every call in the scope
//! names them. It is an estimate: a model can use a section without naming it again.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::scope_pack::ScopePack;
use crate::scope::ScopeHelpers;

/// Counts per thread, saved in the thread record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ContextUse {
    /// Tool calls per tool name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(test, ts(as = "Option<BTreeMap<String, u64>>", optional))]
    pub tools: BTreeMap<String, u64>,
    /// Per pack section: the tool calls that named something the section lists.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(test, ts(as = "Option<BTreeMap<String, u64>>", optional))]
    pub pack: BTreeMap<String, u64>,
}

impl ContextUse {
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty() && self.pack.is_empty()
    }

    /// Counts the calls `(name, input)` of one model turn against `pack`.
    pub fn record<'a>(
        &mut self,
        calls: impl IntoIterator<Item = (&'a str, &'a serde_json::Value)>,
        pack: Option<&ScopePack>,
    ) {
        let names: Vec<(&str, BTreeSet<String>)> = pack
            .map(|pack| {
                let skip = ScopeHelpers::folder_chain(&pack.scope);
                pack.sections
                    .iter()
                    .filter(|(name, _)| name != "about")
                    .map(|(name, text)| (name.as_str(), Self::names(text, &skip)))
                    .collect()
            })
            .unwrap_or_default();
        for (tool, input) in calls {
            *self.tools.entry(tool.to_string()).or_default() += 1;
            let input = input.to_string();
            for (section, listed) in &names {
                if listed.iter().any(|name| input.contains(name.as_str())) {
                    *self.pack.entry((*section).to_string()).or_default() += 1;
                }
            }
        }
    }

    /// The names a section lists that a tool call could name: paths, `file:line` files,
    /// `Type::member` and type-like names; not the folders in `skip`.
    fn names(text: &str, skip: &[String]) -> BTreeSet<String> {
        text.split(|c: char| c.is_whitespace() || "`()[],;\"'<>".contains(c))
            .map(|word| {
                let word = word.trim_end_matches(['.', ':']);
                match word.rsplit_once(':') {
                    Some((file, line))
                        if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) =>
                    {
                        file
                    }
                    _ => word,
                }
            })
            .filter(|word| {
                let path = word.contains('/') || word.contains("::");
                let type_like = word.len() >= 4
                    && word.starts_with(|c: char| c.is_ascii_uppercase())
                    && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && word.chars().any(|c| c.is_ascii_lowercase());
                (path || type_like) && !skip.iter().any(|folder| folder == word)
            })
            .map(str::to_string)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pack() -> ScopePack {
        ScopePack {
            scope: "apps/a".into(),
            component: "apps/a".into(),
            sections: vec![
                (
                    "about".into(),
                    "Use `read_file` and `ScopePack` docs".into(),
                ),
                ("spec".into(), "## apps/a/.connor.md\nuses `apps/b`".into()),
                (
                    "edges".into(),
                    "- uses `apps/b`: calls `x()` at apps/a/src/lib.rs:3".into(),
                ),
                ("public API".into(), "- `Widget::draw`, `Widget`".into()),
            ],
            inputs: String::new(),
        }
    }

    #[test]
    fn counts_tools_and_the_pack_sections_a_call_names() {
        let mut used = ContextUse::default();
        let read = json!({ "path": "apps/a/src/lib.rs" });
        let api = json!({ "query": "callers", "symbol": "Widget" });
        let scope = json!({ "path": "apps/a" });
        let other = json!({ "path": "apps/b/x.rs" });
        used.record(
            [
                ("read_file", &read),
                ("scip_query", &api),
                ("list_dir", &scope),
                ("read_file", &other),
            ],
            Some(&pack()),
        );
        assert_eq!(used.tools["read_file"], 2);
        assert_eq!(used.tools["scip_query"], 1);
        assert_eq!(used.pack.get("edges"), Some(&2), "{used:?}");
        assert_eq!(used.pack.get("public API"), Some(&1));
        assert_eq!(used.pack.get("spec"), Some(&1), "spec lists `apps/b`");
        assert!(
            !used.pack.contains_key("about"),
            "the header is not a section"
        );
        // The scope folder alone counts for no section.
        let mut alone = ContextUse::default();
        alone.record([("list_dir", &scope)], Some(&pack()));
        assert!(alone.pack.is_empty(), "{alone:?}");
        // No pack: tools only.
        let mut bare = ContextUse::default();
        bare.record([("read_file", &read)], None);
        assert_eq!((bare.tools.len(), bare.pack.len()), (1, 0));
    }
}
