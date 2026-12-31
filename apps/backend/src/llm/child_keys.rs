//! Which provider key variables child processes lose, and which one an ACP adapter keeps.
//!
//! The names come from the providers ([`Provider::key_var`]) and from the `keyEnv` of
//! each instance in the providers file. [`ProviderKeys::protect`] hands them to
//! [`ChildEnv`], so agent commands, hooks, worktree scripts, indexers and evidence tests
//! never see a key. An ACP adapter gets back only its own provider's key
//! ([`ProviderKeys::adapter_keys`]); a `keyEnv` key belongs to Connor's own loop and no
//! adapter gets it.

use crate::scope::ChildEnv;

use super::{CliLaunch, InstanceDriver, Provider, ProviderInstances};

pub struct ProviderKeys;

impl ProviderKeys {
    /// Protects every provider's key variable and the `keyEnv` names of the providers
    /// file. Connor's entry points call it before they start any child; reading the
    /// providers file adds its names again (a `keyEnv` added later is covered too).
    pub fn protect() {
        let text = ProviderInstances::file_path().and_then(|p| std::fs::read_to_string(p).ok());
        ChildEnv::protect(Self::names(text.as_deref()));
    }

    /// Each provider's key variable, then the `keyEnv` names in the providers file text.
    pub fn names(file_text: Option<&str>) -> Vec<String> {
        let mut names: Vec<String> = Provider::ALL
            .iter()
            .map(|p| p.key_var().to_string())
            .collect();
        names.extend(["CURSOR_API_KEY", "GROK_BUILD_API_KEY"].map(String::from));
        names.extend(file_text.map_or_default(Self::file_key_envs));
        names
    }

    /// The `keyEnv` of every instance in the file. Read leniently: a file that fails its
    /// checks still names the variables that hold keys.
    pub fn file_key_envs(text: &str) -> Vec<String> {
        let Ok(Some(value)) = jsonc_parser::parse_to_serde_value(text, &Default::default()) else {
            return Vec::new();
        };
        let Some(instances) = value.get("instances").and_then(|v| v.as_object()) else {
            return Vec::new();
        };
        instances
            .values()
            .filter_map(|instance| instance.get("keyEnv")?.as_str())
            .map(str::to_string)
            .collect()
    }

    /// The key variables `launch`'s adapter gets from Connor's environment: Claude the
    /// Anthropic key, Codex the OpenAI key, OpenCode the key of the provider its model
    /// names (`provider/model`; without a model, those of its recent models), when that
    /// is a provider Connor knows. Never another provider's key and never a `keyEnv` key.
    pub fn adapter_keys(launch: &CliLaunch) -> Vec<&'static str> {
        let providers: Vec<Provider> = match launch.driver {
            InstanceDriver::CursorCli => return vec!["CURSOR_API_KEY", "GROK_BUILD_API_KEY"],
            InstanceDriver::ClaudeCli => vec![Provider::Anthropic],
            InstanceDriver::CodexCli => vec![Provider::OpenAi],
            InstanceDriver::OpenCodeCli => {
                let models = match &launch.model {
                    Some(model) => std::slice::from_ref(model),
                    None => launch.preferred_models.as_slice(),
                };
                models
                    .iter()
                    .filter_map(|model| Provider::parse(model.split_once('/')?.0))
                    .collect()
            }
            InstanceDriver::AnthropicApi
            | InstanceDriver::OpenAiApi
            | InstanceDriver::OpenRouterApi => Vec::new(),
        };
        let mut keys: Vec<&'static str> = providers.into_iter().map(Provider::key_var).collect();
        keys.sort_unstable();
        keys.dedup();
        keys
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn launch(driver: InstanceDriver, model: Option<&str>, recent: &[&str]) -> CliLaunch {
        CliLaunch {
            instance: "x".to_string(),
            driver,
            argv: vec!["adapter".to_string()],
            env: BTreeMap::new(),
            mode: "default".to_string(),
            model: model.map(str::to_string),
            preferred_models: recent.iter().map(ToString::to_string).collect(),
            effort: None,
        }
    }

    #[test]
    fn names_come_from_the_providers_and_the_file() {
        let file = r#"{ // a comment
            "instances": {
                "work": { "driver": "openrouter-api", "keyEnv": "OPENROUTER_WORK_KEY" },
                "bad": { "driver": "no-such-driver", "keyEnv": "STILL_A_KEY" },
                "cli": { "driver": "claude-cli" } } }"#;
        let names = ProviderKeys::names(Some(file));
        for provider in Provider::ALL {
            assert!(names.contains(&provider.key_var().to_string()), "{names:?}");
        }
        assert!(names.contains(&"OPENROUTER_WORK_KEY".to_string()));
        assert!(names.contains(&"STILL_A_KEY".to_string()), "lenient read");
        assert_eq!(names.len(), Provider::ALL.len() + 4, "{names:?}");
        assert_eq!(ProviderKeys::names(Some("not json")).len(), 5);
    }

    #[test]
    fn an_adapter_gets_only_its_own_providers_key() {
        let keys = |driver, model, recent: &[&str]| {
            ProviderKeys::adapter_keys(&launch(driver, model, recent))
        };
        assert_eq!(
            keys(InstanceDriver::ClaudeCli, None, &[]),
            ["ANTHROPIC_API_KEY"]
        );
        assert_eq!(
            keys(InstanceDriver::CodexCli, None, &[]),
            ["OPENAI_API_KEY"]
        );
        assert_eq!(
            keys(
                InstanceDriver::OpenCodeCli,
                Some("openrouter/x"),
                &["anthropic/y"]
            ),
            ["OPENROUTER_API_KEY"]
        );
        assert_eq!(
            keys(
                InstanceDriver::OpenCodeCli,
                None,
                &["anthropic/y", "opencode/free", "anthropic/z"]
            ),
            ["ANTHROPIC_API_KEY"]
        );
        assert!(keys(InstanceDriver::OpenCodeCli, Some("opencode/free"), &[]).is_empty());
        assert!(keys(InstanceDriver::OpenCodeCli, None, &[]).is_empty());
    }
}
