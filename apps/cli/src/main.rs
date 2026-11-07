#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test assertions may panic"))]
//! `connor` command-line interface.
//!
//! Exit codes: 0 = no findings, 1 = findings, 2 = the check could not run.

mod render;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::{Parser, Subcommand, ValueEnum};
use connor_backend::check::CheckHelpers;
use connor_backend::scip::ScipIndex;
use render::RenderHelpers;

#[derive(Parser)]
#[command(name = "connor", version, about = "Connor scoped agent harness")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Check the repo against Connor's component rules. Exits 1 on any finding.
    Check(CheckArgs),
}

#[derive(clap::Args)]
struct CheckArgs {
    /// Repo root. Default: git top-level of the current directory, else the current directory.
    #[arg(long)]
    root: Option<PathBuf>,
    /// Output format.
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

const EXIT_FINDINGS: u8 = 1;
const EXIT_FAILURE: u8 = 2;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Check(args) => CheckCommand::run(&args),
    }
}

struct CheckCommand;

impl CheckCommand {
    fn run(args: &CheckArgs) -> ExitCode {
        match Self::execute(args) {
            Ok(code) => code,
            Err(reason) => {
                let _ = writeln!(std::io::stderr(), "error: {reason}");
                ExitCode::from(EXIT_FAILURE)
            }
        }
    }

    fn execute(args: &CheckArgs) -> Result<ExitCode, String> {
        let CheckArgs { root, format } = args;
        let root = Self::resolve_root(root.as_deref())?;
        let report = CheckHelpers::run(&root, &ScipIndex::new()).map_err(|err| err.to_string())?;
        let output = match format {
            Format::Text => RenderHelpers::text(&report),
            Format::Json => RenderHelpers::json(&report).map_err(|err| err.to_string())?,
        };
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(if report.diagnostics.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_FINDINGS)
        })
    }

    fn resolve_root(root: Option<&Path>) -> Result<PathBuf, String> {
        let root = match root {
            Some(root) => root.to_path_buf(),
            None => Self::default_root()?,
        };
        if !root.is_dir() {
            return Err(format!("root `{}` is not a directory", root.display()));
        }
        Ok(root)
    }

    fn default_root() -> Result<PathBuf, String> {
        let cwd = std::env::current_dir()
            .map_err(|err| format!("cannot read current directory: {err}"))?;
        let toplevel = Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(&cwd)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
        Ok(toplevel.unwrap_or(cwd))
    }
}
