//! `connor api`: the approved public-API baseline (`connor-api.json`) and the drift from it,
//! and the HTTP wire snapshot (`connor-wire.json`) with its breaking changes.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use connor_backend::api::{
    ApiHelpers, BASELINE_FILE, ComponentDrift, WIRE_FILE, WireChange, WireHelpers,
};
use connor_backend::check::CheckHelpers;
use connor_backend::scip::ScipIndex;

use super::{EXIT_FAILURE, EXIT_FINDINGS, Format, RootHelpers};

#[derive(Subcommand)]
pub enum ApiCommands {
    /// Approve the current public API: write every component's public items to
    /// `connor-api.json` at the repo root, and refresh `connor-wire.json` when it exists.
    Snapshot {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// Only the HTTP wire snapshot (`connor-wire.json`): reads TypeScript type
        /// declarations, builds no index and runs no repo code.
        #[arg(long)]
        wire: bool,
        /// With `--wire`: a repo-relative file glob (`*` in the file name only) of the
        /// type declarations, e.g. `apps/frontend/src/api/generated-*.ts`. Repeatable.
        /// Default: the sources already in `connor-wire.json`.
        #[arg(long = "wire-source", requires = "wire")]
        wire_source: Vec<String>,
        /// With `--wire`: a name pattern (`*` = any text) of the request body types, e.g.
        /// `*Body`. Repeatable. Default: the patterns already in `connor-wire.json`.
        #[arg(long = "wire-request", requires = "wire")]
        wire_request: Vec<String>,
    },
    /// Print public items added, removed or changed since `connor-api.json`, and the
    /// HTTP wire changes since `connor-wire.json` when it exists (breaking = major).
    /// Exits 0 = no drift, 1 = drift, 2 = no baseline or could not run.
    Diff {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// Output format.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Only the HTTP wire changes since `connor-wire.json`: builds no index and runs
        /// no repo code.
        #[arg(long)]
        wire: bool,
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

pub struct ApiCommand;

impl ApiCommand {
    pub fn execute(command: &ApiCommands) -> Result<ExitCode, String> {
        match command {
            ApiCommands::Snapshot {
                root,
                wire: true,
                wire_source,
                wire_request,
            } => Self::wire_snapshot(root.as_deref(), wire_source, wire_request),
            ApiCommands::Snapshot { root, .. } => Self::snapshot(root.as_deref()),
            ApiCommands::Diff {
                root,
                format,
                wire: true,
            } => Self::wire_diff(root.as_deref(), *format),
            ApiCommands::Diff { root, format, .. } => Self::diff(root.as_deref(), *format),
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
        let result = crate::semver::SemverRun::run(&root, baseline);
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
        if WireHelpers::read(&root)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            Self::wire_snapshot(Some(&root), &[], &[])?;
        }
        Ok(ExitCode::SUCCESS)
    }

    /// Writes `connor-wire.json` from the current type declarations.
    fn wire_snapshot(
        root: Option<&Path>,
        sources: &[String],
        requests: &[String],
    ) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        let old = WireHelpers::read(&root).map_err(|e| e.to_string())?;
        let pick = |given: &[String], stored: Option<&Vec<String>>| {
            if given.is_empty() {
                stored.cloned().unwrap_or_default()
            } else {
                given.to_vec()
            }
        };
        let sources = pick(sources, old.as_ref().map(|o| &o.sources));
        let requests = pick(requests, old.as_ref().map(|o| &o.requests));
        if sources.is_empty() {
            return Err(format!(
                "no {WIRE_FILE} yet: name the type declarations with `--wire-source <glob>`"
            ));
        }
        let current =
            WireHelpers::current(&root, &sources, &requests).map_err(|e| e.to_string())?;
        WireHelpers::write(&root, &current).map_err(|e| e.to_string())?;
        let _ = writeln!(
            std::io::stdout(),
            "wrote {WIRE_FILE}: {} type(s) from {}",
            current.defs.len(),
            sources.join(", ")
        );
        Ok(ExitCode::SUCCESS)
    }

    /// The wire changes since `connor-wire.json`; `None` when there is no snapshot.
    fn wire_changes(root: &Path) -> Result<Option<Vec<WireChange>>, String> {
        let Some(snapshot) = WireHelpers::read(root).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let current = WireHelpers::current(root, &snapshot.sources, &snapshot.requests)
            .map_err(|e| e.to_string())?;
        Ok(Some(WireHelpers::diff(&snapshot, &current)))
    }

    fn wire_diff(root: Option<&Path>, format: Format) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        let Some(changes) = Self::wire_changes(&root)? else {
            let _ = writeln!(
                std::io::stderr(),
                "error: no {WIRE_FILE}; run `connor api snapshot --wire --wire-source <glob>` first"
            );
            return Ok(ExitCode::from(EXIT_FAILURE));
        };
        let output = match format {
            Format::Text => Self::wire_text(&changes),
            Format::Json => Self::json(&serde_json::json!({ "wire": Self::wire_json(&changes) }))?,
        };
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(if changes.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_FINDINGS)
        })
    }

    fn wire_json(changes: &[WireChange]) -> serde_json::Value {
        serde_json::json!({
            "snapshot": WIRE_FILE,
            "bump": WireHelpers::bump(changes),
            "changes": changes,
        })
    }

    fn json(value: &serde_json::Value) -> Result<String, String> {
        serde_json::to_string_pretty(value)
            .map(|text| text + "\n")
            .map_err(|e| e.to_string())
    }

    /// `wire: major: 1 breaking, 2 additive` and one line per change (`!` breaking,
    /// `+` additive).
    fn wire_text(changes: &[WireChange]) -> String {
        let Some(bump) = WireHelpers::bump(changes) else {
            return format!("HTTP wire types match {WIRE_FILE}\n");
        };
        let breaking = changes
            .iter()
            .filter(|c| c.bump == connor_backend::api::Bump::Major)
            .count();
        let mut out = format!(
            "wire: {}: {breaking} breaking, {} additive\n",
            bump.name(),
            changes.len() - breaking
        );
        for change in changes {
            let mark = if change.bump == connor_backend::api::Bump::Major {
                '!'
            } else {
                '+'
            };
            out.push_str(&format!(
                "  {mark} {} {}: {}\n",
                change.direction.name(),
                change.path,
                change.change
            ));
        }
        out.push_str("approve with `connor api snapshot --wire`\n");
        out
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
        let wire = Self::wire_changes(&root)?;
        let output = match format {
            Format::Text => {
                let mut out = Self::text(&drift);
                if let Some(changes) = &wire {
                    out.push_str(&Self::wire_text(changes));
                }
                out
            }
            Format::Json => {
                let mut value =
                    serde_json::json!({ "baseline": BASELINE_FILE, "components": drift });
                if let Some(changes) = &wire {
                    value["wire"] = Self::wire_json(changes);
                }
                Self::json(&value)?
            }
        };
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(if drift.is_empty() && wire.is_none_or(|c| c.is_empty()) {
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
