//! The policy an `opencode-cli` instance runs under (#632).
//!
//! OpenCode's own permission defaults allow most tools, and its config can come from the
//! checked project (`opencode.json`, `.opencode/`). Connor starts `opencode acp` with:
//!
//! - `OPENCODE_DISABLE_PROJECT_CONFIG=1`: the project's config, agents and plugins are not
//!   loaded, so the checked repo cannot loosen the policy;
//! - `OPENCODE_CONFIG_CONTENT`: every tool asks, at the global level and on the pinned
//!   agent. This source merges last, after the user's global config, so a global `allow`
//!   (even one on the agent) comes before it and loses. Subagents are denied: they would
//!   run under their own agents' rules;
//! - no saved approvals: an approval saved as "Always allow" in the data folder
//!   (`XDG_DATA_HOME`, default the user's own, where the logins are) skips every ask, so
//!   the instance is refused while the folder holds any ([`OpenCodeApprovals`]); Connor
//!   never sends "always". An "Always allow" clicked in OpenCode during a Connor turn
//!   applies until the next turn's check.
//!
//! Every request then reaches Connor's scope check (`acp/client/gate.rs`), which allows
//! reads in the repo and edits in the scope and asks the user for the rest.
//! Checked against OpenCode 2.2.6.

use std::path::{Path, PathBuf};

use serde_json::json;

/// Variables Connor sets for OpenCode; an instance's `env` may not set them.
pub(super) const FORCED_VARS: [&str; 4] = [
    "OPENCODE_CONFIG_CONTENT",
    "OPENCODE_DISABLE_PROJECT_CONFIG",
    "OPENCODE_CONFIG_PROJECT_DISABLE",
    "OPENCODE_DISABLE_AUTOUPDATE",
];

pub(super) struct OpenCodePolicy;

/// Approvals saved as "Always allow" in an OpenCode data folder (`permission` table of each
/// `opencode*.db` in `<XDG_DATA_HOME>/opencode`). A saved approval skips the ask, so
/// Connor runs OpenCode on a folder only while there are none (#632).
pub struct OpenCodeApprovals;

impl OpenCodeApprovals {
    /// OpenCode's databases in the data folder `data_home` (`XDG_DATA_HOME`).
    pub fn databases(data_home: &Path) -> Vec<PathBuf> {
        let dir = data_home.join("opencode");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("opencode") && n.ends_with(".db"))
            })
            .collect();
        found.sort();
        found
    }

    /// Saved approvals in all of the folder's databases. Fails closed: a database that
    /// cannot be read, or has no `permission` table, is an error.
    pub fn count(data_home: &Path) -> Result<u64, String> {
        let mut total = 0;
        for db in Self::databases(data_home) {
            let open = rusqlite::Connection::open_with_flags(
                &db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            );
            let rows: Result<i64, _> = open.and_then(|conn| {
                conn.query_row("SELECT COUNT(*) FROM permission", [], |row| row.get(0))
            });
            let rows = rows.map_err(|err| {
                format!(
                    "cannot read OpenCode's saved approvals in {}: {err}",
                    db.display()
                )
            })?;
            total += u64::try_from(rows).unwrap_or(0);
        }
        Ok(total)
    }

    /// Deletes the saved approvals of every database in the folder; returns how many.
    pub fn clear(data_home: &Path) -> Result<u64, String> {
        let mut total = 0;
        for db in Self::databases(data_home) {
            let deleted = rusqlite::Connection::open(&db)
                .and_then(|conn| conn.execute("DELETE FROM permission", []))
                .map_err(|err| format!("cannot clear {}: {err}", db.display()))?;
            total += deleted as u64;
        }
        Ok(total)
    }
}

/// OpenCode's recently used models, newest first (`$XDG_STATE_HOME/opencode/model.json`,
/// default `~/.local/state`). Model choice only: no credentials are in that file.
pub(super) struct RecentModels;

impl RecentModels {
    pub(super) fn path(state_home: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
        let base = match state_home.filter(|s| !s.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => home?.join(".local/state"),
        };
        Some(base.join("opencode/model.json"))
    }

    /// `provider/model` ids from the file's `recent` list; anything unreadable is none.
    pub(super) fn parse(text: &str) -> Vec<String> {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
            return Vec::new();
        };
        value["recent"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let provider = entry["providerID"].as_str()?;
                let model = entry["modelID"].as_str()?;
                Some(format!("{provider}/{model}"))
            })
            .collect()
    }
}

impl OpenCodePolicy {
    /// The environment that holds the policy for a session pinned to agent `mode`.
    pub(super) fn env(mode: &str) -> Vec<(String, String)> {
        let rules = json!({ "*": "ask", "subagent": "deny" });
        let content = json!({
            "permission": rules,
            "agent": { mode: { "permission": rules } },
        });
        vec![
            ("OPENCODE_CONFIG_CONTENT".to_string(), content.to_string()),
            (
                "OPENCODE_DISABLE_PROJECT_CONFIG".to_string(),
                "1".to_string(),
            ),
            // The version check holds only while the program does not replace itself.
            ("OPENCODE_DISABLE_AUTOUPDATE".to_string(), "1".to_string()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_approvals_are_counted_cleared_and_unreadable_ones_refused() {
        let dir = crate::scope::TestRepo::new("opencode-approvals");
        let data = dir.join("data");
        assert_eq!(OpenCodeApprovals::count(&data), Ok(0), "no folder: none");
        std::fs::create_dir_all(data.join("opencode")).unwrap();
        let db = data.join("opencode/opencode.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE permission (id text, project_id text, action text, resource text);
             INSERT INTO permission VALUES ('a','p','shell','*'), ('b','p','edit','*');",
        )
        .unwrap();
        drop(conn);
        assert_eq!(OpenCodeApprovals::count(&data), Ok(2));
        std::fs::write(data.join("opencode/opencode-next.db"), b"not a database").unwrap();
        let err = OpenCodeApprovals::count(&data).unwrap_err();
        assert!(err.contains("opencode-next.db"), "{err}");
        std::fs::remove_file(data.join("opencode/opencode-next.db")).unwrap();
        assert_eq!(OpenCodeApprovals::clear(&data), Ok(2));
        assert_eq!(OpenCodeApprovals::count(&data), Ok(0));
    }

    #[test]
    fn recent_models_come_from_opencode_state_newest_first() {
        let text = r#"{"recent":[{"providerID":"openrouter","modelID":"deepseek/v4"},{"providerID":"opencode","modelID":"free-1"},{"bad":1}]}"#;
        assert_eq!(
            RecentModels::parse(text),
            ["openrouter/deepseek/v4", "opencode/free-1"]
        );
        assert!(RecentModels::parse("not json").is_empty());
        let home = Path::new("/home/u");
        assert_eq!(
            RecentModels::path(None, Some(home)).unwrap(),
            Path::new("/home/u/.local/state/opencode/model.json")
        );
        assert_eq!(
            RecentModels::path(Some("/s"), Some(home)).unwrap(),
            Path::new("/s/opencode/model.json")
        );
    }

    #[test]
    fn every_tool_asks_on_the_pinned_agent_and_project_config_is_off() {
        let env: std::collections::BTreeMap<_, _> =
            OpenCodePolicy::env("build").into_iter().collect();
        assert_eq!(env["OPENCODE_DISABLE_PROJECT_CONFIG"], "1");
        let content: serde_json::Value =
            serde_json::from_str(&env["OPENCODE_CONFIG_CONTENT"]).unwrap();
        let rules = json!({ "*": "ask", "subagent": "deny" });
        assert_eq!(content["permission"], rules);
        assert_eq!(content["agent"]["build"]["permission"], rules);
        for key in env.keys() {
            assert!(FORCED_VARS.contains(&key.as_str()), "{key}");
        }
    }
}
