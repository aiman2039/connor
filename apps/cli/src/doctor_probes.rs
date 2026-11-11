//! What `connor doctor` reads from the machine. Every probe is a lookup: a file read, a
//! `PATH` search, or a program asked for its version or state. None writes a file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use connor_backend::agent::Sandbox;
use connor_backend::config::{EnvFlag, LayeredSettings, SettingsLayer};
use connor_backend::llm::{
    InstanceDriver, InstanceHost, ModelPool, ModelSettings, ProviderInstances, SystemHost,
};
use connor_backend::process::{MAX_STREAM_BYTES, ProcessHelpers, ProcessRequest};
use connor_backend::scip::{IndexSkip, IndexerNeed, ScipTools};
use connor_backend::scope::RepoTrust;

/// A program that does not answer in this time counts as not answering.
const TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct SandboxFacts {
    /// `std::env::consts::OS`.
    pub(crate) os: &'static str,
    /// `CONNOR_SANDBOX=off`.
    pub(crate) off: bool,
    pub(crate) detected: Sandbox,
    pub(crate) bwrap_installed: bool,
    /// `kernel.apparmor_restrict_unprivileged_userns` is 1 (Ubuntu 23.10 and later).
    pub(crate) apparmor_restricts_userns: bool,
    /// `kernel.unprivileged_userns_clone` is 0 (Debian and its kin).
    pub(crate) userns_clone_off: bool,
}

pub(crate) enum GhFacts {
    /// No `gh`; `named`: the `CONNOR_GH` path that is not a file.
    Missing { named: Option<String> },
    /// `logged_in`: `gh auth token` has a token (its output is never kept).
    Found { program: String, logged_in: bool },
}

pub(crate) struct SettingsFacts {
    /// The settings files that were read, or why a file is not valid.
    pub(crate) loaded: Result<Vec<String>, String>,
    /// The root `.connor.jsonc`, when it is there but does not parse.
    pub(crate) broken_shared: Option<String>,
    /// Names in `index.skip` that are no indexer.
    pub(crate) unknown_skip: Vec<String>,
}

/// An API provider's key variable. Never the key.
pub(crate) struct KeyFact {
    pub(crate) provider: String,
    pub(crate) var: String,
    pub(crate) set: bool,
}

pub(crate) struct InstanceFact {
    pub(crate) label: String,
    pub(crate) available: bool,
    /// The adapter or key variable when available, else the reason.
    pub(crate) detail: String,
}

pub(crate) struct ProviderFacts {
    pub(crate) keys: Vec<KeyFact>,
    /// The instances file.
    pub(crate) file: String,
    /// The API and CLI instances, or why the file is not valid.
    pub(crate) instances: Result<Vec<InstanceFact>, String>,
}

/// [`SystemHost`] that creates nothing: an instance whose folder is missing is reported
/// as unavailable instead.
struct ReadOnlyHost;

impl InstanceHost for ReadOnlyHost {
    fn find(&self, program: &str) -> Option<PathBuf> {
        SystemHost.find(program)
    }

    fn home(&self) -> Option<PathBuf> {
        SystemHost.home()
    }

    fn exists(&self, path: &Path) -> bool {
        SystemHost.exists(path)
    }

    fn create_dir(&self, _path: &Path) -> Result<(), String> {
        Ok(())
    }

    fn read(&self, path: &Path) -> Option<String> {
        SystemHost.read(path)
    }

    fn var(&self, name: &str) -> Option<String> {
        SystemHost.var(name)
    }

    fn opencode_saved_approvals(&self, data_home: &Path) -> Result<u64, String> {
        SystemHost.opencode_saved_approvals(data_home)
    }

    fn adapter_version(&self, adapter: &Path) -> Result<String, String> {
        SystemHost.adapter_version(adapter)
    }

    fn pinned_adapter(&self, driver: InstanceDriver) -> Option<PathBuf> {
        SystemHost.pinned_adapter(driver)
    }
}

pub(crate) struct Probes;

impl Probes {
    pub(crate) fn indexers(root: &Path) -> Vec<IndexerNeed> {
        ScipTools::needs(root)
    }

    pub(crate) fn sandbox() -> SandboxFacts {
        let sysctl_is = |name: &str, value: &str| {
            std::fs::read_to_string(format!("/proc/sys/kernel/{name}"))
                .is_ok_and(|text| text.trim() == value)
        };
        SandboxFacts {
            os: std::env::consts::OS,
            off: EnvFlag::off("CONNOR_SANDBOX"),
            detected: Sandbox::detect(),
            bwrap_installed: which::which("bwrap").is_ok(),
            apparmor_restricts_userns: sysctl_is("apparmor_restrict_unprivileged_userns", "1"),
            userns_clone_off: sysctl_is("unprivileged_userns_clone", "0"),
        }
    }

    /// The first line `argv` prints when it exits 0 in time.
    fn first_line(argv: &[&str], cwd: &Path) -> Option<String> {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        let env = [
            ("GH_PROMPT_DISABLED".to_string(), "1".to_string()),
            ("GH_NO_UPDATE_NOTIFIER".to_string(), "1".to_string()),
        ];
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd,
            stdin: None,
            env: &env,
            timeout: TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .ok()
        .filter(|output| output.status.success())?;
        let text = String::from_utf8_lossy(&output.stdout);
        Some(text.lines().next().unwrap_or_default().trim().to_string())
    }

    /// What `git --version` prints (it reads no repo config).
    pub(crate) fn git(root: &Path) -> Option<String> {
        which::which("git").ok()?;
        Self::first_line(&["git", "--version"], root)
    }

    /// `CONNOR_GH`, else `gh` on `PATH`; then whether `gh auth token` has a token. That
    /// command reads gh's own store and makes no request. The token is dropped here.
    pub(crate) fn gh(root: &Path) -> GhFacts {
        let named = std::env::var("CONNOR_GH").ok().filter(|v| !v.is_empty());
        let program = match &named {
            Some(path) => Some(PathBuf::from(path)).filter(|p| p.is_file()),
            None => which::which("gh").ok(),
        };
        let Some(program) = program else {
            return GhFacts::Missing { named };
        };
        let program = program.display().to_string();
        let logged_in = Self::first_line(&[program.as_str(), "auth", "token"], root)
            .is_some_and(|token| !token.is_empty());
        GhFacts::Found { program, logged_in }
    }

    pub(crate) fn trusted(root: &Path) -> bool {
        RepoTrust::is_trusted(root)
    }

    pub(crate) fn settings(root: &Path) -> SettingsFacts {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let settings = LayeredSettings::load(home.as_deref(), root);
        let broken_shared = settings.as_ref().ok().and_then(|settings| {
            settings
                .sources()
                .into_iter()
                .find(|(layer, file, read)| {
                    *layer == SettingsLayer::Shared && !read && Path::new(file).is_file()
                })
                .map(|(_, file, _)| file)
        });
        let skip = LayeredSettings::var("CONNOR_SKIP_INDEX").unwrap_or_default();
        SettingsFacts {
            loaded: settings.map(|settings| {
                settings
                    .sources()
                    .into_iter()
                    .filter(|(layer, _, read)| *layer != SettingsLayer::Env && *read)
                    .map(|(_, file, _)| file)
                    .collect()
            }),
            broken_shared,
            unknown_skip: IndexSkip::parse_list(&skip).1,
        }
    }

    /// The key variables and the instances, as `connor providers` lists them, without the
    /// folder that command may create.
    pub(crate) fn providers() -> ProviderFacts {
        let pool = ModelPool::from_env(ModelSettings::DEFAULT_EFFORT);
        let keys = pool
            .key_states()
            .into_iter()
            .map(|state| KeyFact {
                provider: state.provider.as_str().to_string(),
                var: state.key_var.to_string(),
                set: state.available,
            })
            .collect();
        let file = ProviderInstances::file_path().map_or_else(
            || "~/.connor/providers.jsonc".to_string(),
            |path| path.display().to_string(),
        );
        ProviderFacts {
            keys,
            file,
            instances: Self::instances(&pool),
        }
    }

    fn instances(pool: &ModelPool) -> Result<Vec<InstanceFact>, String> {
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let mut out: Vec<InstanceFact> = pool
            .instance_keys()
            .map_err(|err| err.to_string())?
            .into_iter()
            .map(|state| {
                let var = state.key_var.as_deref().unwrap_or("no `keyEnv`");
                InstanceFact {
                    label: state.label,
                    available: state.available,
                    detail: if state.available {
                        format!("{var} is set")
                    } else {
                        format!("{var} is not set")
                    },
                }
            })
            .collect();
        out.extend(
            instances
                .statuses(&ReadOnlyHost)
                .into_iter()
                .map(|status| InstanceFact {
                    label: format!("cli:{}", status.id),
                    available: status.available,
                    detail: if status.available {
                        status.adapter.unwrap_or_default()
                    } else {
                        status.reason.unwrap_or_default()
                    },
                }),
        );
        Ok(out)
    }
}
