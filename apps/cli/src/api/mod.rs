//! `connor api`: the approved public-API baseline (`connor-api.json`) and the drift from it.

pub(crate) mod semver;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use connor_backend::api::{ApiHelpers, BASELINE_FILE, ComponentDrift};
use connor_backend::check::CheckHelpers;
use connor_backend::scip::ScipIndex;

use super::{EXIT_FAILURE, EXIT_FINDINGS, Format, RootHelpers};

#[derive(Subcommand)]
pub enum ApiCommands {
    /// Approve the current public API: write every component's public items to
    /// `connor-api.json` at the repo root.
    Snapshot {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Print public items added, removed or changed since `connor-api.json`.
    /// Exits 0 = no drift, 1 = drift, 2 = no baseline or could not run.
    Diff {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// Output format.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// Rust semver breaks since a git baseline, by `cargo-semver-checks` (not bundled; never
    /// downloaded). Trusted repos only: it builds rustdoc for both commits, in the agent's
    /// sandbox. Exits 0 = no break, 1 = a change needs a major version, 2 = not checked
    /// (tool missing, repo untrusted, no baseline) or the tool failed.
    Semver {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// The git ref to compare with. Default: the last commit that changed
        /// `connor-api.json` (the approved snapshot).
        #[arg(long, value_name = "REF")]
        baseline: Option<String>,
        /// Output format.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// Propose `expose` lines: for each component, the items other components use today.
    Expose {
        /// Only these component folders. Default: every component that others use.
        components: Vec<String>,
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

impl ApiCommands {
    /// `--root`, whose settings the command reads.
    pub(crate) fn root(&self) -> Option<&Path> {
        match self {
            Self::Snapshot { root }
            | Self::Diff { root, .. }
            | Self::Semver { root, .. }
            | Self::Expose { root, .. } => root.as_deref(),
        }
    }
}

pub struct ApiCommand;

impl ApiCommand {
    pub fn execute(command: &ApiCommands) -> Result<ExitCode, String> {
        match command {
            ApiCommands::Snapshot { root } => Self::snapshot(root.as_deref()),
            ApiCommands::Diff { root, format } => Self::diff(root.as_deref(), *format),
            ApiCommands::Semver {
                root,
                baseline,
                format,
            } => Self::semver(root.as_deref(), baseline.as_deref(), *format),
            ApiCommands::Expose { components, root } => Self::expose(root.as_deref(), components),
        }
    }

    fn semver(
        root: Option<&Path>,
        baseline: Option<&str>,
        format: Format,
    ) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        crate::trust::TrustGate::ensure(&root)?;
        let result = semver::SemverRun::run(&root, baseline);
        let output = match format {
            Format::Text => result.text(),
            Format::Json => Self::json(&serde_json::json!({ "semver": result }))?,
        };
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(ExitCode::from(result.exit_code()))
    }

    fn snapshot(root: Option<&Path>) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        crate::trust::TrustGate::ensure(&root)?;
        let api = CheckHelpers::api_surface(&root, &ScipIndex::new()).map_err(|e| e.to_string())?;
        ApiHelpers::write(&root, &api).map_err(|e| e.to_string())?;
        let items: usize = api.components.values().map(Vec::len).sum();
        let _ = writeln!(
            std::io::stdout(),
            "wrote {BASELINE_FILE}: {items} public item(s) in {} component(s)",
            api.components.len()
        );
        Ok(ExitCode::SUCCESS)
    }

    fn json(value: &serde_json::Value) -> Result<String, String> {
        serde_json::to_string_pretty(value)
            .map(|text| text + "\n")
            .map_err(|e| e.to_string())
    }

    fn diff(root: Option<&Path>, format: Format) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        crate::trust::TrustGate::ensure(&root)?;
        let drift = CheckHelpers::api_drift(&root, &ScipIndex::new()).map_err(|e| e.to_string())?;
        let Some(drift) = drift else {
            let _ = writeln!(
                std::io::stderr(),
                "error: no {BASELINE_FILE}; run `connor api snapshot` to approve the current API"
            );
            return Ok(ExitCode::from(EXIT_FAILURE));
        };
        let output = match format {
            Format::Text => Self::text(&drift),
            Format::Json => {
                let value = serde_json::json!({ "baseline": BASELINE_FILE, "components": drift });
                Self::json(&value)?
            }
        };
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(if drift.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_FINDINGS)
        })
    }

    fn expose(root: Option<&Path>, only: &[String]) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        crate::trust::TrustGate::ensure(&root)?;
        let proposal =
            CheckHelpers::expose_proposal(&root, &ScipIndex::new()).map_err(|e| e.to_string())?;
        let mut out = String::new();
        for (folder, names) in &proposal {
            if only.is_empty() || only.iter().any(|o| o.trim_end_matches('/') == folder) {
                out.push_str(&format!("{folder}\n  expose {}\n", names.join(", ")));
            }
        }
        if out.is_empty() {
            out.push_str("no component is used by another component\n");
        }
        std::io::stdout()
            .write_all(out.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(ExitCode::SUCCESS)
    }

    fn text(drift: &[ComponentDrift]) -> String {
        if drift.is_empty() {
            return format!("public API matches {BASELINE_FILE}\n");
        }
        let mut out = String::new();
        for component in drift {
            out.push_str(&format!(
                "{}: {}: {}\n",
                component.component,
                component.bump.name(),
                component.summary()
            ));
            for item in &component.added {
                out.push_str(&format!(
                    "  + {} {} {}: {}\n",
                    item.path, item.kind, item.name, item.signature
                ));
            }
            for item in &component.removed {
                out.push_str(&format!(
                    "  - {} {} {}: {}\n",
                    item.path, item.kind, item.name, item.signature
                ));
                out.push_str(&Self::used_by(
                    component, &item.path, &item.kind, &item.name,
                ));
            }
            for change in &component.changed {
                out.push_str(&format!(
                    "  ~ {} {} {}\n      - {}\n      + {}\n",
                    change.path, change.kind, change.name, change.before, change.after
                ));
                out.push_str(&Self::used_by(
                    component,
                    &change.path,
                    &change.kind,
                    &change.name,
                ));
            }
        }
        out.push_str(&format!(
            "{} component(s) changed; approve with `connor api snapshot`\n",
            drift.len()
        ));
        out
    }

    /// `      used by: a, b` for an item that other components use; empty otherwise.
    fn used_by(component: &ComponentDrift, path: &str, kind: &str, name: &str) -> String {
        component
            .users
            .iter()
            .find(|u| u.path == path && u.kind == kind && u.name == name)
            .map_or(String::new(), |u| {
                format!("      used by: {}\n", u.components.join(", "))
            })
    }
}
