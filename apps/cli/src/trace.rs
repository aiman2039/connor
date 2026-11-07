//! `connor trace`: runtime edges between components from a `tracing` JSON-lines trace.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;
use connor_backend::runtime::{ImportInput, MAX_TRACE_BYTES, RuntimeHelpers, RuntimeReport};

use super::{Format, RootHelpers};

#[derive(Subcommand)]
pub enum TraceCommands {
    /// Read a JSON-lines trace (`tracing_subscriber::fmt().json().with_span_list(true)`,
    /// best with `.with_file(true)`) and print the calls observed between components.
    Import {
        /// The trace file (at most 50 MB).
        file: PathBuf,
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// Output format.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
}

pub struct TraceCommand;

impl TraceCommand {
    pub fn execute(command: &TraceCommands) -> Result<ExitCode, String> {
        let TraceCommands::Import { file, root, format } = command;
        let root = RootHelpers::resolve(root.as_deref())?;
        let reader = std::fs::File::open(file)
            .map_err(|err| format!("cannot open `{}`: {err}", file.display()))?;
        let report = RuntimeHelpers::import(ImportInput {
            workspace_root: &root,
            reader,
            max_bytes: MAX_TRACE_BYTES,
        })
        .map_err(|err| err.to_string())?;
        let output = match format {
            Format::Text => Self::text(&report),
            Format::Json => {
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())? + "\n"
            }
        };
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(ExitCode::SUCCESS)
    }

    fn text(report: &RuntimeReport) -> String {
        let RuntimeReport {
            edges,
            unmapped,
            records,
            skipped,
        } = report;
        let mut out = String::new();
        if !edges.is_empty() {
            let from_w = edges.iter().map(|e| e.from.len()).max().unwrap_or(0).max(4);
            let to_w = edges.iter().map(|e| e.to.len()).max().unwrap_or(0).max(2);
            out.push_str(&format!(
                "{:from_w$}  {:to_w$}  {:>5}  EXAMPLES\n",
                "FROM", "TO", "COUNT"
            ));
            for edge in edges {
                out.push_str(&format!(
                    "{:from_w$}  {:to_w$}  {:>5}  {}\n",
                    edge.from,
                    edge.to,
                    edge.count,
                    edge.examples.join(", ")
                ));
            }
        }
        out.push_str(&format!(
            "{} runtime edge(s) from {records} record(s); {unmapped} unmapped, {skipped} skipped\n",
            edges.len()
        ));
        out
    }
}
