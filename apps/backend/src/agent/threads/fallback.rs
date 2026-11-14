//! Opt-in fallback for new threads when their provider is rate-limited.
//!
//! The setting `model.fallback` (`CONNOR_FALLBACK`, off by default) lists targets in
//! order, comma separated: an API provider (`openrouter`, its first curated model), a
//! provider and model (`openai/gpt-5`), or a CLI instance (`cli:claude-home`). A CLI
//! instance counts only when its entry in the providers file sets `"fallback": true`:
//! Connor never moves work between subscription accounts unless the user says so per
//! account (#513). A target that has no key, cannot start or is limited too is skipped.
//!
//! Only a new thread moves, and it gets a notice that says why. A running or saved thread
//! never changes its provider.
//!
//! A managed lock wins: when `~/.connor/settings.managed.jsonc` locks `model.provider`, no
//! thread moves (the lock covers its API instances too, `openrouter:work`), and a target
//! on another model than a locked `model.name` is skipped. The thread then starts on its
//! own provider and its run ends with the usual rate-limit error.

use std::path::Path;

use super::cli_state::{CLI_PROVIDER_PREFIX, CliStates};
use super::store::{ThreadStore, ThreadSummary};
use crate::agent::{AgentEvent, AgentThread};
use crate::config::{LayeredSettings, SettingLock};
use crate::llm::{
    ApiAccount, InstanceHost, ModelChoice, Provider, ProviderInstances, RateLimit, SystemHost,
};

/// The environment variable of the `model.fallback` setting.
pub const FALLBACK_ENV: &str = "CONNOR_FALLBACK";

/// Where a new thread starts instead, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackChoice {
    /// `openrouter` or `cli:<instance>`.
    pub provider: String,
    pub model: String,
    /// The thread notice: the limit that was hit and the setting that moved the thread.
    pub notice: String,
}

impl FallbackChoice {
    /// Adds the notice to the new thread (saved with it by `ThreadStore::create`).
    pub fn note(&self, thread: &mut AgentThread) {
        thread.note(&AgentEvent::Notice {
            text: self.notice.clone(),
        });
    }
}

/// What the choice depends on; tests pass their own rows, instances and host.
pub struct FallbackInput<'a> {
    /// The `model.fallback` value; `None`, empty or `off` = no fallback.
    pub setting: Option<&'a str>,
    /// The provider the new thread would start on.
    pub provider: &'a str,
    /// Thread list rows: their saved limits say which providers are limited now.
    pub rows: &'a [ThreadSummary],
    pub instances: &'a ProviderInstances,
    pub host: &'a dyn InstanceHost,
    /// `true` when an API provider has a key.
    pub has_key: &'a dyn Fn(Provider) -> bool,
    /// The managed locks (`LayeredSettings::locks`): a `model.provider` lock turns the
    /// fallback off.
    pub locks: &'a [SettingLock],
    pub now_ms: u64,
}

pub struct ModelFallback;

impl ModelFallback {
    /// The fallback for a new thread on `provider` in the repo at `root`, from the
    /// `model.fallback` setting and the managed locks of this process; `None` when the
    /// setting is off, the managed settings lock the provider, the provider is not
    /// limited, or no target can serve.
    pub fn new_thread(
        root: &Path,
        provider: &str,
        has_key: &dyn Fn(Provider) -> bool,
    ) -> Option<FallbackChoice> {
        let setting = LayeredSettings::var(FALLBACK_ENV);
        let setting = setting.as_deref();
        Self::targets(setting).first()?;
        let rows = ThreadStore::new(root)
            .summaries()
            .inspect_err(|err| tracing::warn!("fallback: cannot list threads: {err}"))
            .ok()?;
        let instances = ProviderInstances::load()
            .inspect_err(|err| tracing::warn!("fallback: {err}"))
            .unwrap_or_default();
        Self::pick(&FallbackInput {
            setting,
            provider,
            rows: &rows,
            instances: &instances,
            host: &SystemHost,
            has_key,
            locks: &LayeredSettings::locks(),
            now_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        })
    }

    /// The first usable target when `input.provider` is limited; `None` when the managed
    /// settings lock `model.provider`.
    pub fn pick(input: &FallbackInput<'_>) -> Option<FallbackChoice> {
        let limit = Self::limit_of(input.rows, input.provider, input.now_ms)?;
        if let Some(lock) = Self::lock(input.locks, "model.provider") {
            tracing::info!(
                "model.fallback skipped: `model.provider` is {}",
                lock.reason
            );
            return None;
        }
        let name_lock = Self::lock(input.locks, "model.name");
        for target in Self::targets(input.setting) {
            let (provider, model) = match Self::target(input, target) {
                Ok(found) => found,
                Err(reason) => {
                    tracing::warn!("model.fallback `{target}` skipped: {reason}");
                    continue;
                }
            };
            if provider == input.provider
                || Self::limit_of(input.rows, &provider, input.now_ms).is_some()
            {
                continue;
            }
            if let Some(lock) = name_lock.filter(|lock| lock.value != model) {
                tracing::warn!(
                    "model.fallback `{target}` skipped: `model.name` is {}",
                    lock.reason
                );
                continue;
            }
            let notice = format!(
                "Started on `{provider}` ({model}), not `{}`: {}. `model.fallback` moved this new thread; it stays on `{provider}`.",
                input.provider,
                limit.notice(input.now_ms)
            );
            return Some(FallbackChoice {
                provider,
                model,
                notice,
            });
        }
        None
    }

    fn lock<'l>(locks: &'l [SettingLock], key: &str) -> Option<&'l SettingLock> {
        locks.iter().find(|lock| lock.key == key)
    }

    /// The limit on `provider` that holds now, the one that ends last.
    pub fn limit_of<'r>(
        rows: &'r [ThreadSummary],
        provider: &str,
        now_ms: u64,
    ) -> Option<&'r RateLimit> {
        rows.iter()
            .filter(|row| row.header.provider == provider)
            .filter_map(|row| row.rate_limit.as_ref())
            .filter(|limit| limit.is_active(now_ms))
            .max_by_key(|limit| limit.reset_ms.unwrap_or(limit.at_ms))
    }

    /// The `(provider, model)` of a CLI instance that can start now (the model is the
    /// driver name), or why not.
    pub fn cli_thread(
        instances: &ProviderInstances,
        instance: &str,
        host: &dyn InstanceHost,
    ) -> Result<(String, String), String> {
        let config = instances
            .get(instance)
            .ok_or_else(|| format!("no CLI instance `{instance}` is configured"))?;
        config
            .launch(host)
            .map_err(|reason| format!("CLI instance `{instance}` is unavailable: {reason}"))?;
        Ok((
            format!("{CLI_PROVIDER_PREFIX}{instance}"),
            config.config.driver.as_str().to_string(),
        ))
    }

    fn targets(setting: Option<&str>) -> Vec<&str> {
        let setting = setting.map(str::trim).unwrap_or_default();
        if setting.eq_ignore_ascii_case("off") {
            return Vec::new();
        }
        setting
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect()
    }

    fn target(input: &FallbackInput<'_>, raw: &str) -> Result<(String, String), String> {
        if let Some(instance) = CliStates::instance_of(raw) {
            let allowed = input
                .instances
                .get(instance)
                .is_some_and(|i| i.config.fallback);
            if !allowed {
                return Err(format!(
                    "set \"fallback\": true on instance `{instance}` in the providers file to allow it"
                ));
            }
            return Self::cli_thread(input.instances, instance, input.host);
        }
        let choice = match Provider::parse(raw) {
            Some(provider) => ModelChoice::on(
                ApiAccount::of(provider),
                provider
                    .curated_models()
                    .first()
                    .map(|m| (*m).to_string())
                    .unwrap_or_default(),
            ),
            None if raw
                .split_once('/')
                .is_some_and(|(head, _)| Provider::parse(head).is_some()) =>
            {
                ModelChoice::parse(raw, &ApiAccount::of(Provider::Anthropic))
                    .map_err(|err| err.to_string())?
            }
            None => {
                return Err("write a provider, provider/model or cli:<instance>".to_string());
            }
        };
        if !(input.has_key)(choice.provider) {
            return Err(format!("`{}` has no API key", choice.provider.as_str()));
        }
        Ok((choice.provider.as_str().to_string(), choice.model))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::agent::{ThreadHeader, ThreadOrigin, ThreadRunStatus};

    const NOW: u64 = 1_794_319_200_000;

    struct Host;

    impl InstanceHost for Host {
        fn find(&self, program: &str) -> Option<PathBuf> {
            Some(PathBuf::from("/bin").join(program))
        }
        fn home(&self) -> Option<PathBuf> {
            Some(PathBuf::from("/home/u"))
        }
        fn exists(&self, _: &Path) -> bool {
            true
        }
        fn create_dir(&self, _: &Path) -> Result<(), String> {
            Ok(())
        }
        fn read(&self, _: &Path) -> Option<String> {
            None
        }
        fn var(&self, _: &str) -> Option<String> {
            None
        }
        fn opencode_saved_approvals(&self, _: &Path) -> Result<u64, String> {
            Ok(0)
        }
        fn adapter_version(&self, _: &Path) -> Result<String, String> {
            Ok("9.0.0".into())
        }
    }

    fn row(provider: &str, limit: Option<RateLimit>) -> ThreadSummary {
        ThreadSummary {
            header: ThreadHeader {
                id: provider.replace(':', "-"),
                goal: "g".into(),
                title: None,
                provider: provider.into(),
                model: "m".into(),
                effort: None,
                created_ms: 1,
                origin: ThreadOrigin::Root,
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            },
            preview: None,
            last_reply: None,
            last_ms: 1,
            scope: None,
            status: ThreadRunStatus::Error,
            usage: Default::default(),
            cost: Default::default(),
            rate_limit: limit,
            stalled_secs: None,
            interrupted_wait: false,
            scheduled: None,
        }
    }

    fn limit(reset_ms: Option<u64>) -> Option<RateLimit> {
        Some(RateLimit {
            status: Some(429),
            reset_ms,
            at_ms: NOW - 1000,
            message: "slow down".into(),
        })
    }

    fn pick(setting: &str, rows: &[ThreadSummary], instances: &str) -> Option<FallbackChoice> {
        pick_on("anthropic", setting, rows, instances, &[])
    }

    fn pick_on(
        provider: &str,
        setting: &str,
        rows: &[ThreadSummary],
        instances: &str,
        locks: &[SettingLock],
    ) -> Option<FallbackChoice> {
        let instances = ProviderInstances::parse(instances).unwrap();
        let has_key = |p: Provider| p != Provider::OpenAi;
        ModelFallback::pick(&FallbackInput {
            setting: Some(setting),
            provider,
            rows,
            instances: &instances,
            host: &Host,
            has_key: &has_key,
            locks,
            now_ms: NOW,
        })
    }

    const CLI: &str = r#"{ "instances": {
        "sub": { "driver": "claude-cli", "env": { "CLAUDE_CONFIG_DIR": "~/.claude-sub" } },
        "api": { "driver": "codex-cli", "fallback": true }
    } }"#;

    #[test]
    fn a_new_thread_moves_only_when_its_provider_is_limited_and_a_target_is_set() {
        let limited = [row("anthropic", limit(Some(NOW + 120_000)))];
        let choice = pick("openrouter", &limited, CLI).unwrap();
        assert_eq!(choice.provider, "openrouter");
        assert_eq!(choice.model, Provider::OpenRouter.curated_models()[0]);
        assert!(
            choice.notice.contains("not `anthropic`")
                && choice
                    .notice
                    .contains("resets at 2026-11-10 14:02 UTC (in 2 min)"),
            "{}",
            choice.notice
        );
        // The setting off, or no limit (or one that has reset): no move.
        assert_eq!(pick("off", &limited, CLI), None);
        assert_eq!(pick("", &limited, CLI), None);
        assert_eq!(pick("openrouter", &[row("anthropic", None)], CLI), None);
        let reset = [row("anthropic", limit(Some(NOW - 1)))];
        assert_eq!(pick("openrouter", &reset, CLI), None);
    }

    #[test]
    fn targets_without_a_key_or_limited_too_are_skipped_in_order() {
        let rows = [
            row("anthropic", limit(Some(NOW + 60_000))),
            row("openrouter", limit(None)),
        ];
        // `openai` has no key, `openrouter` is limited (no reset given, hit just now).
        let choice = pick("openai/gpt-5, openrouter, anthropic/x, cli:api", &rows, CLI).unwrap();
        assert_eq!(choice.provider, "cli:api");
        assert_eq!(choice.model, "codex-cli");
        assert_eq!(pick("bogus, openai/gpt-5", &rows, CLI), None);
        assert_eq!(
            pick("openrouter/meta-llama/llama-4", &[rows[0].clone()], CLI)
                .unwrap()
                .model,
            "meta-llama/llama-4"
        );
    }

    #[test]
    fn a_cli_instance_is_a_fallback_only_when_its_entry_allows_it() {
        let rows = [row("anthropic", limit(Some(NOW + 60_000)))];
        assert_eq!(pick("cli:sub", &rows, CLI), None);
        assert_eq!(pick("cli:missing", &rows, CLI), None);
        assert_eq!(pick("cli:api", &rows, CLI).unwrap().provider, "cli:api");
    }

    /// The locks of a temp home whose managed file is `text`.
    fn managed(text: &str) -> Vec<SettingLock> {
        let home = crate::scope::TestRepo::new("fallback-home");
        let repo = crate::scope::TestRepo::new("fallback-repo");
        let path = home.join(crate::config::MANAGED_FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        LayeredSettings::load(Some(&home), &repo)
            .unwrap()
            .managed_locks()
    }

    #[test]
    fn a_managed_provider_lock_keeps_a_limited_thread_on_its_provider() {
        let limited = [row("anthropic", limit(Some(NOW + 120_000)))];
        let locks = managed(r#"{ "model": { "provider": "anthropic" } }"#);
        assert!(pick("openrouter, cli:api", &limited, CLI).is_some());
        assert_eq!(
            pick_on("anthropic", "openrouter, cli:api", &limited, CLI, &locks),
            None
        );
        // The thread keeps its limit, so its run ends with the rate-limit error.
        let held = ModelFallback::limit_of(&limited, "anthropic", NOW).unwrap();
        assert!(
            held.notice(NOW).contains("resets at"),
            "{}",
            held.notice(NOW)
        );
        // A lock on `openrouter` holds for its API instances too.
        let instance = [row("openrouter:work", limit(Some(NOW + 60_000)))];
        let locks = managed(r#"{ "model": { "provider": "openrouter" } }"#);
        let on_instance = |locks: &[SettingLock]| {
            pick_on(
                "openrouter:work",
                "anthropic, cli:api",
                &instance,
                CLI,
                locks,
            )
        };
        assert!(on_instance(&[]).is_some());
        assert_eq!(on_instance(&locks), None);
        // A `model.name` lock skips only the targets on another model.
        let locks = managed(r#"{ "model": { "name": "codex-cli" } }"#);
        let choice = pick_on("anthropic", "openrouter, cli:api", &limited, CLI, &locks);
        assert_eq!(choice.unwrap().provider, "cli:api");
    }

    #[test]
    fn the_notice_is_saved_with_the_new_thread() {
        let dir = crate::scope::TestRepo::new("fallback-test");
        let store = ThreadStore::new(&dir);
        let choice = FallbackChoice {
            provider: "openrouter".into(),
            model: "m".into(),
            notice: "Started on `openrouter`".into(),
        };
        let header = row("openrouter", None).header;
        let mut thread = AgentThread::new(header.id.clone(), ".".into(), "g".into());
        choice.note(&mut thread);
        store.create(&header, &thread).unwrap();
        let (_, loaded, _) = store.load(&header.id).unwrap();
        assert_eq!(loaded.notices.len(), 1);
        assert!(matches!(
            &loaded.notices[0].event,
            AgentEvent::Notice { text } if text == "Started on `openrouter`"
        ));
    }
}
