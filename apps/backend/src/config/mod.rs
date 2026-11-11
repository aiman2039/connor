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
pub struct ToggleDef {
    pub id: String,
    pub label: String,
    pub desc: String,
    pub prompt: String,
    pub default_on: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct HarnessConfig {
    #[serde(default = "ConfigHelpers::default_rule_ids")]
    pub rules: Vec<String>,
    #[serde(default = "ConfigHelpers::default_skill_ids")]
    pub skills: Vec<String>,
    #[serde(default = "ConfigHelpers::default_hook_ids")]
    pub hooks: Vec<String>,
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
            rules: ConfigHelpers::default_rule_ids(),
            skills: ConfigHelpers::default_skill_ids(),
            hooks: ConfigHelpers::default_hook_ids(),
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
    pub fn rules() -> Vec<ToggleDef> {
        vec![
            ToggleDef {
                id: "one-by-one".to_string(),
                label: "One-by-one / bisect review".to_string(),
                desc: "Presents items one at a time in a staged queue until you submit all.".to_string(),
                prompt: "Break decisions and plans into discrete items for one-by-one review. Never dump bulk lists without structured items.".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "brief".to_string(),
                label: "Brief & concise first".to_string(),
                desc: "One-liner first. Paragraph/spec only on expand.".to_string(),
                prompt: "Respond brief-first: one-liner, then paragraph, then spec only on demand. Never dump a long plan.".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "reuse".to_string(),
                label: "Check existing packages first".to_string(),
                desc: "Adds a reuse-check node before building anything new.".to_string(),
                prompt: "Before building, check for a well-established existing package/library and prefer it over building from scratch.".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "no-deps".to_string(),
                label: "No new deps without asking".to_string(),
                desc: "Flags dependency decisions for approval.".to_string(),
                prompt: "Do not add a new dependency without flagging it for human approval.".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "small-steps".to_string(),
                label: "Smallest verifiable step".to_string(),
                desc: "Each node must be independently checkable.".to_string(),
                prompt: "Break work into the smallest independently verifiable steps.".to_string(),
                default_on: false,
            },
        ]
    }

    #[must_use]
    pub fn skills() -> Vec<ToggleDef> {
        vec![
            ToggleDef {
                id: "archify".to_string(),
                label: "archify / evidence graph".to_string(),
                desc: "Keep the folder graph as truth; inferred edges must cite file:line.".to_string(),
                prompt: "SKILL archify: express the plan and architecture as a folder-scoped graph; every inferred edge must cite file:line evidence.".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "pkg-search".to_string(),
                label: "package-search".to_string(),
                desc: "Search npm/crates/PyPI before writing code.".to_string(),
                prompt: "SKILL package-search: search package registries before implementing anything from scratch.".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "security".to_string(),
                label: "security-audit".to_string(),
                desc: "Adds a risk review node.".to_string(),
                prompt: "SKILL security-audit: include a risk/threat review node ranked by severity.".to_string(),
                default_on: false,
            },
        ]
    }

    #[must_use]
    pub fn hooks() -> Vec<ToggleDef> {
        vec![
            ToggleDef {
                id: "write-scope".to_string(),
                label: "write-scope: gate out-of-scope writes".to_string(),
                desc: "Free reads anywhere; writes outside the scoped folder pause for approval.".to_string(),
                prompt: "HOOK write-scope: you may read any file in the repo, but writes outside the active scope folder require explicit user approval.".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "pre-install".to_string(),
                label: "pre-install: require reuse check".to_string(),
                desc: "Blocks install until the reuse node is approved.".to_string(),
                prompt: "HOOK pre-install: no package install until a reuse-check node exists and is approved.".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "post-gen".to_string(),
                label: "post-generation: enforce depth <= 2".to_string(),
                desc: "Server validates output depth (one-liner/paragraph/spec).".to_string(),
                prompt: "HOOK post-generation: output depth must not exceed spec level (one-liner/paragraph/spec).".to_string(),
                default_on: true,
            },
            ToggleDef {
                id: "on-comment".to_string(),
                label: "on-comment: mark downstream stale".to_string(),
                desc: "Commenting flags downstream nodes for review.".to_string(),
                prompt: "HOOK on-comment: when a node is revised from a comment, flag its downstream nodes as stale.".to_string(),
                default_on: true,
            },
        ]
    }

    #[must_use]
    pub fn default_rule_ids() -> Vec<String> {
        Self::rules()
            .into_iter()
            .filter(|item| item.default_on)
            .map(|item| item.id)
            .collect()
    }

    #[must_use]
    pub fn default_skill_ids() -> Vec<String> {
        Self::skills()
            .into_iter()
            .filter(|item| item.default_on)
            .map(|item| item.id)
            .collect()
    }

    #[must_use]
    pub fn default_hook_ids() -> Vec<ToggleDefId> {
        Self::hooks()
            .into_iter()
            .filter(|item| item.default_on)
            .map(|item| item.id)
            .collect()
    }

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
            config,
            goal,
            scope_folder,
            agents_chain,
        } = *input;

        let mut parts = vec![
            "You are inside Connor, a brief-first scoped agent harness. Return structured JSON matching the requested schema. Keep every field brief and verifiable.".to_string(),
            format!("ACTIVE SCOPE FOLDER: {scope_folder} (free reads across repo; writes outside '{scope_folder}' require user approval)"),
        ];

        for rule in Self::rules() {
            if config.rules.contains(&rule.id) {
                parts.push(format!("RULE: {}", rule.prompt));
            }
        }
        for skill in Self::skills() {
            if config.skills.contains(&skill.id) {
                parts.push(skill.prompt);
            }
        }
        for hook in Self::hooks() {
            if config.hooks.contains(&hook.id) {
                parts.push(hook.prompt);
            }
        }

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

type ToggleDefId = String;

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
