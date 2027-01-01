//! Named provider instances: several accounts per provider.
//!
//! A CLI instance runs a vendor's own agent CLI through an ACP adapter. Each one is one
//! account: its own config folder (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, or `XDG_DATA_HOME` for
//! OpenCode, whose policy `opencode.rs` forces) and environment.
//! The user installs the CLI and signs in with the vendor's own flow; Connor only finds
//! the CLI (`which`), never bundles it, never signs in, and never reads or copies
//! credentials. The Claude and Codex adapters are Connor's pinned copies when there is
//! one (bundled beside connor, or fetched into `~/.connor/tools`), else the ones on `PATH`.
//! An adapter older than the supported version, or one whose `--version` cannot be read,
//! makes the instance unavailable (`adapter_version.rs`).
//!
//! An API instance (`anthropic-api`, `openai-api`, `openrouter-api`) is one more account of
//! an API provider, run by Connor's own loop. Threads name it `<provider>:<id>`
//! (`openrouter:work`). Its key comes from the environment variable that `keyEnv` names, or
//! from `/login <provider>:<id>` (memory only); the file never holds a key. An instance
//! never falls back to another instance or to the provider's own key.
//!
//! The file is `~/.connor/providers.jsonc` (`CONNOR_PROVIDERS` names another file):
//!
//! ```jsonc
//! {
//!   "instances": {
//!     "claude-work": {
//!       "driver": "claude-cli",
//!       "displayName": "Claude (CLI), work",
//!       "env": { "CLAUDE_CONFIG_DIR": "~/.claude-work" }
//!     },
//!     "codex-home": { "driver": "codex-cli", "env": { "CODEX_HOME": "~/.codex-home" } },
//!     "opencode": { "driver": "opencode-cli" },
//!     "work": { "driver": "openrouter-api", "keyEnv": "OPENROUTER_WORK_KEY" }
//!   }
//! }
//! ```
//!
//! API providers (env keys and `/login`) stay the implicit default instances.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::adapter_version::{AdapterVersions, VERSION_TIMEOUT, VERSIONS};
use super::opencode::{FORCED_VARS, OpenCodeApprovals, OpenCodePolicy, RecentModels};
use super::{LlmError, Provider};
use crate::scip::{CLAUDE_AGENT_ACP_BUN, CODEX_ACP_BUN, PinnedFetch, ScipTools};

/// Names another instances file.
pub const PROVIDERS_FILE_ENV: &str = "CONNOR_PROVIDERS";
const PROVIDERS_FILE: &str = ".connor/providers.jsonc";
/// Connor's folder under `HOME`.
const CONNOR_DIR: &str = ".connor";
/// The instances Connor adds when their programs are installed: id, driver, display name
/// and the programs of which one must be on `PATH`.
const DETECTED: [(&str, InstanceDriver, &str, &[&str]); 4] = [
    (
        "claude",
        InstanceDriver::ClaudeCli,
        "Claude (CLI)",
        &["claude"],
    ),
    (
        "cursor",
        InstanceDriver::CursorCli,
        "Cursor (CLI)",
        &["cursor-agent"],
    ),
    (
        "codex",
        InstanceDriver::CodexCli,
        "Codex (CLI)",
        &["codex", "codex-acp"],
    ),
    (
        "opencode",
        InstanceDriver::OpenCodeCli,
        "OpenCode",
        &["opencode"],
    ),
];
const MAX_ID_LEN: usize = 40;
const MAX_KEY_ENV_LEN: usize = 64;

/// How an instance runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstanceDriver {
    /// The user's `claude` CLI through the `claude-agent-acp` adapter.
    ClaudeCli,
    /// The user's Codex login through the `codex-acp` adapter.
    CodexCli,
    /// Cursor Agent with its native ACP server.
    CursorCli,
    /// OpenCode's own ACP server (`opencode acp`), under a policy Connor injects.
    #[serde(rename = "opencode-cli")]
    OpenCodeCli,
    /// One more Anthropic API account, run by Connor's own loop.
    AnthropicApi,
    /// One more OpenAI API account.
    #[serde(rename = "openai-api")]
    OpenAiApi,
    /// One more OpenRouter API account.
    #[serde(rename = "openrouter-api")]
    OpenRouterApi,
}

impl InstanceDriver {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCli => "claude-cli",
            Self::CodexCli => "codex-cli",
            Self::CursorCli => "cursor-cli",
            Self::OpenCodeCli => "opencode-cli",
            Self::AnthropicApi => "anthropic-api",
            Self::OpenAiApi => "openai-api",
            Self::OpenRouterApi => "openrouter-api",
        }
    }

    /// The API provider of an API driver; `None` for a CLI driver.
    pub fn api_provider(self) -> Option<Provider> {
        match self {
            Self::ClaudeCli | Self::CodexCli | Self::CursorCli | Self::OpenCodeCli => None,
            Self::AnthropicApi => Some(Provider::Anthropic),
            Self::OpenAiApi => Some(Provider::OpenAi),
            Self::OpenRouterApi => Some(Provider::OpenRouter),
        }
    }

    /// The variable that selects the account's config folder (empty for an API driver).
    pub fn config_var(self) -> &'static str {
        match self {
            Self::ClaudeCli => "CLAUDE_CONFIG_DIR",
            Self::CodexCli => "CODEX_HOME",
            Self::CursorCli => "CURSOR_CONFIG_DIR",
            // OpenCode keeps its credentials, sessions and saved approvals here.
            Self::OpenCodeCli => "XDG_DATA_HOME",
            Self::AnthropicApi | Self::OpenAiApi | Self::OpenRouterApi => "",
        }
    }

    /// The CLI's own default config folder, under `HOME` (OpenCode: the XDG data folder,
    /// where its logins are; Connor runs it there only while it has no saved approvals).
    fn default_config_dir(self) -> &'static str {
        match self {
            Self::ClaudeCli => "~/.claude",
            Self::CodexCli => "~/.codex",
            Self::CursorCli => "~/.cursor",
            Self::OpenCodeCli => "~/.local/share",
            Self::AnthropicApi | Self::OpenAiApi | Self::OpenRouterApi => "",
        }
    }

    /// Connor's pinned adapter, which runs the user's own CLI.
    pub fn pinned_adapter(self) -> Option<&'static dyn PinnedFetch> {
        match self {
            Self::ClaudeCli => Some(&CLAUDE_AGENT_ACP_BUN),
            Self::CodexCli => Some(&CODEX_ACP_BUN),
            Self::CursorCli
            | Self::OpenCodeCli
            | Self::AnthropicApi
            | Self::OpenAiApi
            | Self::OpenRouterApi => None,
        }
    }

    /// Adapter programs looked up on `PATH`, first found wins.
    fn adapters(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeCli => &["claude-agent-acp", "claude-code-acp"],
            Self::CodexCli => &["codex-acp"],
            Self::CursorCli => &["cursor-agent"],
            Self::OpenCodeCli => &["opencode"],
            Self::AnthropicApi | Self::OpenAiApi | Self::OpenRouterApi => &[],
        }
    }

    /// Arguments after the default adapter program.
    fn adapter_args(self) -> &'static [&'static str] {
        match self {
            Self::CursorCli => &["acp"],
            Self::OpenCodeCli => &["acp"],
            _ => &[],
        }
    }

    /// The approval mode pinned for each session: every write and command asks.
    fn default_mode(self) -> &'static str {
        match self {
            Self::ClaudeCli => "default",
            Self::CodexCli => "read-only",
            Self::CursorCli => "agent",
            // An agent, not a policy: the injected policy makes every tool ask.
            Self::OpenCodeCli => "build",
            Self::AnthropicApi | Self::OpenAiApi | Self::OpenRouterApi => "",
        }
    }
}

/// One configured instance, as written in the file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstanceConfig {
    pub driver: InstanceDriver,
    #[serde(default)]
    pub display_name: Option<String>,
    /// Extra environment for the adapter. Never credentials.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The adapter argv; default: the first adapter of the driver found on `PATH`.
    #[serde(default)]
    pub command: Option<Vec<String>>,
    /// The ACP session mode to pin; default: the driver's mode that asks for every write
    /// and command.
    #[serde(default)]
    pub mode: Option<String>,
    /// The agent's model, set through the session's model selector (`opencode-cli`:
    /// `provider/model`, as `opencode models` lists them); default: the CLI's own choice.
    #[serde(default)]
    pub model: Option<String>,
    /// `model.fallback` may start new threads on this instance when the default provider
    /// is rate-limited. Off unless set here: a subscription account is never a fallback
    /// on its own (see #513: no pooling of accounts to get round their limits).
    #[serde(default)]
    pub fallback: bool,
    /// API drivers: the name of the environment variable that holds this account's key.
    /// Never the key itself. Without it, only a `/login` key serves the instance.
    #[serde(default)]
    pub key_env: Option<String>,
    /// API drivers: this account's base URL (http or https, no credentials). It replaces
    /// the provider's `*_BASE_URL` variable for this instance only.
    #[serde(default)]
    pub base_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstancesFile {
    #[serde(default)]
    instances: BTreeMap<String, InstanceConfig>,
}

/// A configured instance with its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderInstance {
    pub id: String,
    pub config: InstanceConfig,
}

/// How to start an instance's adapter. Built only when the instance is available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliLaunch {
    pub instance: String,
    pub driver: InstanceDriver,
    /// The adapter argv, `argv[0]` resolved to a path. No shell.
    pub argv: Vec<String>,
    /// Added to Connor's environment (`~` expanded). `HOME` is never changed.
    pub env: BTreeMap<String, String>,
    /// The ACP session mode every session must run in.
    pub mode: String,
    /// The model to select in each session; `None` keeps the agent's own.
    pub model: Option<String>,
    /// Without `model`: the first of these the session offers is selected (OpenCode's
    /// recent models); none offered keeps the agent's own.
    pub preferred_models: Vec<String>,
    /// The effort level to select in each session; `None` keeps the agent's own.
    pub effort: Option<String>,
}

impl CliLaunch {
    /// Adds Cursor's `--trust`, an option of the agent: it stands before the `acp` word, so a
    /// wrapper (`env X=1 cursor-agent acp`) does not get it. Without that word it is last.
    pub(crate) fn trust_cursor(&mut self) {
        let at = self
            .argv
            .iter()
            .rposition(|word| word == "acp")
            .filter(|at| *at > 0)
            .unwrap_or(self.argv.len());
        self.argv.insert(at, "--trust".to_string());
    }
}

/// An API instance from the file: one more account of `provider`. Holds the name of the
/// key's variable, never the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiInstance {
    pub id: String,
    pub provider: Provider,
    pub display_name: String,
    pub key_env: Option<String>,
    /// The instance's `baseUrl`, trailing `/` removed.
    pub base_url: Option<String>,
}

impl ApiInstance {
    /// `openrouter:work`: the thread `provider` of this instance.
    pub fn label(&self) -> String {
        format!("{}:{}", self.provider.as_str(), self.id)
    }
}

/// Whether an instance can start now, and why not (`connor providers`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceStatus {
    pub id: String,
    pub driver: InstanceDriver,
    pub display_name: String,
    pub available: bool,
    /// Why the instance is unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The adapter that would run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    /// The account's config folder.
    pub config_dir: String,
}

/// Looks up programs and folders; tests replace it.
pub trait InstanceHost {
    /// The path of `program` on `PATH`, or the program when it is a path that exists.
    fn find(&self, program: &str) -> Option<PathBuf>;
    fn home(&self) -> Option<PathBuf>;
    fn exists(&self, path: &Path) -> bool;
    /// Creates a folder of Connor's own (under `~/.connor`).
    fn create_dir(&self, path: &Path) -> Result<(), String>;
    /// A small text file, or `None`.
    fn read(&self, path: &Path) -> Option<String>;
    /// A variable of Connor's environment.
    fn var(&self, name: &str) -> Option<String>;
    /// Approvals saved as "Always allow" in the OpenCode data folder `data_home`.
    fn opencode_saved_approvals(&self, data_home: &Path) -> Result<u64, String>;
    /// What `adapter --version` prints, or why it could not run. Never starts a session.
    fn adapter_version(&self, adapter: &Path) -> Result<String, String>;
    /// Connor's pinned adapter of `driver` when it is there (bundled or fetched). Never
    /// fetches.
    fn pinned_adapter(&self, _driver: InstanceDriver) -> Option<PathBuf> {
        None
    }
}

/// The real host: `which`, `HOME` and the file system.
pub struct SystemHost;

impl InstanceHost for SystemHost {
    fn find(&self, program: &str) -> Option<PathBuf> {
        which::which(program).ok()
    }

    fn home(&self) -> Option<PathBuf> {
        crate::scope::UserHome::dir()
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn create_dir(&self, path: &Path) -> Result<(), String> {
        std::fs::create_dir_all(path).map_err(|err| err.to_string())
    }

    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn opencode_saved_approvals(&self, data_home: &Path) -> Result<u64, String> {
        OpenCodeApprovals::count(data_home)
    }

    fn adapter_version(&self, adapter: &Path) -> Result<String, String> {
        VERSIONS.read(adapter, VERSION_TIMEOUT)
    }

    fn pinned_adapter(&self, driver: InstanceDriver) -> Option<PathBuf> {
        ScipTools::present(driver.pinned_adapter()?)
    }
}

/// The configured instances, checked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderInstances {
    instances: Vec<ProviderInstance>,
}

impl ProviderInstances {
    /// Reads the instances file; a missing file is no instances.
    /// With the default file (no `CONNOR_PROVIDERS`), an installed `opencode` is added as
    /// instance `opencode` unless the file has an `opencode-cli` instance
    /// ([`Self::with_detected`]).
    pub fn load() -> Result<Self, LlmError> {
        let named = std::env::var_os(PROVIDERS_FILE_ENV).is_some_and(|v| !v.is_empty());
        let Some(path) = Self::file_path() else {
            return Ok(Self::default());
        };
        let loaded = match std::fs::read_to_string(&path) {
            Ok(text) => {
                // Its `keyEnv` keys never reach a child process (#732).
                crate::scope::ChildEnv::protect(super::ProviderKeys::names(Some(&text)));
                Self::parse(&text).map_err(|err| LlmError::Config {
                    reason: format!("{}: {err}", path.display()),
                })?
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                return Err(LlmError::Config {
                    reason: format!("cannot read {}: {err}", path.display()),
                });
            }
        };
        // A file named with `CONNOR_PROVIDERS` is the whole list.
        Ok(if named {
            loaded
        } else {
            loaded.with_detected(&SystemHost)
        })
    }

    /// Adds `claude`, `codex` and `opencode` (each driver's defaults: the CLI's own login
    /// folder for Claude and Codex, Connor's folder for OpenCode) when one of their programs
    /// is on `PATH` and the file configures no instance of that driver and none with that id.
    /// A missing adapter then makes the instance unavailable with the command that fetches it.
    /// Finds the programs only: runs nothing.
    pub fn with_detected(mut self, host: &dyn InstanceHost) -> Self {
        for (id, driver, name, programs) in DETECTED {
            let configured = self
                .instances
                .iter()
                .any(|i| i.config.driver == driver || i.id == id);
            if configured || !programs.iter().any(|p| host.find(p).is_some()) {
                continue;
            }
            self.instances.push(ProviderInstance {
                id: id.to_string(),
                config: InstanceConfig {
                    driver,
                    display_name: Some(name.to_string()),
                    env: BTreeMap::new(),
                    command: None,
                    mode: None,
                    model: None,
                    fallback: false,
                    key_env: None,
                    base_url: None,
                },
            });
        }
        self
    }

    /// `CONNOR_PROVIDERS`, else `~/.connor/providers.jsonc`.
    pub fn file_path() -> Option<PathBuf> {
        match std::env::var_os(PROVIDERS_FILE_ENV).filter(|v| !v.is_empty()) {
            Some(path) => Some(PathBuf::from(path)),
            None => crate::scope::UserHome::dir().map(|home| home.join(PROVIDERS_FILE)),
        }
    }

    /// Parses and checks the JSONC text.
    pub fn parse(text: &str) -> Result<Self, LlmError> {
        let config = |reason: String| LlmError::Config { reason };
        let value = jsonc_parser::parse_to_serde_value(text, &Default::default())
            .map_err(|err| config(err.to_string()))?
            .unwrap_or_else(|| serde_json::json!({}));
        let file: InstancesFile =
            serde_json::from_value(value).map_err(|err| config(err.to_string()))?;
        let instances = file
            .instances
            .into_iter()
            .map(|(id, config)| ProviderInstance { id, config })
            .collect();
        let parsed = Self { instances };
        parsed.validate()?;
        Ok(parsed)
    }

    pub fn list(&self) -> &[ProviderInstance] {
        &self.instances
    }

    pub fn get(&self, id: &str) -> Option<&ProviderInstance> {
        self.instances.iter().find(|i| i.id == id)
    }

    pub fn statuses(&self, host: &dyn InstanceHost) -> Vec<InstanceStatus> {
        self.instances
            .iter()
            .filter(|instance| instance.config.driver.api_provider().is_none())
            .map(|instance| instance.status(host))
            .collect()
    }

    /// `connor config show --origin`: each API instance's base URL and where it comes from
    /// (`file`: its `baseUrl` in the providers file; else the provider's variable or default).
    pub fn base_url_report(&self, file: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
        let mut out = String::new();
        for api in self.api_instances() {
            let var = api.provider.base_var();
            let (value, origin) = match (&api.base_url, env(var).filter(|v| !v.trim().is_empty())) {
                (Some(url), _) => (url.clone(), format!("baseUrl in {file}")),
                (None, Some(url)) => (url, format!("env {var}")),
                (None, None) => ("(provider default)".to_string(), "built-in".to_string()),
            };
            out.push_str(&format!("{} baseUrl = {value}  [{origin}]\n", api.label()));
        }
        out
    }

    /// The API instances, in id order.
    pub fn api_instances(&self) -> Vec<ApiInstance> {
        self.instances
            .iter()
            .filter_map(ProviderInstance::api)
            .collect()
    }

    /// The API instance `id` of `provider` (`openrouter:work`). Fails with the reason when
    /// there is none or it has another driver.
    pub fn api_instance(&self, provider: Provider, id: &str) -> Result<ApiInstance, LlmError> {
        let config = |reason: String| LlmError::Config { reason };
        let instance = self.get(id).ok_or_else(|| {
            config(format!(
                "no API instance `{id}` in the providers file; `connor providers` lists them"
            ))
        })?;
        let api = instance.api().ok_or_else(|| {
            config(format!(
                "instance `{id}` is a {} instance: use `cli:{id}`",
                instance.config.driver.as_str()
            ))
        })?;
        if api.provider != provider {
            return Err(config(format!(
                "instance `{id}` is a {} instance: use `{}`",
                instance.config.driver.as_str(),
                api.label()
            )));
        }
        Ok(api)
    }

    fn validate(&self) -> Result<(), LlmError> {
        let mut dirs: BTreeMap<(InstanceDriver, String), &str> = BTreeMap::new();
        for instance in &self.instances {
            instance.validate()?;
            let driver = instance.config.driver;
            if driver.api_provider().is_some() {
                continue;
            }
            let dir = instance.config_dir_text();
            if let Some(other) = dirs.insert((driver, dir.clone()), &instance.id) {
                return Err(LlmError::Config {
                    reason: format!(
                        "instances `{other}` and `{}` share {} `{dir}`: use one folder per account",
                        instance.id,
                        driver.config_var()
                    ),
                });
            }
        }
        Ok(())
    }
}

impl ProviderInstance {
    pub fn display_name(&self) -> String {
        self.config
            .display_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| self.id.clone())
    }

    /// The API instance, when this is one.
    pub fn api(&self) -> Option<ApiInstance> {
        let provider = self.config.driver.api_provider()?;
        Some(ApiInstance {
            id: self.id.clone(),
            provider,
            display_name: self.display_name(),
            key_env: self.config.key_env.clone(),
            base_url: self
                .config
                .base_url
                .as_deref()
                .map(|u| u.trim().trim_end_matches('/').to_string()),
        })
    }

    /// The adapter argv and environment, or why the instance cannot start.
    pub fn launch(&self, host: &dyn InstanceHost) -> Result<CliLaunch, String> {
        let driver = self.config.driver;
        if let Some(api) = self.api() {
            return Err(format!(
                "`{}` is an API instance: use `{}`",
                self.id,
                api.label()
            ));
        }
        let home = host.home();
        let expand = |raw: &str| Self::expand(raw, home.as_deref());
        let config_dir = PathBuf::from(expand(&self.config_dir_on(host)));
        let ours = home
            .as_deref()
            .is_some_and(|home| config_dir.starts_with(home.join(CONNOR_DIR)));
        if driver == InstanceDriver::OpenCodeCli && ours && !host.exists(&config_dir) {
            // Connor's own folder: an empty one serves OpenCode's free models.
            host.create_dir(&config_dir)
                .map_err(|err| format!("cannot create `{}`: {err}", config_dir.display()))?;
        }
        if !host.exists(&config_dir) {
            let free = if driver == InstanceDriver::OpenCodeCli {
                format!(
                    "; OpenCode's free models need only `mkdir -p {}`",
                    config_dir.display()
                )
            } else {
                String::new()
            };
            return Err(format!(
                "{} `{}` does not exist: sign in first with `{}={} {}` (Connor never signs in for you){free}",
                driver.config_var(),
                config_dir.display(),
                driver.config_var(),
                config_dir.display(),
                Self::login_hint(driver)
            ));
        }
        if driver == InstanceDriver::OpenCodeCli {
            let saved = host.opencode_saved_approvals(&config_dir)?;
            if saved > 0 {
                return Err(format!(
                    "OpenCode has {saved} approval(s) saved as \"Always allow\" in `{}`: they would skip Connor's approval. Clear them with `connor init` (it asks), or point the instance at another folder (`env` `XDG_DATA_HOME`)",
                    config_dir.join("opencode").display()
                ));
            }
        }
        if driver == InstanceDriver::CodexCli && !host.exists(&config_dir.join("auth.json")) {
            return Err(format!(
                "not signed in: run `CODEX_HOME={} codex login`",
                config_dir.display()
            ));
        }
        let (argv, pinned) = self.adapter_argv(host)?;
        let mut env: BTreeMap<String, String> = self
            .config
            .env
            .iter()
            .map(|(k, v)| (k.clone(), expand(v)))
            .collect();
        if driver == InstanceDriver::ClaudeCli && !env.contains_key("CLAUDE_CODE_EXECUTABLE") {
            // Run the user's own installed, unmodified `claude`, never a bundled copy.
            let claude = host
                .find("claude")
                .ok_or("the `claude` CLI is not installed (not found on PATH)")?;
            env.insert(
                "CLAUDE_CODE_EXECUTABLE".to_string(),
                claude.display().to_string(),
            );
        }
        if driver == InstanceDriver::CodexCli && pinned && !env.contains_key("CODEX_PATH") {
            // Connor's copy has no Codex of its own: it runs the user's `codex`.
            let codex = host
                .find("codex")
                .ok_or("the `codex` CLI is not installed (not found on PATH)")?;
            env.insert("CODEX_PATH".to_string(), codex.display().to_string());
        }
        if let Some(adapter) = argv.first() {
            AdapterVersions::check(driver, Path::new(adapter), |path| {
                host.adapter_version(path)
            })?;
        }
        let mode = self
            .config
            .mode
            .clone()
            .unwrap_or_else(|| driver.default_mode().to_string());
        let mut preferred_models = Vec::new();
        if driver == InstanceDriver::OpenCodeCli && self.config.model.is_none() {
            // OpenCode's own default can be a retired model: prefer the user's recent ones.
            let state = host.var("XDG_STATE_HOME");
            if let Some(path) = RecentModels::path(state.as_deref(), home.as_deref()) {
                preferred_models = host.read(&path).map_or_default(|t| RecentModels::parse(&t));
            }
        }
        if driver == InstanceDriver::OpenCodeCli {
            // Connor's folder is not OpenCode's own default: set it even when unwritten.
            env.insert(
                driver.config_var().to_string(),
                config_dir.display().to_string(),
            );
            env.extend(OpenCodePolicy::env(&mode));
        }
        Ok(CliLaunch {
            instance: self.id.clone(),
            driver,
            argv,
            env,
            mode,
            model: self.config.model.clone(),
            preferred_models,
            effort: None,
        })
    }

    fn status(&self, host: &dyn InstanceHost) -> InstanceStatus {
        let launch = self.launch(host);
        let home = host.home();
        InstanceStatus {
            id: self.id.clone(),
            driver: self.config.driver,
            display_name: self.display_name(),
            available: launch.is_ok(),
            adapter: launch.as_ref().ok().and_then(|l| l.argv.first().cloned()),
            reason: launch.err(),
            config_dir: Self::expand(&self.config_dir_on(host), home.as_deref()),
        }
    }

    /// The adapter argv, and whether it is Connor's pinned adapter. Order: the `command`,
    /// the pinned adapter, then `PATH`.
    fn adapter_argv(&self, host: &dyn InstanceHost) -> Result<(Vec<String>, bool), String> {
        let driver = self.config.driver;
        if self.config.command.is_none()
            && let Some(pinned) = host.pinned_adapter(driver)
        {
            return Ok((vec![pinned.display().to_string()], true));
        }
        let (program, rest) = match &self.config.command {
            Some(argv) => {
                let (program, rest) = argv.split_first().ok_or("`command` is empty")?;
                (vec![program.as_str()], rest.to_vec())
            }
            None => (
                driver.adapters().to_vec(),
                driver
                    .adapter_args()
                    .iter()
                    .map(|a| (*a).to_string())
                    .collect(),
            ),
        };
        let found = program.iter().find_map(|p| host.find(p)).ok_or_else(|| {
            let fetch = match (&self.config.command, driver.pinned_adapter()) {
                (None, Some(adapter)) => format!(
                    "; fetch Connor's pinned copy (no Node or npm): `connor tools install {}`",
                    adapter.name()
                ),
                _ => String::new(),
            };
            format!(
                "the ACP adapter is not installed: none of {} found on PATH{fetch}",
                program
                    .iter()
                    .map(|p| format!("`{p}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
        let argv = std::iter::once(found.display().to_string())
            .chain(rest)
            .collect();
        Ok((argv, false))
    }

    fn login_hint(driver: InstanceDriver) -> &'static str {
        match driver {
            InstanceDriver::ClaudeCli => "claude",
            InstanceDriver::CodexCli => "codex login",
            InstanceDriver::CursorCli => "cursor-agent login",
            InstanceDriver::OpenCodeCli => "opencode auth login",
            InstanceDriver::AnthropicApi
            | InstanceDriver::OpenAiApi
            | InstanceDriver::OpenRouterApi => "",
        }
    }

    /// The config folder as written (`~` kept), or the CLI's default.
    fn config_dir_text(&self) -> String {
        let driver = self.config.driver;
        self.config
            .env
            .get(driver.config_var())
            .cloned()
            .unwrap_or_else(|| driver.default_config_dir().to_string())
    }

    /// The config folder on this host: OpenCode follows Connor's own `XDG_DATA_HOME` when
    /// the instance sets none, as OpenCode itself would.
    fn config_dir_on(&self, host: &dyn InstanceHost) -> String {
        let driver = self.config.driver;
        let inherited = (driver == InstanceDriver::OpenCodeCli
            && !self.config.env.contains_key(driver.config_var()))
        .then(|| host.var(driver.config_var()))
        .flatten()
        .filter(|v| !v.is_empty());
        inherited.unwrap_or_else(|| self.config_dir_text())
    }

    fn expand(raw: &str, home: Option<&Path>) -> String {
        match (raw.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => home.join(rest).display().to_string(),
            _ if raw == "~" => home.map_or_else(|| raw.to_string(), |h| h.display().to_string()),
            _ => raw.to_string(),
        }
    }

    fn validate(&self) -> Result<(), LlmError> {
        let fail = |reason: String| {
            Err(LlmError::Config {
                reason: format!("instance `{}`: {reason}", self.id),
            })
        };
        let id_ok = !self.id.is_empty()
            && self.id.len() <= MAX_ID_LEN
            && self
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !id_ok {
            return fail(format!(
                "the id must be 1 to {MAX_ID_LEN} characters of a-z, 0-9, `-` or `_`"
            ));
        }
        if self.config.driver.api_provider().is_some() {
            return self.validate_api().map_or(Ok(()), fail);
        }
        if self.config.base_url.is_some() {
            return fail(
                "`baseUrl` is for API drivers: a CLI instance uses its CLI's own settings"
                    .to_string(),
            );
        }
        if self.config.key_env.is_some() {
            return fail(
                "`keyEnv` is for API drivers: a CLI instance signs in with the CLI's own flow"
                    .to_string(),
            );
        }
        for key in self.config.env.keys() {
            if let Some(reason) = Self::refused_var(key, self.config.driver) {
                return fail(reason);
            }
        }
        if self
            .config
            .command
            .as_ref()
            .is_some_and(|argv| argv.first().is_none_or(|p| p.trim().is_empty()))
        {
            return fail("`command` needs a program".to_string());
        }
        Ok(())
    }

    /// Why an API instance's fields are refused. The reason never shows the `keyEnv`
    /// value: a pasted key must not reach an error or a log.
    fn validate_api(&self) -> Option<String> {
        let config = &self.config;
        if !config.env.is_empty()
            || config.command.is_some()
            || config.mode.is_some()
            || config.model.is_some()
        {
            return Some(
                "`env`, `command`, `mode` and `model` are for CLI drivers; an API instance takes `keyEnv`"
                    .to_string(),
            );
        }
        if let Some(reason) = config.base_url.as_deref().and_then(Self::refused_base_url) {
            return Some(reason);
        }
        let name = config.key_env.as_deref()?;
        let name_ok = !name.is_empty()
            && name.len() <= MAX_KEY_ENV_LEN
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        (!name_ok).then(|| {
            format!(
                "`keyEnv` must name an environment variable (1 to {MAX_KEY_ENV_LEN} characters of A-Z, 0-9 and `_`), never hold the key: put the key in that variable or use `/login`"
            )
        })
    }

    /// Why a `baseUrl` is refused: not an http(s) URL, or one with a user or password. The
    /// reason never shows the value (it may hold a credential).
    fn refused_base_url(raw: &str) -> Option<String> {
        let parsed = reqwest::Url::parse(raw.trim()).ok();
        let Some(url) =
            parsed.filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        else {
            return Some("`baseUrl` must be an http or https URL".to_string());
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Some(
                "`baseUrl` must not hold credentials: put the key in the `keyEnv` variable"
                    .to_string(),
            );
        }
        None
    }

    /// Why `key` may not be set in an instance's `env`.
    fn refused_var(key: &str, driver: InstanceDriver) -> Option<String> {
        let upper = key.to_ascii_uppercase();
        if upper == "HOME" {
            return Some("`HOME` is never changed (the keychain must still resolve)".to_string());
        }
        if driver == InstanceDriver::OpenCodeCli && FORCED_VARS.contains(&upper.as_str()) {
            return Some(format!(
                "`{key}` is set by Connor: it holds the policy that keeps every OpenCode tool behind Connor's approval"
            ));
        }
        let other = [
            InstanceDriver::ClaudeCli,
            InstanceDriver::CodexCli,
            InstanceDriver::CursorCli,
        ]
        .into_iter()
        .find(|d| *d != driver && d.config_var() == upper);
        if let Some(other) = other {
            return Some(format!("`{key}` belongs to the {} driver", other.as_str()));
        }
        let secret = ["KEY", "TOKEN", "SECRET", "PASSWORD", "AUTH", "CREDENTIAL"]
            .iter()
            .any(|word| upper.contains(word));
        secret.then(|| {
            format!(
                "`{key}` looks like a credential: Connor does not hold credentials; sign in with the CLI's own flow or set it in your own environment"
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    struct FakeHost {
        programs: BTreeSet<&'static str>,
        paths: BTreeSet<PathBuf>,
        version: &'static str,
        created: std::cell::RefCell<Vec<PathBuf>>,
        approvals: u64,
        /// Connor's pinned adapters are there.
        pinned: bool,
    }

    impl FakeHost {
        fn new(programs: &[&'static str], paths: &[&str]) -> Self {
            Self {
                programs: programs.iter().copied().collect(),
                paths: paths.iter().map(PathBuf::from).collect(),
                version: "9.0.0",
                created: std::cell::RefCell::default(),
                approvals: 0,
                pinned: false,
            }
        }
    }

    #[test]
    fn cursor_uses_native_acp() {
        let host = FakeHost::new(&["cursor-agent"], &["/home/u/.cursor"]);
        let found = ProviderInstances::default().with_detected(&host);
        let launch = found.get("cursor").unwrap().launch(&host).unwrap();
        assert_eq!(launch.driver.as_str(), "cursor-cli");
        assert_eq!(launch.argv, ["/bin/cursor-agent", "acp"]);
        assert_eq!(launch.mode, "agent");
    }

    impl InstanceHost for FakeHost {
        fn find(&self, program: &str) -> Option<PathBuf> {
            self.programs
                .contains(program)
                .then(|| PathBuf::from("/bin").join(program))
        }
        fn home(&self) -> Option<PathBuf> {
            Some(PathBuf::from("/home/u"))
        }
        fn exists(&self, path: &Path) -> bool {
            self.paths.contains(path) || self.created.borrow().iter().any(|p| p == path)
        }
        fn read(&self, path: &Path) -> Option<String> {
            (path == Path::new("/home/u/.local/state/opencode/model.json"))
                .then(|| r#"{"recent":[{"providerID":"opencode","modelID":"free-1"}]}"#.to_string())
        }
        fn var(&self, _: &str) -> Option<String> {
            None
        }
        fn opencode_saved_approvals(&self, _: &Path) -> Result<u64, String> {
            Ok(self.approvals)
        }
        fn create_dir(&self, path: &Path) -> Result<(), String> {
            self.created.borrow_mut().push(path.to_path_buf());
            Ok(())
        }
        fn adapter_version(&self, _: &Path) -> Result<String, String> {
            Ok(self.version.to_string())
        }
        fn pinned_adapter(&self, driver: InstanceDriver) -> Option<PathBuf> {
            let adapter = driver.pinned_adapter().filter(|_| self.pinned)?;
            Some(PathBuf::from("/tools").join(adapter.name()))
        }
    }

    const TWO_CLAUDE: &str = r#"{
      // two accounts of one CLI
      "instances": {
        "claude-work": { "driver": "claude-cli", "displayName": "Claude (CLI), work",
                         "env": { "CLAUDE_CONFIG_DIR": "~/.claude-work" } },
        "claude-home": { "driver": "claude-cli" },
        "codex-a": { "driver": "codex-cli", "env": { "CODEX_HOME": "~/.codex-a" },
                     "command": ["codex-acp", "-c", "x=1"] }
      }
    }"#;

    #[test]
    fn parses_instances_and_reports_status_without_running_anything() {
        let instances = ProviderInstances::parse(TWO_CLAUDE).unwrap();
        assert_eq!(instances.list().len(), 3);
        let host = FakeHost::new(
            &["claude", "claude-agent-acp", "codex-acp"],
            &["/home/u/.claude-work", "/home/u/.codex-a"],
        );
        let statuses = instances.statuses(&host);
        let by_id = |id: &str| statuses.iter().find(|s| s.id == id).unwrap().clone();
        let work = by_id("claude-work");
        assert!(work.available, "{work:?}");
        assert_eq!(work.display_name, "Claude (CLI), work");
        assert_eq!(work.adapter.as_deref(), Some("/bin/claude-agent-acp"));
        let home = by_id("claude-home");
        assert!(!home.available);
        let reason = home.reason.unwrap();
        assert!(
            reason.contains("/home/u/.claude") && reason.contains("sign in"),
            "{reason}"
        );
        let codex = by_id("codex-a");
        assert!(!codex.available);
        assert!(codex.reason.unwrap().contains("codex login"));

        let launch = instances.get("claude-work").unwrap().launch(&host).unwrap();
        assert_eq!(launch.argv, ["/bin/claude-agent-acp"]);
        assert_eq!(launch.mode, "default");
        assert_eq!(launch.env["CLAUDE_CONFIG_DIR"], "/home/u/.claude-work");
        assert_eq!(launch.env["CLAUDE_CODE_EXECUTABLE"], "/bin/claude");
    }

    #[test]
    fn codex_launch_keeps_argv_and_pins_read_only() {
        let instances = ProviderInstances::parse(TWO_CLAUDE).unwrap();
        let host = FakeHost::new(
            &["codex-acp"],
            &["/home/u/.codex-a", "/home/u/.codex-a/auth.json"],
        );
        let launch = instances.get("codex-a").unwrap().launch(&host).unwrap();
        assert_eq!(launch.argv, ["/bin/codex-acp", "-c", "x=1"]);
        assert_eq!(launch.mode, "read-only");
        assert_eq!(launch.env["CODEX_HOME"], "/home/u/.codex-a");
        assert!(!launch.env.contains_key("CLAUDE_CODE_EXECUTABLE"));
    }

    /// #632: `opencode acp` on the user's OpenCode data folder (their logins), refused while
    /// it holds approvals saved as "Always allow" (they skip every ask), under the forced
    /// policy.
    #[test]
    fn opencode_runs_on_a_data_folder_without_saved_approvals_under_the_forced_policy() {
        let file = r#"{ "instances": {
            "oc": { "driver": "opencode-cli" },
            "oc2": { "driver": "opencode-cli", "env": { "XDG_DATA_HOME": "~/.oc2" }, "mode": "plan" },
            "oc3": { "driver": "opencode-cli", "env": { "XDG_DATA_HOME": "~/.connor/oc" } } } }"#;
        let instances = ProviderInstances::parse(file).unwrap();
        let mut host = FakeHost::new(&["opencode"], &["/home/u/.local/share", "/home/u/.oc2"]);
        host.version = "opencode v2.2.6";
        let launch = instances.get("oc").unwrap().launch(&host).unwrap();
        assert_eq!(launch.argv, ["/bin/opencode", "acp"]);
        assert_eq!(launch.mode, "build");
        assert_eq!(launch.env["XDG_DATA_HOME"], "/home/u/.local/share");
        assert_eq!(launch.env["OPENCODE_DISABLE_PROJECT_CONFIG"], "1");
        let content: serde_json::Value =
            serde_json::from_str(&launch.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
        assert_eq!(content["agent"]["build"]["permission"]["*"], "ask");
        let other = instances.get("oc2").unwrap().launch(&host).unwrap();
        assert_eq!(other.env["XDG_DATA_HOME"], "/home/u/.oc2");
        let content: serde_json::Value =
            serde_json::from_str(&other.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
        assert_eq!(content["agent"]["plan"]["permission"]["*"], "ask");

        host.approvals = 6;
        let saved = instances.get("oc").unwrap().launch(&host).unwrap_err();
        assert!(
            saved.starts_with("OpenCode has 6 approval(s) saved as \"Always allow\" in `/home/u/.local/share/opencode`")
                && saved.contains("connor init"),
            "{saved}"
        );
        host.approvals = 0;
        host.version = "opencode v2.2.5";
        let old = instances.get("oc").unwrap().launch(&host).unwrap_err();
        assert!(old.contains("update it: `opencode upgrade`"), "{old}");
        // Connor creates a folder of its own (under ~/.connor); one elsewhere must exist.
        let mut bare = FakeHost::new(&["opencode"], &[]);
        bare.version = "opencode v2.2.6";
        instances.get("oc3").unwrap().launch(&bare).unwrap();
        assert_eq!(
            *bare.created.borrow(),
            [PathBuf::from("/home/u/.connor/oc")]
        );
        let missing = instances.get("oc2").unwrap().launch(&bare).unwrap_err();
        assert!(
            missing.contains("XDG_DATA_HOME=/home/u/.oc2 opencode auth login"),
            "{missing}"
        );
        assert_eq!(bare.created.borrow().len(), 1);
        for key in ["OPENCODE_CONFIG_CONTENT", "OPENCODE_DISABLE_PROJECT_CONFIG"] {
            let text = format!(
                r#"{{ "instances": {{ "a": {{ "driver": "opencode-cli", "env": {{ "{key}": "0" }} }} }} }}"#
            );
            let err = ProviderInstances::parse(&text).unwrap_err().to_string();
            assert!(err.contains("set by Connor"), "{key}: {err}");
        }
    }

    /// Installed CLIs show up as instances with nothing configured; a configured instance of
    /// the driver (or with the id) replaces the detected one.
    #[test]
    fn installed_cli_agents_are_listed_unless_configured() {
        let host = FakeHost::new(&["opencode"], &[]);
        let found = ProviderInstances::default().with_detected(&host);
        let only = &found.list()[0];
        assert_eq!(
            (only.id.as_str(), only.config.driver),
            ("opencode", InstanceDriver::OpenCodeCli)
        );
        assert_eq!(only.display_name(), "OpenCode");
        let none = ProviderInstances::default().with_detected(&FakeHost::new(&[], &[]));
        assert!(none.list().is_empty());
        // Claude needs its CLI; Codex its CLI or a PATH adapter (which has its own Codex).
        // A missing adapter is a reason on the listed instance, not a hidden one.
        let all = FakeHost::new(&["claude", "codex", "opencode"], &[]);
        let ids: Vec<_> = ProviderInstances::default()
            .with_detected(&all)
            .list()
            .iter()
            .map(|i| (i.id.clone(), i.config.driver))
            .collect();
        assert_eq!(
            ids,
            [
                ("claude".to_string(), InstanceDriver::ClaudeCli),
                ("codex".to_string(), InstanceDriver::CodexCli),
                ("opencode".to_string(), InstanceDriver::OpenCodeCli)
            ]
        );
        let codex_adapter = FakeHost::new(&["codex-acp"], &[]);
        let codex = ProviderInstances::default().with_detected(&codex_adapter);
        assert_eq!(codex.list()[0].id, "codex");
        let no_cli = FakeHost::new(&["claude-agent-acp"], &[]);
        assert!(
            ProviderInstances::default()
                .with_detected(&no_cli)
                .list()
                .is_empty()
        );
        for file in [
            r#"{ "instances": { "work": { "driver": "opencode-cli", "model": "x/y" } } }"#,
            r#"{ "instances": { "opencode": { "driver": "claude-cli" } } }"#,
        ] {
            let parsed = ProviderInstances::parse(file).unwrap().with_detected(&host);
            assert_eq!(parsed.list().len(), 1, "{file}");
        }
        let with_model = ProviderInstances::parse(
            r#"{ "instances": { "work": { "driver": "opencode-cli", "model": "x/y" } } }"#,
        )
        .unwrap();
        let mut host = FakeHost::new(&["opencode"], &["/home/u/.local/share"]);
        host.version = "opencode v2.2.6";
        let launch = with_model.get("work").unwrap().launch(&host).unwrap();
        assert_eq!(launch.model.as_deref(), Some("x/y"));
        assert!(launch.preferred_models.is_empty());
        let detected = ProviderInstances::default().with_detected(&host);
        let launch = detected.get("opencode").unwrap().launch(&host).unwrap();
        assert_eq!(
            (launch.model, launch.preferred_models),
            (None, vec!["opencode/free-1".to_string()])
        );
    }

    #[test]
    fn missing_programs_are_reasons_not_errors() {
        let instances = ProviderInstances::parse(TWO_CLAUDE).unwrap();
        let host = FakeHost::new(&["claude"], &["/home/u/.claude-work"]);
        let status = &instances.statuses(&host)[1];
        assert_eq!(status.id, "claude-work");
        let reason = status.reason.clone().unwrap();
        assert!(
            reason.contains("`claude-agent-acp`, `claude-code-acp`")
                && reason.contains("`connor tools install claude-agent-acp`"),
            "{reason}"
        );
        let no_cli = FakeHost::new(&["claude-agent-acp"], &["/home/u/.claude-work"]);
        let reason = instances
            .get("claude-work")
            .unwrap()
            .launch(&no_cli)
            .unwrap_err();
        assert!(reason.contains("`claude` CLI is not installed"), "{reason}");
    }

    /// The adapter is the `command`, then Connor's pinned copy, then the one on `PATH`.
    /// The pinned Codex adapter runs the user's own `codex`.
    #[test]
    fn pinned_adapters_come_after_the_command_and_before_path() {
        let instances = ProviderInstances::parse(TWO_CLAUDE).unwrap();
        let mut host = FakeHost::new(
            &["claude", "claude-agent-acp", "codex-acp"],
            &[
                "/home/u/.claude-work",
                "/home/u/.codex-a",
                "/home/u/.codex-a/auth.json",
            ],
        );
        host.pinned = true;
        let claude = instances.get("claude-work").unwrap().launch(&host).unwrap();
        assert_eq!(claude.argv, ["/tools/claude-agent-acp"]);
        assert_eq!(claude.env["CLAUDE_CODE_EXECUTABLE"], "/bin/claude");
        let codex = instances.get("codex-a").unwrap().launch(&host).unwrap();
        assert_eq!(codex.argv, ["/bin/codex-acp", "-c", "x=1"], "command first");
        assert!(!codex.env.contains_key("CODEX_PATH"));
        let detected = ProviderInstances::parse(
            r#"{ "instances": { "c": { "driver": "codex-cli", "env": { "CODEX_HOME": "~/.codex-a" } } } }"#,
        )
        .unwrap();
        let codex = detected.get("c").unwrap();
        let reason = codex.launch(&host).unwrap_err();
        assert!(reason.contains("`codex` CLI is not installed"), "{reason}");
        host.programs.insert("codex");
        let launch = codex.launch(&host).unwrap();
        assert_eq!(launch.argv, ["/tools/codex-acp"]);
        assert_eq!(launch.env["CODEX_PATH"], "/bin/codex");
        host.pinned = false;
        let launch = codex.launch(&host).unwrap();
        assert_eq!(launch.argv, ["/bin/codex-acp"]);
        assert!(
            !launch.env.contains_key("CODEX_PATH"),
            "PATH adapter: unchanged"
        );
    }

    #[test]
    fn an_old_or_unreadable_adapter_version_makes_the_instance_unavailable() {
        let instances = ProviderInstances::parse(TWO_CLAUDE).unwrap();
        let mut host = FakeHost::new(
            &["claude", "claude-agent-acp", "codex-acp"],
            &[
                "/home/u/.claude-work",
                "/home/u/.codex-a",
                "/home/u/.codex-a/auth.json",
            ],
        );
        host.version = "0.102.0";
        let work = &instances.statuses(&host)[1];
        assert!(!work.available, "{work:?}");
        let reason = work.reason.as_deref().unwrap();
        assert!(
            reason.starts_with("claude-agent-acp 0.102.0 is older than the supported 0.103.0"),
            "{reason}"
        );
        host.version = "Usage: claude-agent-acp [options]";
        let reason = instances.get("codex-a").unwrap().launch(&host).unwrap_err();
        assert!(
            reason.starts_with("could not read the version of `codex-acp`"),
            "{reason}"
        );
        host.version = "@agentclientprotocol/codex-acp 2.6.0";
        assert!(instances.get("codex-a").unwrap().launch(&host).is_ok());
    }

    #[test]
    fn refuses_shared_config_dirs_credentials_and_home() {
        let shared = r#"{ "instances": {
            "a": { "driver": "codex-cli" }, "b": { "driver": "codex-cli", "env": { "CODEX_HOME": "~/.codex" } } } }"#;
        let err = ProviderInstances::parse(shared).unwrap_err().to_string();
        assert!(err.contains("one folder per account"), "{err}");
        for (key, needle) in [
            ("ANTHROPIC_API_KEY", "credential"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "credential"),
            ("HOME", "never changed"),
            ("CODEX_HOME", "codex-cli driver"),
        ] {
            let text = format!(
                r#"{{ "instances": {{ "a": {{ "driver": "claude-cli", "env": {{ "{key}": "x" }} }} }} }}"#
            );
            let err = ProviderInstances::parse(&text).unwrap_err().to_string();
            assert!(err.contains(needle), "{key}: {err}");
            assert!(!err.contains("\"x\""), "{err}");
        }
        for bad in [
            r#"{ "instances": { "Bad Id": { "driver": "claude-cli" } } }"#,
            r#"{ "instances": { "a": { "driver": "gemini-cli" } } }"#,
            r#"{ "instances": { "a": { "driver": "claude-cli", "fallback": "yes" } } }"#,
            r#"{ "instances": { "a": { "driver": "claude-cli", "pool": true } } }"#,
            r#"{ "instances": { "a": { "driver": "claude-cli", "command": [] } } }"#,
        ] {
            assert!(ProviderInstances::parse(bad).is_err(), "{bad}");
        }
        // Fallback to an instance is opt-in per instance (#543), off by default.
        let opted = r#"{ "instances": { "a": { "driver": "claude-cli", "fallback": true }, "b": { "driver": "codex-cli" } } }"#;
        let parsed = ProviderInstances::parse(opted).unwrap();
        assert!(parsed.get("a").unwrap().config.fallback);
        assert!(!parsed.get("b").unwrap().config.fallback);
        assert!(ProviderInstances::parse("").unwrap().list().is_empty());
    }

    #[test]
    fn api_instances_name_a_key_variable_never_a_key() {
        let text = r#"{ "instances": {
            "work": { "driver": "openrouter-api", "displayName": "OpenRouter, work",
                      "keyEnv": "OPENROUTER_WORK_KEY" },
            "home": { "driver": "anthropic-api" },
            "o": { "driver": "openai-api", "keyEnv": "OPENAI_KEY_2" },
            "claude": { "driver": "claude-cli" } } }"#;
        let instances = ProviderInstances::parse(text).unwrap();
        let api = instances.api_instances();
        assert_eq!(
            api.iter().map(ApiInstance::label).collect::<Vec<_>>(),
            ["anthropic:home", "openai:o", "openrouter:work"]
        );
        let work = instances
            .api_instance(Provider::OpenRouter, "work")
            .unwrap();
        assert_eq!(work.key_env.as_deref(), Some("OPENROUTER_WORK_KEY"));
        assert_eq!(work.display_name, "OpenRouter, work");
        // CLI statuses list CLI instances only; an API instance does not launch.
        let host = FakeHost::new(&[], &[]);
        let ids: Vec<String> = instances
            .statuses(&host)
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, ["claude"]);
        let launch = instances.get("work").unwrap().launch(&host).unwrap_err();
        assert!(launch.contains("use `openrouter:work`"), "{launch}");
        for (provider, id, needle) in [
            (Provider::Anthropic, "work", "use `openrouter:work`"),
            (Provider::Anthropic, "claude", "use `cli:claude`"),
            (Provider::OpenAi, "nope", "no API instance `nope`"),
        ] {
            let err = instances
                .api_instance(provider, id)
                .unwrap_err()
                .to_string();
            assert!(err.contains(needle), "{err}");
        }

        // A pasted key, CLI fields on an API driver, or `keyEnv` on a CLI driver: refused,
        // and the error never repeats the value.
        let secret = "sk-or-v1-0123456789abcdef";
        for (fields, needle) in [
            (
                format!(r#""driver": "openrouter-api", "keyEnv": "{secret}""#),
                "never hold the key",
            ),
            (
                r#""driver": "openrouter-api", "keyEnv": "lower_case""#.to_string(),
                "`keyEnv`",
            ),
            (
                r#""driver": "openrouter-api", "keyEnv": "1KEY""#.to_string(),
                "`keyEnv`",
            ),
            (
                r#""driver": "openai-api", "env": { "X": "1" }"#.to_string(),
                "for CLI drivers",
            ),
            (
                r#""driver": "openai-api", "command": ["x"]"#.to_string(),
                "for CLI drivers",
            ),
            (
                r#""driver": "claude-cli", "keyEnv": "KEY""#.to_string(),
                "for API drivers",
            ),
            (
                r#""driver": "anthropic-api", "key": "x""#.to_string(),
                "unknown field",
            ),
        ] {
            let text = format!(r#"{{ "instances": {{ "a": {{ {fields} }} }} }}"#);
            let err = ProviderInstances::parse(&text).unwrap_err().to_string();
            assert!(err.contains(needle), "{fields}: {err}");
            assert!(!err.contains(secret), "{err}");
        }
    }

    #[test]
    fn api_instance_base_url_wins_over_the_provider_variable_and_is_checked() {
        let text = r#"{ "instances": {
            "work": { "driver": "openrouter-api", "keyEnv": "K", "baseUrl": "https://proxy.example/v1/" },
            "home": { "driver": "openrouter-api" } } }"#;
        let instances = ProviderInstances::parse(text).unwrap();
        let work = instances
            .api_instance(Provider::OpenRouter, "work")
            .unwrap();
        assert_eq!(work.base_url.as_deref(), Some("https://proxy.example/v1"));
        let home = instances
            .api_instance(Provider::OpenRouter, "home")
            .unwrap();
        assert_eq!(home.base_url, None);

        // Precedence: the instance's baseUrl, else the provider's variable, else default.
        let env = |n: &str| (n == "OPENROUTER_BASE_URL").then(|| "http://env/v1".to_string());
        let var = |api: &ApiInstance, name: &str| {
            crate::llm::ModelSettings::overridden_var(
                api.provider,
                Some("k"),
                api.base_url.as_deref(),
                name,
                &env,
            )
        };
        assert_eq!(
            var(&work, "OPENROUTER_BASE_URL").as_deref(),
            Some("https://proxy.example/v1")
        );
        assert_eq!(
            var(&home, "OPENROUTER_BASE_URL").as_deref(),
            Some("http://env/v1")
        );
        assert_eq!(var(&work, "OPENROUTER_API_KEY").as_deref(), Some("k"));
        let report = instances.base_url_report("p.jsonc", &env);
        assert!(
            report.contains(
                "openrouter:work baseUrl = https://proxy.example/v1  [baseUrl in p.jsonc]"
            ),
            "{report}"
        );
        assert!(
            report.contains("openrouter:home baseUrl = http://env/v1  [env OPENROUTER_BASE_URL]"),
            "{report}"
        );
        let report = instances.base_url_report("p.jsonc", &|_| None);
        assert!(
            report.contains("openrouter:home baseUrl = (provider default)  [built-in]"),
            "{report}"
        );

        // Only http(s), no credentials, API drivers only; errors never show the value.
        let secret = "sk-secret-123";
        for (fields, needle) in [
            (
                format!(r#""driver": "openai-api", "baseUrl": "https://u:{secret}@h/v1""#),
                "credentials",
            ),
            (
                format!(r#""driver": "openai-api", "baseUrl": "https://{secret}@h/v1""#),
                "credentials",
            ),
            (
                r#""driver": "openai-api", "baseUrl": "ftp://h/v1""#.to_string(),
                "http or https",
            ),
            (
                r#""driver": "openai-api", "baseUrl": "not a url""#.to_string(),
                "http or https",
            ),
            (
                r#""driver": "openai-api", "baseUrl": "file:///etc""#.to_string(),
                "http or https",
            ),
            (
                r#""driver": "claude-cli", "baseUrl": "https://h""#.to_string(),
                "for API drivers",
            ),
        ] {
            let text = format!(r#"{{ "instances": {{ "a": {{ {fields} }} }} }}"#);
            let err = ProviderInstances::parse(&text).unwrap_err().to_string();
            assert!(err.contains(needle), "{fields}: {err}");
            assert!(!err.contains(secret), "{err}");
        }
    }
}
