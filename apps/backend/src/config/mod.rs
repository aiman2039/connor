use serde::{Deserialize, Serialize};

mod env;
mod layers;
mod notify;
pub use env::EnvFlag;
pub use layers::{
    IgnoredSetting, LOCAL_FILE, LayeredSettings, MANAGED_FILE, MCP_PASS_KEYS, McpPassKeys,
    ResolvedSetting, SETTING_KEYS, SHARED_FILE, SettingKey, SettingLock, SettingOrigin,
    SettingsLayer, USER_FILE,
};
pub use notify::NotifySettings;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct HarnessConfig {
    #[serde(default = "ConfigHelpers::default_source")]
    pub source: String,
    /// The model for this request; absent means the server's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub model: Option<ModelOverride>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ModelOverride {
    pub provider: String,
    pub model: String,
}

impl Default for HarnessConfig {
    fn default() -> Self {
        Self {
            source: ConfigHelpers::default_source(),
            model: None,
        }
    }
}

pub struct CompilePromptInput<'a> {
    pub config: &'a HarnessConfig,
    pub goal: &'a str,
    pub scope_folder: &'a str,
    pub agents_chain: &'a [(String, String)],
}

pub struct ConfigHelpers;

impl ConfigHelpers {
    #[must_use]
    pub fn default_source() -> String {
        "model".to_string()
    }

    /// True when a flow should call the configured model (`mock` stays deterministic).
    #[must_use]
    pub fn uses_model(source: &str) -> bool {
        source == "model"
    }

    /// Rebuilds the system prompt on every turn. Never stored in conversation history.
    #[must_use]
    pub fn compile_system_prompt(input: &CompilePromptInput<'_>) -> String {
        let CompilePromptInput {
            config: _,
            goal,
            scope_folder,
            agents_chain,
        } = *input;

        let mut parts = vec![
            "You are inside Connor, a brief-first scoped agent harness. Return structured JSON matching the requested schema. Keep every field brief and verifiable.".to_string(),
            format!("ACTIVE SCOPE FOLDER: {scope_folder} (free reads across repo; writes outside '{scope_folder}' require user approval)"),
        ];

        if !agents_chain.is_empty() {
            parts.push("--- INJECTED AGENTS.MD CHAIN (ROOT TO SCOPE) ---".to_string());
            for (path, content) in agents_chain {
                parts.push(format!("## AGENTS.md [{path}]\n{}", content.trim()));
            }
            parts.push("--- END AGENTS.MD CHAIN ---".to_string());
        }

        if !goal.trim().is_empty() {
            parts.push(format!("GOAL: {}", goal.trim()));
        }

        parts.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_carries_the_whole_agents_chain_in_order() {
        let chain = [
            ("AGENTS.md".to_string(), "Root rule.".to_string()),
            ("a/AGENTS.md".to_string(), "Scope rule.".to_string()),
        ];
        let prompt = ConfigHelpers::compile_system_prompt(&CompilePromptInput {
            config: &HarnessConfig::default(),
            goal: "g",
            scope_folder: "a",
            agents_chain: &chain,
        });
        let root = prompt.find("Root rule.").unwrap();
        let scope = prompt.find("Scope rule.").unwrap();
        assert!(root < scope, "{prompt}");
        assert!(prompt.contains("## AGENTS.md [a/AGENTS.md]"), "{prompt}");
    }
}
