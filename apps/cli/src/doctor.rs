//! `connor doctor [--format text|json]`: what Connor needs from this machine and repo, in
//! one report, with the fix for each problem.
//!
//! Read only: it looks up programs and reads files. It writes no file, asks nothing,
//! downloads nothing and never changes the repo's trust. A check is `ok`, `warn` (Connor
//! works, with a limit) or `fail` (a capability Connor needs is missing).
//!
//! Exit codes: 0 = no `fail`, 1 = at least one `fail`, 2 = could not run.

#[path = "doctor_probes.rs"]
mod probes;
#[cfg(test)]
#[path = "doctor_tests.rs"]
mod tests;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use connor_backend::agent::Sandbox;
use connor_backend::scip::{Bundled, IndexLanguage, IndexerNeed, ScipTools};
use probes::{GhFacts, Probes, ProviderFacts, SandboxFacts, SettingsFacts};
use serde::Serialize;

use crate::chat::Out;
use crate::{EXIT_FINDINGS, Format, RootHelpers};

#[derive(clap::Args)]
pub(crate) struct DoctorArgs {
    /// Repo root. Default: git top-level of the current directory, else the current directory.
    #[arg(long)]
    pub(crate) root: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Ok,
    /// Connor works, with a limit the detail names.
    Warn,
    /// A capability Connor needs is missing.
    Fail,
}

/// One line of the report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Finding {
    /// `indexer`, `sandbox`, `git`, `gh`, `trust`, `settings` or `provider`.
    pub(crate) group: &'static str,
    pub(crate) name: String,
    pub(crate) status: Status,
    pub(crate) detail: String,
    /// What to run or do, best first; any one line is enough. Empty for `ok`.
    pub(crate) fix: Vec<String>,
}

impl Finding {
    fn ok(group: &'static str, name: &str, detail: String) -> Self {
        Self {
            group,
            name: name.to_string(),
            status: Status::Ok,
            detail,
            fix: Vec::new(),
        }
    }

    fn warn(group: &'static str, name: &str, detail: String) -> Self {
        Self {
            status: Status::Warn,
            ..Self::ok(group, name, detail)
        }
    }

    fn fail(group: &'static str, name: &str, detail: String) -> Self {
        Self {
            status: Status::Fail,
            ..Self::ok(group, name, detail)
        }
    }

    fn fix<const N: usize>(mut self, lines: [&str; N]) -> Self {
        self.fix.extend(lines.map(String::from));
        self
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub(crate) root: String,
    /// False when a check is `fail`.
    pub(crate) healthy: bool,
    pub(crate) checks: Vec<Finding>,
}

impl Report {
    fn new(root: &Path, checks: Vec<Finding>) -> Self {
        Self {
            root: root.display().to_string(),
            healthy: checks.iter().all(|c| c.status != Status::Fail),
            checks,
        }
    }

    fn count(&self, status: Status) -> usize {
        self.checks.iter().filter(|c| c.status == status).count()
    }

    pub(crate) fn text(&self) -> String {
        let mut out = format!("connor doctor: {}\n", self.root);
        for check in &self.checks {
            let mark = match check.status {
                Status::Ok => "ok  ",
                Status::Warn => "warn",
                Status::Fail => "FAIL",
            };
            out.push_str(&format!("{mark}  {}: {}\n", check.name, check.detail));
            for (at, line) in check.fix.iter().enumerate() {
                let label = if at == 0 { "fix:" } else { " or:" };
                out.push_str(&format!("        {label} {line}\n"));
            }
        }
        out.push_str(&format!(
            "{}: {} ok, {} warning(s), {} failure(s)\n",
            if self.healthy {
                "healthy"
            } else {
                "not healthy"
            },
            self.count(Status::Ok),
            self.count(Status::Warn),
            self.count(Status::Fail)
        ));
        out
    }
}

pub(crate) struct DoctorCommand;

impl DoctorCommand {
    pub(crate) fn execute(args: &DoctorArgs) -> Result<ExitCode, String> {
        let DoctorArgs { root, format } = args;
        let root = RootHelpers::resolve(root.as_deref())?;
        let report = Report::new(&root, Self::checks(&root));
        let output = match format {
            Format::Text => report.text(),
            Format::Json => serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?,
        };
        Out::line(output.trim_end());
        Ok(if report.healthy {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_FINDINGS)
        })
    }

    /// Every check of this machine and `root`, in report order.
    fn checks(root: &Path) -> Vec<Finding> {
        let mut out = Checks::indexers(&Probes::indexers(root));
        out.push(Checks::sandbox(&Probes::sandbox()));
        out.push(Checks::git(Probes::git(root).as_deref()));
        out.push(Checks::gh(&Probes::gh(root)));
        out.push(Checks::trust(Probes::trusted(root)));
        out.extend(Checks::settings(&Probes::settings(root)));
        out.extend(Checks::providers(&Probes::providers()));
        out
    }
}

/// Turns what the probes found into report lines. No I/O.
pub(crate) struct Checks;

impl Checks {
    pub(crate) fn indexers(needs: &[IndexerNeed]) -> Vec<Finding> {
        if needs.is_empty() {
            return vec![Finding::ok(
                "indexer",
                "indexers",
                "no Rust, TypeScript, Python or Go project here: nothing to index".to_string(),
            )];
        }
        needs.iter().map(Self::indexer).collect()
    }

    fn indexer(need: &IndexerNeed) -> Finding {
        let (name, program) = match need.language {
            IndexLanguage::Rust => ("indexer rust".to_string(), "rust-analyzer"),
            IndexLanguage::Typescript => (
                format!("indexer typescript ({})", need.project),
                "scip-typescript",
            ),
            IndexLanguage::Python => (format!("indexer python ({})", need.project), "scip-python"),
            IndexLanguage::Go => (format!("indexer go ({})", need.project), "scip-go"),
        };
        if let Some(path) = &need.program {
            let tool = need.language.pinned();
            let bundled = Bundled::store().is_some_and(|store| path.starts_with(store.root()));
            let fetched =
                ScipTools::global().is_some_and(|tools| path.starts_with(tools.store().root()));
            let detail = if bundled {
                format!(
                    "{program} {} at {} (bundled with connor)",
                    tool.version(),
                    path.display()
                )
            } else if fetched {
                format!(
                    "{program} {} at {} (fetched by Connor)",
                    tool.version(),
                    path.display()
                )
            } else {
                format!("{program} at {}", path.display())
            };
            return Finding::ok("indexer", &name, detail);
        }
        let reason = need
            .reason
            .clone()
            .unwrap_or_else(|| format!("{program} not found"));
        let language = need.language.name();
        if need.fix.skipped {
            let mut finding = Finding::warn(
                "indexer",
                &name,
                format!("{reason}: this code is not indexed and its rules are unverified"),
            );
            finding.fix.push(format!(
                "remove `--skip-index {language}` and `index.skip` in ~/.connor/settings.jsonc"
            ));
            return finding;
        }
        let mut finding = Finding::fail(
            "indexer",
            &name,
            format!("{reason}: `connor check` cannot verify this code (exit 2)"),
        );
        finding.fix.extend(need.fix.install.iter().cloned());
        if need.fix.fetchable {
            finding.fix.push("connor check --fetch-tools".to_string());
        }
        finding.fix.push(format!(
            "connor check --skip-index {language}   (skips this indexer on purpose)"
        ));
        finding.fix.extend(need.fix.hint.clone());
        finding
    }

    pub(crate) fn sandbox(facts: &SandboxFacts) -> Finding {
        const NAME: &str = "sandbox";
        const PROBE: &str = "bwrap --ro-bind / / --dev /dev --proc /proc --die-with-parent -- true";
        let SandboxFacts {
            os,
            off,
            detected,
            bwrap_installed,
            apparmor_restricts_userns,
            userns_clone_off,
        } = facts;
        if *off {
            return Finding::warn(
                NAME,
                NAME,
                "off (CONNOR_SANDBOX): agent commands run without an OS sandbox".to_string(),
            )
            .fix(["unset CONNOR_SANDBOX"]);
        }
        match (detected, *os) {
            (Sandbox::Seatbelt, _) => Finding::ok(
                NAME,
                NAME,
                "macOS Seatbelt (/usr/bin/sandbox-exec)".to_string(),
            ),
            (Sandbox::Bubblewrap, _) => Finding::ok(
                NAME,
                NAME,
                "bubblewrap (bwrap); user namespaces work".to_string(),
            ),
            (Sandbox::None, "macos") => Finding::fail(
                NAME,
                NAME,
                "/usr/bin/sandbox-exec not found: agent commands would run without an OS sandbox"
                    .to_string(),
            )
            .fix(["restore /usr/bin/sandbox-exec (it is part of macOS)"]),
            (Sandbox::None, "linux") if !bwrap_installed => Finding::fail(
                NAME,
                NAME,
                "bubblewrap (bwrap) is not installed: agent commands would run without an OS sandbox"
                    .to_string(),
            )
            .fix([
                "sudo apt install bubblewrap",
                "sudo dnf install bubblewrap",
            ]),
            (Sandbox::None, "linux") if *apparmor_restricts_userns => Finding::fail(
                NAME,
                NAME,
                "bwrap is installed, but AppArmor blocks unprivileged user namespaces (kernel.apparmor_restrict_unprivileged_userns=1, the Ubuntu 24.04 default)"
                    .to_string(),
            )
            .fix([
                "sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0",
                "add an AppArmor profile that gives bwrap `userns` (docs/troubleshooting.md)",
            ]),
            (Sandbox::None, "linux") if *userns_clone_off => Finding::fail(
                NAME,
                NAME,
                "bwrap is installed, but unprivileged user namespaces are off (kernel.unprivileged_userns_clone=0)"
                    .to_string(),
            )
            .fix(["sudo sysctl kernel.unprivileged_userns_clone=1"]),
            (Sandbox::None, "linux") => Finding::fail(
                NAME,
                NAME,
                "bwrap is installed but cannot run: agent commands would run without an OS sandbox"
                    .to_string(),
            )
            .fix([PROBE, "see docs/troubleshooting.md, \"Commands run without a sandbox\""]),
            (Sandbox::None, other) => Finding::fail(
                NAME,
                NAME,
                format!("Connor has no OS sandbox for `{other}`"),
            )
            .fix(["run Connor on macOS or Linux"]),
        }
    }

    /// `version`: what `git --version` printed.
    pub(crate) fn git(version: Option<&str>) -> Finding {
        match version {
            Some(version) => Finding::ok("git", "git", version.to_string()),
            None => Finding::fail(
                "git",
                "git",
                "git not found on PATH: Connor needs it for thread worktrees, diffs and the repo root"
                    .to_string(),
            )
            .fix(if cfg!(target_os = "macos") {
                ["xcode-select --install", "brew install git"]
            } else {
                ["sudo apt install git", "sudo dnf install git"]
            }),
        }
    }

    pub(crate) fn gh(facts: &GhFacts) -> Finding {
        const LIMIT: &str =
            "GitHub features are off (`connor chat --issue`, `/issue`, pull requests)";
        match facts {
            GhFacts::Missing { named: Some(path) } => Finding::warn(
                "gh",
                "gh",
                format!("CONNOR_GH names `{path}`, which is not a file: {LIMIT}"),
            )
            .fix([
                "unset CONNOR_GH",
                "set CONNOR_GH to the path of the gh program",
            ]),
            GhFacts::Missing { named: None } => {
                Finding::warn("gh", "gh", format!("gh not found on PATH: {LIMIT}")).fix(
                    if cfg!(target_os = "macos") {
                        ["brew install gh", "see https://cli.github.com"]
                    } else {
                        ["sudo apt install gh", "see https://cli.github.com"]
                    },
                )
            }
            GhFacts::Found {
                program,
                logged_in: true,
            } => Finding::ok(
                "gh",
                "gh",
                format!("{program}; a token is set (not checked online)"),
            ),
            GhFacts::Found {
                program,
                logged_in: false,
            } => Finding::warn("gh", "gh", format!("{program}; not logged in: {LIMIT}"))
                .fix(["gh auth login"]),
        }
    }

    pub(crate) fn trust(trusted: bool) -> Finding {
        if trusted {
            return Finding::ok("trust", "repo trust", "trusted".to_string());
        }
        Finding::warn(
            "trust",
            "repo trust",
            "not trusted: Connor runs no code from this repo (indexers of its toolchain, hooks, checks, MCP servers, worktree scripts)"
                .to_string(),
        )
        .fix([
            "connor check   (in a terminal; answer the trust prompt)",
            "connor check --trust   (this run only)",
            "CONNOR_TRUST_REPO=1   (CI)",
        ])
    }

    pub(crate) fn settings(facts: &SettingsFacts) -> Vec<Finding> {
        const NAME: &str = "settings";
        let SettingsFacts {
            loaded,
            broken_shared,
            unknown_skip,
        } = facts;
        let mut out = vec![match loaded {
            Ok(files) if files.is_empty() => Finding::ok(
                NAME,
                NAME,
                "no settings file: built-in defaults and CONNOR_* variables".to_string(),
            ),
            Ok(files) => Finding::ok(NAME, NAME, format!("valid: {}", files.join(", "))),
            Err(reason) => Finding::fail(
                NAME,
                NAME,
                format!("{reason}: every other `connor` command stops with exit 2"),
            )
            .fix([
                "correct the JSONC in the file named above, or remove the file",
                "connor config show --origin   (prints each value and its file)",
            ]),
        }];
        if let Some(file) = broken_shared {
            out.push(
                Finding::warn(
                    NAME,
                    "settings (.connor.jsonc)",
                    format!("{file} is not valid JSONC: its settings are not read"),
                )
                .fix(["connor check   (reports the line)"]),
            );
        }
        for name in unknown_skip {
            out.push(
                Finding::warn(
                    NAME,
                    "settings (index.skip)",
                    format!("`index.skip` names `{name}`, which is not an indexer"),
                )
                .fix(["use `typescript` or `rust` in ~/.connor/settings.jsonc"]),
            );
        }
        out
    }

    pub(crate) fn providers(facts: &ProviderFacts) -> Vec<Finding> {
        const GROUP: &str = "provider";
        let ProviderFacts {
            keys,
            file,
            instances,
        } = facts;
        let mut out = Vec::new();
        let mut usable = false;
        for key in keys {
            usable |= key.set;
            let name = format!("provider {}", key.provider);
            out.push(if key.set {
                Finding::ok(GROUP, &name, format!("{} is set", key.var))
            } else {
                Finding::ok(GROUP, &name, format!("{} is not set", key.var))
            });
        }
        match instances {
            Err(reason) => out.push(
                Finding::fail(
                    GROUP,
                    "provider instances",
                    format!("{reason}: `connor providers`, `connor chat` and `connor serve` cannot read it"),
                )
                .fix([
                    &format!("correct the JSONC in {file}, or remove the file"),
                    "see docs/agent.md, \"CLI instances\"",
                ]),
            ),
            Ok(list) => {
                for instance in list {
                    usable |= instance.available;
                    let name = format!("provider instance {}", instance.label);
                    out.push(if instance.available {
                        Finding::ok(GROUP, &name, instance.detail.clone())
                    } else {
                        Finding::warn(GROUP, &name, format!("unavailable: {}", instance.detail))
                            .fix([&format!(
                                "do what the line above says, or remove the instance from {file}"
                            )])
                    });
                }
            }
        }
        if !usable {
            let vars: Vec<&str> = keys.iter().map(|k| k.var.as_str()).collect();
            out.push(
                Finding::warn(
                    GROUP,
                    "model",
                    "no API key and no CLI instance: `connor check` and `connor init` work; the agent (`connor chat`, `connor tui`, the web agent panel) does not"
                        .to_string(),
                )
                .fix([
                    &format!("export {}=<key>   (or {})", vars.first().copied().unwrap_or("ANTHROPIC_API_KEY"), vars.iter().skip(1).copied().collect::<Vec<_>>().join(", ")),
                    "connor init   (in a terminal: offers the Claude, Codex and OpenCode CLIs it finds)",
                ]),
            );
        }
        out
    }
}
