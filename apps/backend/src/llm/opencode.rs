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

use serde_json::json;

/// Variables Connor sets for OpenCode; an instance's `env` may not set them.
pub(super) const FORCED_VARS: [&str; 4] = [
    "OPENCODE_CONFIG_CONTENT",
    "OPENCODE_DISABLE_PROJECT_CONFIG",
    "OPENCODE_CONFIG_PROJECT_DISABLE",
    "OPENCODE_DISABLE_AUTOUPDATE",
];

pub(super) struct OpenCodePolicy;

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
