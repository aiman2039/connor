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
//! - its own data folder (`XDG_DATA_HOME`, see `instances.rs`): approvals saved as "always
//!   allow" in the user's own OpenCode skip every ask, and Connor never sends "always".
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
