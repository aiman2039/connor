//! `connor trace`: runtime edges between components from a `tracing` JSON-lines trace, and
//! the replay of such a log against a `machine` block.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use connor_backend::check::{
    CheckHelpers, TraceFields, TraceVerifier, TraceVerifyInput, TraceVerifyReport,
};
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
    /// Replay a JSON-lines log against a `machine` block (flat or `compose`): report the
    /// first step of each stream the machine does not allow, with its line, and check the
    /// `always` / `eventually` properties of a composition. A record needs `event`; it may
    /// have `machine`, `from`, `to` and `instance` (looked up in `fields`, at the top
    /// level, then in `span`). See "Trace verify" in docs/check.md.
    Verify {
        /// The log file (at most 50 MB).
        file: PathBuf,
        /// `<name>` or `<folder>.<name>` of the machine or composition. Default: each
        /// record names its machine in its `machine` field.
        #[arg(long)]
        machine: Option<String>,
        /// A field name of the log, as `<key>=<field>` (keys: machine, event, from, to,
        /// instance, vars); a dotted field is a path (`span.thread_id`). Repeatable.
        #[arg(long = "field", value_name = "KEY=FIELD")]
        fields: Vec<String>,
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// Output format.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
}

impl TraceCommands {
    /// `--root`, whose settings the command reads.
    pub(crate) fn root(&self) -> Option<&Path> {
        match self {
            Self::Import { root, .. } | Self::Verify { root, .. } => root.as_deref(),
        }
    }
}

pub struct TraceCommand;

impl TraceCommand {
    pub fn execute(command: &TraceCommands) -> Result<ExitCode, String> {
        match command {
            TraceCommands::Import { file, root, format } => {
                Self::import(file, root.as_deref(), *format)
            }
            TraceCommands::Verify {
                file,
                machine,
                fields,
                root,
                format,
            } => Self::verify(file, machine.as_deref(), fields, root.as_deref(), *format),
        }
    }

    fn verify(
        file: &Path,
        machine: Option<&str>,
        mappings: &[String],
        root: Option<&Path>,
        format: Format,
    ) -> Result<ExitCode, String> {
        let mut fields = TraceFields::default();
        for mapping in mappings {
            fields.map(mapping)?;
        }
        let root = RootHelpers::resolve(root)?;
        let set = CheckHelpers::specs(&root).map_err(|err| err.to_string())?;
        let reader = std::fs::File::open(file)
            .map_err(|err| format!("cannot open `{}`: {err}", file.display()))?;
        let report = TraceVerifier::verify(TraceVerifyInput {
            specs: &set.specs,
            reader,
            max_bytes: MAX_TRACE_BYTES,
            machine,
            fields: &fields,
        })?;
        let output = match format {
            Format::Text => Self::verify_text(&file.display().to_string(), &report),
            Format::Json => {
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())? + "\n"
            }
        };
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(if report.failed() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        })
    }

    /// `run.jsonl:12: a.run: ...` per break, one line per stream that holds, and a total.
    fn verify_text(file: &str, report: &TraceVerifyReport) -> String {
        let mut out = String::new();
        for stream in &report.streams {
            let name = match &stream.instance {
                Some(instance) => format!("{} ({instance})", stream.machine),
                None => stream.machine.clone(),
            };
            match &stream.broken {
                Some(b) => out.push_str(&format!("{file}:{}: {name}: {}\n", b.line, b.message)),
                None => out.push_str(&format!(
                    "{name}: {} step(s) in {} run(s) ok\n",
                    stream.steps, stream.runs
                )),
            }
        }
        if !report.unknown.is_empty() {
            out.push_str(&format!(
                "no `machine` block named: {}\n",
                report.unknown.join(", ")
            ));
        }
        let broken = report.streams.iter().filter(|s| s.broken.is_some()).count();
        out.push_str(&format!(
            "{} stream(s), {broken} broken; {} line(s), {} skipped\n",
            report.streams.len(),
            report.lines,
            report.skipped
        ));
        out
    }

    fn import(file: &Path, root: Option<&Path>, format: Format) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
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
