//! The oldest ACP adapter a CLI instance runs (#630).
//!
//! Connor cannot pin the flags an adapter passes to the vendor's CLI (a future `--bare`
//! default would break subscription turns), so it runs only adapter versions it was built
//! against. The status check asks the adapter for `--version`: it starts no session and no
//! login. An older version, or output without a version, makes the instance unavailable.
//! Answers are kept per adapter path and modification time, so a status check after the
//! first one runs nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use super::InstanceDriver;
use crate::process::{ProcessError, ProcessHelpers, ProcessRequest};

/// Time for the adapter to print its version.
pub(super) const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// Output kept from `--version`.
const VERSION_OUTPUT_BYTES: usize = 4096;
/// The adapter's old name: it has no `--version` flag (it would start the agent).
const OLD_CLAUDE_ADAPTER: &str = "claude-code-acp";

/// A `major.minor.patch` version, maybe with a pre-release suffix (`0.104.2-preview.1`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    parts: (u64, u64, u64),
    pre_release: bool,
    text: String,
}

impl Version {
    /// The first word of `output` that is a version (`0.104.1`, `v2.6.0`,
    /// `@agentclientprotocol/codex-acp 2.6.0`).
    fn parse(output: &str) -> Option<Self> {
        output.split_whitespace().find_map(Self::parse_word)
    }

    fn parse_word(word: &str) -> Option<Self> {
        let text = word.strip_prefix('v').unwrap_or(word);
        let core_end = text.find(['-', '+']).unwrap_or(text.len());
        let mut numbers = text[..core_end].split('.').map(|n| {
            (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .then(|| n.parse::<u64>().ok())
                .flatten()
        });
        let parts = (numbers.next()??, numbers.next()??, numbers.next()??);
        if numbers.next().is_some() {
            return None;
        }
        Some(Self {
            parts,
            pre_release: text[core_end..].starts_with('-'),
            text: text.to_string(),
        })
    }

    /// Semver order: a pre-release is older than its release.
    fn at_least(&self, min: &Self) -> bool {
        self.parts > min.parts || (self.parts == min.parts && !self.pre_release)
    }
}

/// The version rule of each CLI driver.
pub(super) struct AdapterVersions;

impl AdapterVersions {
    /// The oldest supported adapter version, its package and the command that updates it;
    /// `None` for an API driver. Claude and Codex: the latest releases when the CLI driver
    /// (#513, PR #554) was built. OpenCode: the release its policy was checked on (#632).
    fn minimum(driver: InstanceDriver) -> Option<(&'static str, &'static str, String)> {
        let npm = |package: &'static str| format!("npm install -g {package}");
        match driver {
            InstanceDriver::ClaudeCli => Some((
                "0.103.0",
                "@agentclientprotocol/claude-agent-acp",
                npm("@agentclientprotocol/claude-agent-acp"),
            )),
            InstanceDriver::CodexCli => Some((
                "2.6.0",
                "@agentclientprotocol/codex-acp",
                npm("@agentclientprotocol/codex-acp"),
            )),
            InstanceDriver::OpenCodeCli => {
                Some(("2.2.6", "opencode", "opencode upgrade".to_string()))
            }
            InstanceDriver::CursorCli
            | InstanceDriver::AnthropicApi
            | InstanceDriver::OpenAiApi
            | InstanceDriver::OpenRouterApi => None,
        }
    }

    /// Why `adapter` is too old for `driver`, or its version cannot be read.
    pub(super) fn check(
        driver: InstanceDriver,
        adapter: &Path,
        read: impl FnOnce(&Path) -> Result<String, String>,
    ) -> Result<(), String> {
        let Some((min_text, package, update)) = Self::minimum(driver) else {
            return Ok(());
        };
        let min = Version::parse(min_text).ok_or("bad minimum version")?;
        let name = adapter.file_name().map_or_else(
            || adapter.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        if name == OLD_CLAUDE_ADAPTER {
            return Err(format!(
                "could not read the version: `{OLD_CLAUDE_ADAPTER}` is the old name of `claude-agent-acp` and reports no version; install `{package}` {min_text} or later"
            ));
        }
        let unreadable = |why: String| {
            format!(
                "could not read the version of `{name}` ({}): {why}; install `{package}` {min_text} or later",
                adapter.display()
            )
        };
        let output = read(adapter).map_err(unreadable)?;
        let found = Version::parse(&output).ok_or_else(|| {
            let first: String = output
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(80)
                .collect();
            unreadable(format!("`--version` printed {first:?}"))
        })?;
        if !found.at_least(&min) {
            return Err(format!(
                "{name} {} is older than the supported {min_text}; update it: `{update}`",
                found.text
            ));
        }
        Ok(())
    }
}

/// `--version` answers per adapter path and modification time. A timeout or a failed
/// start is not kept, so the next check asks again.
pub(super) struct VersionCache(Mutex<BTreeMap<(PathBuf, SystemTime), Result<String, String>>>);

/// The cache of [`super::SystemHost`].
pub(super) static VERSIONS: VersionCache = VersionCache::new();

impl VersionCache {
    pub(super) const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    /// The output of `adapter --version`, or why it could not be read.
    pub(super) fn read(&self, adapter: &Path, timeout: Duration) -> Result<String, String> {
        let key = std::fs::metadata(adapter)
            .and_then(|meta| meta.modified())
            .ok()
            .map(|modified| (adapter.to_path_buf(), modified));
        if let Some(key) = &key
            && let Some(hit) = self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(key)
        {
            return hit.clone();
        }
        let (answer, keep) = Self::run(adapter, timeout);
        if keep && let Some(key) = key {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, answer.clone());
        }
        answer
    }

    /// Runs `adapter --version` with no stdin; `keep` is false for a timeout or a failed
    /// start.
    fn run(adapter: &Path, timeout: Duration) -> (Result<String, String>, bool) {
        let argv = [adapter.display().to_string(), "--version".to_string()];
        let run = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd: adapter.parent().unwrap_or(Path::new("/")),
            stdin: None,
            env: &[],
            timeout,
            max_stream_bytes: VERSION_OUTPUT_BYTES,
        });
        match run {
            Ok(output) if output.status.success() => (
                Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
                true,
            ),
            Ok(output) => (Err(format!("`--version` failed ({})", output.status)), true),
            Err(ProcessError::TimedOut) => (
                Err(format!(
                    "`--version` did not answer within {}s",
                    timeout.as_secs_f32()
                )),
                false,
            ),
            Err(err) => (Err(format!("`--version` did not start: {err}")), false),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn versions_parse_from_the_adapters_own_output() {
        assert_eq!(version("0.104.1\n").parts, (0, 104, 1));
        assert_eq!(
            version("@agentclientprotocol/codex-acp 2.6.0").parts,
            (2, 6, 0)
        );
        assert_eq!(version("codex-acp v0.16.0").text, "0.16.0");
        let pre = version("0.104.2-preview.1");
        assert!(pre.pre_release && pre.at_least(&version("0.104.1")));
        assert!(!pre.at_least(&version("0.104.2")));
        assert!(version("0.103.0").at_least(&version("0.103.0")));
        assert!(!version("0.99.9").at_least(&version("0.103.0")));
        for garbage in ["", "unknown", "1.2", "1.2.3.4", "a.b.c", "1..2", "-1.2.3"] {
            assert_eq!(Version::parse(garbage), None, "{garbage}");
        }
    }

    #[test]
    fn old_unreadable_and_renamed_adapters_are_refused_with_the_reason() {
        let claude = Path::new("/bin/claude-agent-acp");
        let check = |driver, path: &Path, out: Result<&str, &str>| {
            AdapterVersions::check(driver, path, |_| {
                out.map(str::to_string).map_err(str::to_string)
            })
        };
        let ok = InstanceDriver::ClaudeCli;
        assert_eq!(check(ok, claude, Ok("0.104.1\n")), Ok(()));
        let old = check(ok, claude, Ok("0.99.0")).unwrap_err();
        assert!(
            old.starts_with(
                "claude-agent-acp 0.99.0 is older than the supported 0.103.0; update it"
            ),
            "{old}"
        );
        let codex = Path::new("/bin/codex-acp");
        let old = check(InstanceDriver::CodexCli, codex, Ok("codex-acp 0.16.0")).unwrap_err();
        assert!(old.contains("older than the supported 2.6.0"), "{old}");
        let garbage = check(ok, claude, Ok("Usage: who knows")).unwrap_err();
        assert!(
            garbage.starts_with("could not read the version of `claude-agent-acp`")
                && garbage.contains("Usage: who knows"),
            "{garbage}"
        );
        let failed = check(ok, claude, Err("`--version` did not answer within 5s")).unwrap_err();
        assert!(failed.contains("did not answer"), "{failed}");
        let renamed = AdapterVersions::check(ok, Path::new("/bin/claude-code-acp"), |_| {
            panic!("the old adapter has no version flag and must not run")
        });
        let renamed = renamed.unwrap_err();
        assert!(
            renamed.contains("old name of `claude-agent-acp`"),
            "{renamed}"
        );
        assert_eq!(
            check(InstanceDriver::OpenAiApi, claude, Ok("0.0.1")),
            Ok(())
        );
    }

    /// A fake adapter: a shell script that answers `--version` with `body`.
    fn adapter(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn fake_adapters_answer_version_and_a_hang_times_out() {
        let dir = crate::scope::TestRepo::new("adapter-version");
        let cache = VersionCache::new();
        let short = Duration::from_millis(500);
        let read = |path: &Path| cache.read(path, short);
        let new = adapter(&dir, "claude-agent-acp", "echo 0.104.1");
        assert_eq!(
            AdapterVersions::check(InstanceDriver::ClaudeCli, &new, read),
            Ok(())
        );
        let old = adapter(
            &dir,
            "codex-acp",
            "echo '@agentclientprotocol/codex-acp 2.5.0'",
        );
        let reason = AdapterVersions::check(InstanceDriver::CodexCli, &old, read).unwrap_err();
        assert!(
            reason.contains("codex-acp 2.5.0 is older than the supported 2.6.0"),
            "{reason}"
        );
        let garbage = adapter(&dir, "garbage", "echo 'no idea'");
        let reason = AdapterVersions::check(InstanceDriver::ClaudeCli, &garbage, read).unwrap_err();
        assert!(reason.contains("could not read the version"), "{reason}");
        let hang = adapter(&dir, "hang", "sleep 30");
        let started = std::time::Instant::now();
        let reason = AdapterVersions::check(InstanceDriver::ClaudeCli, &hang, read).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(reason.contains("did not answer within 0.5s"), "{reason}");
    }

    #[test]
    fn answers_are_kept_per_path_and_modification_time() {
        let dir = crate::scope::TestRepo::new("adapter-version-cache");
        let count = dir.join("count");
        let path = adapter(
            &dir,
            "claude-agent-acp",
            &format!("echo run >> '{}'\necho 0.104.1", count.display()),
        );
        let cache = VersionCache::new();
        let runs = || {
            std::fs::read_to_string(&count)
                .unwrap_or_default()
                .lines()
                .count()
        };
        for _ in 0..3 {
            assert_eq!(
                cache.read(&path, VERSION_TIMEOUT).unwrap().trim(),
                "0.104.1"
            );
        }
        assert_eq!(runs(), 1);
        let later = SystemTime::now() + Duration::from_mins(1);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(
            cache.read(&path, VERSION_TIMEOUT).unwrap().trim(),
            "0.104.1"
        );
        assert_eq!(runs(), 2);
        let hang = adapter(
            &dir,
            "hang",
            &format!("echo run >> '{}'\nsleep 30", count.display()),
        );
        assert!(cache.read(&hang, Duration::from_millis(300)).is_err());
        assert!(cache.read(&hang, Duration::from_millis(300)).is_err());
        assert_eq!(runs(), 4, "a timeout is not kept");
    }
}
