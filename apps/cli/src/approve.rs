//! `connor approve`: the owner's review of component descriptions against the code facts.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use connor_backend::check::CheckHelpers;
use connor_backend::scip::ScipIndex;

use super::{EXIT_FAILURE, RootHelpers};

#[derive(clap::Args)]
pub struct ApproveArgs {
    /// Component folders to approve.
    pub components: Vec<String>,
    /// Approve every component.
    #[arg(long, conflicts_with = "components")]
    pub all: bool,
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long)]
    pub root: Option<PathBuf>,
}

pub struct ApproveCommand;

impl ApproveCommand {
    /// Stores the current facts fingerprint and facts list of each component and sets
    /// `status: approved`. Prints what changed since the last approval.
    pub fn execute(args: &ApproveArgs) -> Result<ExitCode, String> {
        let ApproveArgs {
            components,
            all,
            root,
        } = args;
        if components.is_empty() && !*all {
            let _ = writeln!(
                std::io::stderr(),
                "error: name the components to approve, or pass --all"
            );
            return Ok(ExitCode::from(EXIT_FAILURE));
        }
        let root = RootHelpers::resolve(root.as_deref())?;
        crate::trust::TrustGate::ensure(&root)?;
        let approvals = CheckHelpers::approve(&root, &ScipIndex::new(), components)
            .map_err(|e| e.to_string())?;
        let mut out = std::io::stdout();
        for approval in &approvals {
            let what = match approval.changes.as_deref() {
                None => "first approval".to_string(),
                Some("") => "no change since the last approval".to_string(),
                Some(changes) => format!("since the last approval: {changes}"),
            };
            let _ = writeln!(out, "approved {} ({what})", approval.folder);
        }
        let _ = writeln!(out, "{} component(s) approved", approvals.len());
        Ok(ExitCode::SUCCESS)
    }
}
