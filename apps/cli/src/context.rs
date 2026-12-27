//! `connor context <folder>`: prints the Scope Context Pack of a component folder, so an
//! external agent or a prompt can pull the same context a thread starts with.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use connor_backend::agent::{PackBudget, ScopePack};
use connor_backend::scope::ScopeHelpers;

use super::RootHelpers;

#[derive(Args)]
pub struct ContextArgs {
    /// Component folder (repo-relative), or `.` for the repository root.
    pub folder: String,
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long)]
    pub root: Option<PathBuf>,
}

pub struct ContextCommand;

impl ContextCommand {
    pub fn execute(args: &ContextArgs) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(args.root.as_deref())?;
        let raw = args.folder.trim();
        if raw.is_empty() {
            return Err("name a component folder, or `.` for the repository root".to_string());
        }
        ScopeHelpers::check_folder_in_repo(&root, raw).map_err(|err| err.to_string())?;
        let folder = ScopeHelpers::normalize_rel_folder(raw);
        if !root.join(&folder).is_dir() {
            return Err(format!(
                "folder `{raw}` does not exist in {}",
                root.display()
            ));
        }
        let pack = ScopePack::build(&root, &folder, PackBudget::DEFAULT).ok_or_else(|| {
            format!(
                "no readable components in `{}` (no `.connor.jsonc` found or spec files cannot be read); run `connor init` first",
                root.display()
            )
        })?;
        std::io::stdout()
            .write_all(pack.text().as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        let _ = writeln!(std::io::stdout());
        Ok(ExitCode::SUCCESS)
    }
}
