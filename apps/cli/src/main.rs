#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test assertions may panic"))]
//! `connor` command-line interface.
//!
//! Exit codes:
//! `check`: 0 = no findings, 1 = findings, 2 = could not run, or ran without error findings
//! but some code was not indexed because its indexer is not installed (those rules are
//! unverified, never passing; the warnings name the fix).
//! `check --fix`: 0 = no findings left, 1 = findings left, 2 = could not run.
//! `check --fix --dry-run`: 0 = nothing to fix and no findings, 1 = otherwise.
//! `check --explain <CODE>`: 0 = page printed, 2 = unknown code.
//! `check --mutants`: 0 = every mutant tested (C0038 is a warning), 2 = not checked (an
//! untrusted repo, no `cargo-mutants` or `stryker`), partial (time limit, a missing tool for
//! some runs) or could not run.
//! `check --baseline` / `--new-since`: 0 = no new findings, 1 = new findings, 2 = could not run.
//! `chat`: 0 = ok, 2 = could not run.
//! `tui`: 0 = ok, 2 = could not run.
//! `acp`: 0 = the editor closed the connection, 2 = could not run.
//! `providers`: 0 = listed, 2 = the instances file is not valid.
//! `init`: 0 = ok (remaining findings and code that was not indexed are printed as next
//! steps), 2 = could not run.
//! `init --auto`: 0 = `connor check` passes at the end (warnings may be left), 1 = error
//! findings are left (listed with their `--explain` hint), 2 = could not run.
//! `api diff`: 0 = no drift, 1 = drift, 2 = no baseline or could not run.
//! `trace import`: 0 = ok, 2 = could not run.
//! `trace verify`: 0 = every stream follows its machine, 1 = a step breaks it, 2 = could
//! not run.
//! `approve`: 0 = approved, 2 = no component named or could not run.
//! `hooks install` / `hooks uninstall`: 0 = ok, 2 = refused (a hook Connor did not write,
//! an untrusted repo) or could not run.
//! `config show`: 0 = printed, 2 = a settings file is not valid.
//! `usage`: 0 = printed, 2 = could not run.
//! `state list`: 0 = printed. `state remove`: 0 = removed, 2 = refused or could not run.
//! `worktree list`: 0 = printed. `worktree clean`: 0 = ok, 2 = one could not be removed, or
//! could not run.
//! `doctor`: 0 = healthy (warnings may be left), 1 = a needed capability is missing,
//! 2 = could not run. It also runs when a settings file is not valid, and reports it.
//! Every other command: 2 when `~/.connor/settings.managed.jsonc`, `~/.connor/settings.jsonc` or
//! `.connor/settings.local.jsonc` is not valid JSONC.

mod agents_setup;
mod analysis;
mod api;
mod approve;
mod auto;
mod baseline;
mod chat;
mod config;
mod context;
mod contracts;
mod doctor;
mod help;
mod hooks;
mod init_auto;
mod init_preview;
mod init_report;
mod init_run;
mod init_steer;
mod instance;
mod memory;
mod model;
mod mutants;
mod notify;
mod render;
mod state;
mod tools;
mod trace;
mod trust;
mod tui;
mod usage;
mod worktree;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use api::{ApiCommand, ApiCommands};
use approve::{ApproveArgs, ApproveCommand};
use baseline::{BaselineRun, BaselineSource};
use chat::{ChatArgs, ChatCommand};
use clap::{Parser, Subcommand, ValueEnum};
use config::{ConfigCommand, ConfigCommands};
use connor_backend::acp::{AcpServer, AcpServerInput};
use connor_backend::agent::HookHelpers;
use connor_backend::agent::{RunMachine, ThreadStore};
use connor_backend::check::{
    CheckHelpers, CheckMode, CheckOptions, CheckReport, Code, EvidenceMode, Verdict,
};
use connor_backend::fix::{FixHelpers, FixOptions};
use connor_backend::init::InitHelpers;
use connor_backend::llm::{DefaultProvider, ModelSettings, Provider};
use connor_backend::scip::ScipIndex;
use connor_backend::scope::RepoTrust;
use connor_backend::spec::{MermaidHelpers, MermaidVerdicts, SpecDate};
use context::{ContextArgs, ContextCommand};
use doctor::{DoctorArgs, DoctorCommand};
use hooks::{HooksCommand, HooksCommands};
use memory::{MemoryCommand, MemoryCommands};
use render::sarif::SarifHelpers;
use render::{FixView, RenderHelpers};
use state::{SessionData, StateCommand, StateCommands};
use trace::{TraceCommand, TraceCommands};
use trust::TrustGate;
use tui::{TuiArgs, TuiCommand};
use usage::{UsageArgs, UsageCommand};
use worktree::{WorktreeCommand, WorktreeCommands};

#[derive(Parser)]
#[command(
    name = "connor",
    version,
    about = "Connor scoped agent harness",
    arg_required_else_help = true,
    styles = help::styles(),
    override_help = help::overview()
)]
struct Cli {
    /// Trust the repo for this run only and do not ask (CI). `CONNOR_TRUST_REPO=1` does
    /// the same. Without trust, Connor runs no code from the repo.
    #[arg(long, global = true)]
    trust: bool,
    /// Fetch the pinned indexers (rust-analyzer, scip-typescript) into `~/.connor/tools`
    /// when the code needs one that is missing, without asking. `tools.fetch: on` in `~/.connor/settings.jsonc` does the
    /// same; without either, only a terminal prompt fetches.
    #[arg(long, global = true)]
    fetch_tools: bool,
    /// Do not run the indexer of this language (`typescript`, `rust`, `python`, `go`;
    /// repeatable). Its
    /// components are reported as not indexed and their rules as unverified, never as
    /// passing; nothing is asked or fetched. `index.skip` in `~/.connor/settings.jsonc`
    /// does the same.
    #[arg(long = "skip-index", global = true, value_name = "LANGUAGE", value_parser = ["typescript", "rust", "python", "go"])]
    skip_index: Vec<String>,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Check the repo against Connor's component rules, stage by stage. Exits 1 on any finding.
    Check(CheckArgs),
    /// Work with Connor's agent in one scoped folder. Writes outside the scope ask first.
    Chat(Box<ChatArgs>),
    /// Full-screen terminal UI: thread tree, transcript, permission prompts, context view.
    Tui(Box<TuiArgs>),
    /// Print the Scope Context Pack of a component folder (its spec, child components,
    /// code edges, public API and findings) for an external agent or prompt.
    Context(ContextArgs),
    /// Run as an Agent Client Protocol agent on stdin/stdout, for editors such as Zed.
    /// Model settings come from CONNOR_PROVIDER, CONNOR_MODEL, CONNOR_EFFORT and the
    /// provider API key. Logs go to stderr.
    Acp(AcpArgs),
    /// List the API providers and the CLI provider instances (`~/.connor/providers.jsonc`)
    /// with their status. Looks up programs and folders only: starts no session or login.
    Providers,
    /// Bootstrap an existing repo: a `.connor.jsonc` and `.connor.md` for the root and every
    /// folder `connor check` reports as C0001, plus a root AGENTS.md. Never overwrites.
    /// `--auto` then has a model fill every component's `.connor.md`.
    Init(InitArgs),
    /// Work with component specs (`.connor.md`).
    #[command(subcommand)]
    Spec(SpecCommands),
    /// The approved public-API baseline (`connor-api.json`): snapshot it, or diff against it.
    #[command(subcommand)]
    Api(ApiCommands),
    /// Runtime traces: calls observed between components in `tracing` JSON lines.
    #[command(subcommand)]
    Trace(TraceCommands),
    /// Approve component descriptions against the code: store the current facts
    /// fingerprint and facts list in `.connor.jsonc` and set `status: approved`. Prints
    /// what changed since the last approval. Only for the owner, never for an agent.
    Approve(ApproveArgs),
    /// Git hooks that run `connor check`: install (default pre-push) or uninstall.
    #[command(subcommand)]
    Hooks(HooksCommands),
    /// Layered settings: `config show --origin` prints each value and the file it came from.
    #[command(subcommand)]
    Config(ConfigCommands),
    /// Tokens and estimated cost per provider instance and model, over the saved threads.
    /// CLI instances report no tokens ("n/a"). `--prices` prints the price table.
    Usage(UsageArgs),
    /// The pinned indexers Connor can fetch into `~/.connor/tools` (rust-analyzer,
    /// scip-typescript, scip-python, scip-go): list them, or fetch them ahead of time.
    #[command(subcommand)]
    Tools(tools::ToolsCommands),
    /// The session data (threads, images, feedback, history) of your repos in
    /// `~/.connor/repos`: list it, or remove what a deleted repo left.
    #[command(subcommand)]
    State(StateCommands),
    /// The repo's memories (`MEMORY.md` at the repo root), which every agent thread gets in
    /// its system prompt: add one, or list them.
    #[command(subcommand)]
    Memory(MemoryCommands),
    /// The repo's git worktrees: list them with their pull request, size and use, or remove
    /// those whose work is merged.
    #[command(subcommand)]
    Worktree(WorktreeCommands),
    /// Report what Connor needs from this machine and repo, with the fix for each
    /// problem: indexers, OS sandbox, git, gh, repo trust, settings, API keys and CLI
    /// instances. Changes nothing. Exits 1 when a needed capability is missing.
    Doctor(DoctorArgs),
}

#[derive(Subcommand)]
enum SpecCommands {
    /// Print the specs as Markdown with Mermaid diagrams (components + one per flow).
    Mermaid {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// Above this many arrows, the components diagram collapses child folders into
        /// their parent component (arrows with findings stay). 0 draws every arrow.
        #[arg(long, default_value_t = 20)]
        max_arrows: usize,
        /// Draw the specs only: skip the check, so no verdicts and no finding marks.
        #[arg(long)]
        plain: bool,
    },
    /// Write `.connor.md` for components without one, moving `declaredDeps` and
    /// `allow` out of `.connor.jsonc`, and move prose `spec` statements into the block as
    /// `unverified` lines (comments and layout of both files are kept).
    Migrate {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Check the run transitions in the thread logs against the agent's transition table.
    Replay {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// One thread id. Default: every thread.
        thread: Option<String>,
    },
}

#[derive(clap::Args)]
struct CheckArgs {
    /// Repo root. Default: git top-level of the current directory, else the current directory.
    #[arg(long)]
    root: Option<PathBuf>,
    /// Output format. `sarif` runs every stage (like `--all`), because a partial report
    /// would mark findings of later stages as fixed.
    #[arg(long, value_enum, default_value_t = CheckFormat::Text)]
    format: CheckFormat,
    /// Print the explanation page for a code (e.g. C0004) and exit. Does not run the check.
    #[arg(long, value_name = "CODE")]
    explain: Option<String>,
    /// Run every stage and report every finding. By default the check stops after the
    /// first stage with findings (1 metadata, 2 intent, 3 dependencies, 4 flows).
    #[arg(long)]
    all: bool,
    /// Also print how each SCIP index was obtained (cached or rebuilt, with time), each
    /// claim that is not proven, and the `allow` lines that end within 30 days.
    #[arg(long, short)]
    verbose: bool,
    /// Apply mechanical fixes, then check again (runs every stage): remove unused `uses`
    /// entries (C0005) and unused `allow` lines (C0007), and create draft metadata for
    /// C0001 folders. Other findings need a human.
    #[arg(long)]
    fix: bool,
    /// With `--fix`: also add undeclared dependencies (C0004: non-test code, to a
    /// component that is not `shared`) to `uses`, and print the diff. This changes
    /// intent; a folder under `never` is never added.
    #[arg(long, requires = "fix")]
    fix_uses: bool,
    /// With `--fix`: print a unified diff of the changes; write nothing. Exits 1 when
    /// there is something to fix.
    #[arg(long, requires = "fix")]
    dry_run: bool,
    /// Fail only on findings not in this file (relative to the repo root). Without the
    /// file, write the current findings to it. Runs every stage.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["fix", "new_since"])]
    baseline: Option<PathBuf>,
    /// With `--baseline`: write the current findings to the file, then exit 0.
    #[arg(long, requires = "baseline")]
    update_baseline: bool,
    /// Fail only on findings not at the merge-base of HEAD and this revision. Runs the
    /// check in a temporary worktree of that commit. Runs every stage.
    #[arg(long, value_name = "REV", conflicts_with = "fix")]
    new_since: Option<String>,
    /// Write the gaps of the root `require` coverage rules (entry points in no flow,
    /// components without a required line) to `connor-coverage.json`, then exit 0. Gaps in
    /// that file are not findings, so only new gaps fail. Runs every stage.
    #[arg(long, conflicts_with_all = ["fix", "baseline", "new_since"])]
    update_coverage: bool,
    /// Check as of this UTC date (`YYYY-MM-DD`) instead of today: an `allow` whose
    /// `until` is earlier has expired. For tests and reproducible output.
    #[arg(long, hide = true, value_name = "YYYY-MM-DD")]
    today: Option<String>,
    /// Also run the tests that prove the `holds` statements (in the agent's sandbox; a
    /// pass is cached until the code it depends on changes). Without it, a statement is
    /// `proven` only from a cached pass.
    #[arg(long)]
    evidence: bool,
    /// Also check Rust semver with `cargo-semver-checks` against the last commit that
    /// changed `connor-api.json` (see `connor api semver`). Trusted repos only; runs in the
    /// agent's sandbox. A break exits 1; a missing tool is reported as not checked (exit 2
    /// when nothing else failed).
    #[arg(long, conflicts_with_all = ["fix", "baseline", "new_since", "update_coverage"])]
    semver: bool,
    /// With `--semver`: the git ref to compare with instead.
    #[arg(long, value_name = "REF", requires = "semver")]
    semver_baseline: Option<String>,
    /// Mutation testing of the `holds` evidence with `cargo-mutants` and StrykerJS (opt-in,
    /// trusted repos only, in the agent's sandbox; never installed by Connor): mutate the
    /// functions of COMPONENT (default: every component) that its Rust `by` tests reach and
    /// the files its Vitest `by` tests import, run only those tests in a temp copy, and warn
    /// (C0038) for each mutant that survives. Runs nothing else.
    #[arg(long, value_name = "COMPONENT", num_args = 0..=1, default_missing_value = "",
          conflicts_with_all = ["fix", "baseline", "new_since", "update_coverage", "evidence", "semver"])]
    mutants: Option<String>,
    /// With `--mutants`: the time limit of the whole run in minutes; mutants not tested by
    /// then are not reported (the run is partial).
    #[arg(
        long,
        value_name = "MINUTES",
        default_value_t = 30,
        requires = "mutants"
    )]
    mutants_minutes: u64,
}

/// One `connor check --fix` run.
struct FixRun<'a> {
    root: &'a Path,
    today: &'a str,
    format: Format,
    add_uses: bool,
    dry_run: bool,
}

#[derive(clap::Args)]
struct AcpArgs {
    /// Model calls per prompt before Connor stops and asks the editor to continue (0 = no
    /// limit).
    #[arg(long, default_value_t = connor_backend::agent::RunLimits::DEFAULT_MAX_STEPS)]
    max_steps: usize,
    /// Compact older turns into a summary once a model call used more tokens than this
    /// (0 = never).
    #[arg(long, default_value_t = connor_backend::agent::RunLimits::DEFAULT_COMPACT_AT_TOKENS)]
    compact_at: u64,
}

#[derive(clap::Args)]
struct InitArgs {
    /// Repo root. Default: git top-level of the current directory, else the current directory.
    #[arg(long)]
    root: Option<PathBuf>,
    /// Print the files to create (with `--auto`: the diff); write nothing.
    #[arg(long)]
    dry_run: bool,
    /// Then a model fills each component's `.connor.md`: the prose sections, its
    /// invariants as `unverified` lines, and rule lines (`never`, `effects`, `layer`,
    /// `expose`) kept only when `connor check` passes with them; then repair rounds for
    /// the spec findings it caused. Writes only spec files; never `allow`, never a
    /// baseline; commits nothing.
    #[arg(long)]
    auto: bool,
    /// Refresh generated evidence, preserving edited sections.
    #[arg(long)]
    refresh: bool,
    /// Fail on missing evidence or incomplete review.
    #[arg(long)]
    strict: bool,
    /// Limit model requests, including reviews and repairs.
    #[arg(long, requires = "auto")]
    max_calls: Option<usize>,
    /// Estimated input token limit for the full run (four bytes per token).
    #[arg(long, requires = "auto")]
    max_input_tokens: Option<usize>,
    /// Only this component and its descendants.
    #[arg(long)]
    component: Option<String>,
    /// With `--auto`: review every contract without a passed review. Default: only the
    /// components without a complete contract, or whose code changed since.
    #[arg(long, requires = "auto", conflicts_with = "only_new")]
    all: bool,
    /// With `--auto`: only components whose `.connor.md` is missing or not filled yet.
    #[arg(long = "new", requires = "auto")]
    only_new: bool,
    /// With `--auto`: model requests at once (default 8).
    #[arg(long, requires = "auto", value_parser = clap::value_parser!(u8).range(1..=analysis::MAX_WORKERS as i64))]
    workers: Option<u8>,
    /// With `--auto`: repair rounds at most (default 3; 0: no repair).
    #[arg(long, requires = "auto")]
    max_rounds: Option<usize>,
    /// With `--auto`: ask this CLI provider instance (`connor providers`) instead of an API
    /// provider.
    #[arg(long, requires = "auto", conflicts_with_all = ["provider", "model", "effort"])]
    instance: Option<String>,
    /// With `--auto`: answers from a JSON file instead of a model (tests; the format of
    /// `connor chat --scripted`).
    #[arg(long, hide = true, requires = "auto", conflicts_with_all = ["instance", "provider", "model", "effort"])]
    scripted: Option<PathBuf>,
    #[command(flatten)]
    llm: model::ModelArgs,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

/// `connor check --format`: [`Format`] plus SARIF.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CheckFormat {
    Text,
    Json,
    Sarif,
}

const EXIT_FINDINGS: u8 = 1;
const EXIT_FAILURE: u8 = 2;

fn main() -> ExitCode {
    use std::io::IsTerminal;
    let args = std::env::args_os();
    let cli =
        if args.len() == 1 && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            Cli::parse_from(args.chain(["tui".into()]))
        } else {
            Cli::parse_from(args)
        };
    // Before any child starts: provider keys stay out of commands, hooks and scripts.
    connor_backend::llm::ProviderKeys::protect();
    if cli.trust {
        RepoTrust::assume_for_this_process();
    }
    let Some(command) = cli.command else {
        let _ = writeln!(
            std::io::stdout(),
            "error: name a command; see `connor --help`"
        );
        return ExitCode::from(EXIT_FAILURE);
    };
    // `doctor` reports a settings file that is not valid; it does not stop on it.
    let lenient = matches!(command, Commands::Doctor(_));
    let loaded = ConfigCommand::init(command.root());
    let result = loaded
        .or_else(|err| lenient.then_some(()).ok_or(err))
        .and_then(|()| {
            tools::ToolsGate::configure(cli.fetch_tools, &cli.skip_index);
            command.run()
        });
    connor_backend::scope::ChildEnv::shutdown_groups();
    result.unwrap_or_else(|reason| {
        let _ = writeln!(std::io::stderr(), "error: {reason}");
        ExitCode::from(EXIT_FAILURE)
    })
}

impl SpecCommands {
    fn root(&self) -> Option<&Path> {
        match self {
            Self::Mermaid { root, .. } | Self::Migrate { root } | Self::Replay { root, .. } => {
                root.as_deref()
            }
        }
    }
}

impl Commands {
    /// `--root`: the settings of that repo apply, not those of the current folder. Every
    /// command is named, so a new one cannot forget it.
    fn root(&self) -> Option<&Path> {
        match self {
            // `--explain` prints a page and reads no repo.
            Commands::Check(args) if args.explain.is_some() => None,
            Commands::Check(args) => args.root.as_deref(),
            Commands::Chat(args) => args.root.as_deref(),
            Commands::Tui(args) => args.root.as_deref(),
            Commands::Context(args) => args.root.as_deref(),
            Commands::Init(args) => args.root.as_deref(),
            Commands::Spec(command) => command.root(),
            Commands::Api(command) => command.root(),
            Commands::Trace(command) => command.root(),
            Commands::Approve(args) => args.root.as_deref(),
            Commands::Hooks(command) => command.root(),
            Commands::Config(command) => command.root(),
            Commands::Usage(args) => args.root.as_deref(),
            Commands::Tools(command) => command.root(),
            Commands::Memory(command) => command.root(),
            Commands::Worktree(command) => command.root(),
            Commands::Doctor(args) => args.root.as_deref(),
            Commands::Acp(_) | Commands::Providers | Commands::State(_) => None,
        }
    }

    fn run(self) -> Result<ExitCode, String> {
        match self {
            Commands::Config(command) => ConfigCommand::execute(&command),
            Commands::Check(args) => CheckCommand::execute(&args),
            Commands::Chat(args) => ChatCommand::execute(&args),
            Commands::Tui(args) => TuiCommand::execute(&args),
            Commands::Context(args) => ContextCommand::execute(&args),
            Commands::Acp(args) => AcpCommand::execute(&args),
            Commands::Providers => instance::InstanceCommand::list(),
            Commands::Init(args) => InitCommand::execute(&args),
            Commands::Spec(SpecCommands::Mermaid {
                root,
                max_arrows,
                plain,
            }) => SpecCommand::mermaid(root.as_deref(), max_arrows, plain),
            Commands::Spec(SpecCommands::Migrate { root }) => SpecCommand::migrate(root.as_deref()),
            Commands::Spec(SpecCommands::Replay { root, thread }) => {
                SpecCommand::replay(root.as_deref(), thread.as_deref())
            }
            Commands::Api(command) => ApiCommand::execute(&command),
            Commands::Trace(command) => TraceCommand::execute(&command),
            Commands::Approve(args) => ApproveCommand::execute(&args),
            Commands::Hooks(command) => HooksCommand::execute(&command),
            Commands::Usage(args) => UsageCommand::execute(&args),
            Commands::State(command) => StateCommand::execute(&command),
            Commands::Memory(command) => MemoryCommand::execute(&command),
            Commands::Worktree(command) => WorktreeCommand::execute(&command),
            Commands::Doctor(args) => DoctorCommand::execute(&args),
            Commands::Tools(command) => tools::ToolsCommand::execute(&command),
        }
    }
}

struct AcpCommand;

impl AcpCommand {
    fn execute(args: &AcpArgs) -> Result<ExitCode, String> {
        let AcpArgs {
            max_steps,
            compact_at,
        } = args;
        AcpServer::init_stderr_logging();
        let var = |name: &str| connor_backend::config::LayeredSettings::var(name);
        let default = DefaultProvider::from_vars(&var).map_err(|err| err.to_string())?;
        let (instance, settings) = match default {
            // The API model stays on offer when it has a key.
            DefaultProvider::Cli(id) => (
                Some(id),
                ModelSettings::new(Provider::Anthropic, None, &ModelSettings::env_effort(&var)),
            ),
            DefaultProvider::Api(_) => (None, ModelSettings::from_env()),
        };
        let settings = settings.map_err(|err| err.to_string())?;
        let server = AcpServer::new(AcpServerInput {
            instance,
            client: settings.client(),
            settings,
            max_steps: *max_steps,
            compact_at_tokens: *compact_at,
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        let served = runtime.block_on(server.serve_stdio());
        runtime.block_on(HookHelpers::end_all_sessions());
        runtime.block_on(connor_backend::agent::McpTools::stop_all());
        served.map_err(|err| format!("acp: {err}"))?;
        Ok(ExitCode::SUCCESS)
    }
}

struct CheckCommand;

impl CheckCommand {
    fn execute(args: &CheckArgs) -> Result<ExitCode, String> {
        let CheckArgs {
            root,
            format,
            explain,
            all,
            verbose,
            fix,
            fix_uses,
            dry_run,
            baseline,
            update_baseline,
            new_since,
            update_coverage,
            today,
            evidence,
            semver,
            semver_baseline,
            mutants,
            mutants_minutes,
        } = args;
        if let Some(code) = explain {
            return Self::explain(code);
        }
        let today = match today {
            Some(date) => SpecDate::parse(date)
                .ok_or_else(|| format!("`--today {date}` is not a date `YYYY-MM-DD`"))?,
            None => SpecDate::today(),
        };
        let root = RootHelpers::resolve(root.as_deref())?;
        TrustGate::ensure(&root)?;
        tools::ToolsGate::offer(&root)?;
        if let Some(component) = mutants {
            return crate::mutants::MutantsRun {
                root: &root,
                component,
                minutes: *mutants_minutes,
            }
            .execute();
        }
        if *fix {
            return Self::fix(&FixRun {
                root: &root,
                today: &today,
                format: Self::fix_format(*format)?,
                add_uses: *fix_uses,
                dry_run: *dry_run,
            });
        }
        if *update_coverage {
            return BaselineRun::update_coverage(&root, &today);
        }
        if let Some(source) =
            Self::baseline_source(baseline.as_deref(), *update_baseline, new_since.as_deref())
        {
            return BaselineRun {
                root: &root,
                format: *format,
                source,
            }
            .execute();
        }
        let mode = if *all || *format == CheckFormat::Sarif {
            CheckMode::AllStages
        } else {
            CheckMode::FirstFailingStage
        };
        let evidence = if *evidence {
            EvidenceMode::Run {
                runner: std::sync::Arc::new(connor_backend::agent::SandboxedEvidence::new(&root)),
                only: None,
            }
        } else {
            EvidenceMode::Cached
        };
        let options = CheckOptions {
            mode,
            today: today.clone(),
            evidence,
        };
        let report = CheckHelpers::run_with(&root, &ScipIndex::new(), &options)
            .map_err(|err| err.to_string())?;
        let output = match format {
            CheckFormat::Text if *verbose => {
                RenderHelpers::text(&report)
                    + &RenderHelpers::index_line(&report)
                    + &RenderHelpers::coverage(&report)
                    + &RenderHelpers::claims(&report)
                    + &RenderHelpers::expiring(&report, &today)
            }
            CheckFormat::Text => RenderHelpers::text(&report),
            CheckFormat::Json => RenderHelpers::json(&report).map_err(|err| err.to_string())?,
            CheckFormat::Sarif => SarifHelpers::render(&report).map_err(|err| err.to_string())?,
        };
        if !*semver {
            return Self::finish(&output, &report);
        }
        let result = crate::api::semver::SemverRun::run(&root, semver_baseline.as_deref());
        let output = match format {
            CheckFormat::Text => output + &result.text(),
            CheckFormat::Json => {
                let mut value: serde_json::Value =
                    serde_json::from_str(&output).map_err(|err| err.to_string())?;
                value["semver"] = serde_json::to_value(&result).map_err(|err| err.to_string())?;
                serde_json::to_string_pretty(&value).map_err(|err| err.to_string())? + "\n"
            }
            CheckFormat::Sarif => {
                let _ = std::io::stderr().write_all(result.text().as_bytes());
                output
            }
        };
        let code = Self::finish_code(&output, &report)?;
        Ok(ExitCode::from(match (code, result.exit_code()) {
            (EXIT_FINDINGS, _) | (_, EXIT_FINDINGS) => EXIT_FINDINGS,
            (0, 0) => 0,
            _ => EXIT_FAILURE,
        }))
    }

    fn baseline_source<'a>(
        baseline: Option<&'a Path>,
        update: bool,
        new_since: Option<&'a str>,
    ) -> Option<BaselineSource<'a>> {
        match (baseline, new_since) {
            (Some(path), _) => Some(BaselineSource::File { path, update }),
            (None, Some(rev)) => Some(BaselineSource::NewSince { rev }),
            (None, None) => None,
        }
    }

    /// `--fix` prints what it changed, which SARIF cannot say.
    fn fix_format(format: CheckFormat) -> Result<Format, String> {
        match format {
            CheckFormat::Text => Ok(Format::Text),
            CheckFormat::Json => Ok(Format::Json),
            CheckFormat::Sarif => Err("`--fix` does not support `--format sarif`".to_string()),
        }
    }

    /// Checks every stage, applies the mechanical fixes (or, in a dry run, only plans
    /// them), and reports what is left.
    fn fix(run: &FixRun<'_>) -> Result<ExitCode, String> {
        let FixRun {
            root,
            today,
            format,
            add_uses,
            dry_run,
        } = run;
        let scip = ScipIndex::new();
        let check = CheckOptions {
            mode: CheckMode::AllStages,
            today: (*today).to_string(),
            evidence: EvidenceMode::Cached,
        };
        let before = CheckHelpers::run_with(root, &scip, &check).map_err(|err| err.to_string())?;
        let options = FixOptions {
            add_uses: *add_uses,
        };
        let plan =
            FixHelpers::plan(root, &scip, &before, options).map_err(|err| err.to_string())?;
        let report = if *dry_run {
            CheckReport {
                diagnostics: FixHelpers::unresolved(&before, &plan),
                ..before
            }
        } else {
            FixHelpers::write(root, &plan).map_err(|err| err.to_string())?;
            CheckHelpers::run_with(root, &scip, &check).map_err(|err| err.to_string())?
        };
        let view = FixView {
            plan: &plan,
            dry_run: *dry_run,
            add_uses: *add_uses,
        };
        let output = match format {
            Format::Text => RenderHelpers::fix_text(&report, &view),
            Format::Json => {
                RenderHelpers::fix_json(&report, &view).map_err(|err| err.to_string())?
            }
        };
        let pending = *dry_run && !plan.changes.is_empty();
        Self::finish(&output, &report).map(|code| {
            if pending {
                ExitCode::from(EXIT_FINDINGS)
            } else {
                code
            }
        })
    }

    /// Prints `output`, and the code that was not indexed on stderr; the exit code follows
    /// the findings in `report`, then whether everything was indexed.
    fn finish(output: &str, report: &CheckReport) -> Result<ExitCode, String> {
        Self::finish_code(output, report).map(ExitCode::from)
    }

    /// [`Self::finish`] with the exit code as a number.
    fn finish_code(output: &str, report: &CheckReport) -> Result<u8, String> {
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        let _ = std::io::stderr().write_all(RenderHelpers::not_indexed(report, "check").as_bytes());
        Ok(if report.failed() {
            EXIT_FINDINGS
        } else if report.unverified() {
            EXIT_FAILURE
        } else {
            0
        })
    }

    /// Prints the explanation page for `raw`, or fails with the list of valid codes.
    fn explain(raw: &str) -> Result<ExitCode, String> {
        let Some(code) = Code::parse(&raw.to_ascii_uppercase()) else {
            let valid: Vec<String> = Code::ALL.iter().map(ToString::to_string).collect();
            let valid = valid.join(", ");
            return Err(format!("unknown code `{raw}`; valid codes: {valid}"));
        };
        std::io::stdout()
            .write_all(code.explain().as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(ExitCode::SUCCESS)
    }
}

struct InitCommand;

impl InitCommand {
    fn execute(args: &InitArgs) -> Result<ExitCode, String> {
        let InitArgs {
            root,
            dry_run,
            auto,
            refresh,
            strict,
            max_calls,
            max_input_tokens,
            all,
            component,
            only_new,
            workers,
            max_rounds,
            instance,
            scripted,
            llm,
        } = args;
        let root = RootHelpers::resolve(root.as_deref())?;
        TrustGate::ensure(&root)?;
        tools::ToolsGate::offer(&root)?;
        let scip = ScipIndex::new();
        let mut plan = InitHelpers::plan(&root, &scip).map_err(|err| err.to_string())?;
        let mut contracts = contracts::Contracts::scan(&root, &scip, &plan, component.as_deref())?;
        if *auto {
            Self::print_splits(&plan.splits);
            if *only_new {
                let count = contracts.only_new(&root);
                let _ = writeln!(std::io::stdout(), "{count} new component(s)");
                if count == 0 {
                    return Ok(ExitCode::SUCCESS);
                }
            }
            return init_auto::InitAutoCommand::execute(&init_auto::InitAutoArgs {
                root: &root,
                contracts,
                refresh: *refresh,
                all: *all,
                strict: *strict,
                max_calls: max_calls.unwrap_or(usize::MAX),
                max_input_tokens: max_input_tokens.unwrap_or(usize::MAX),
                dry_run: *dry_run,
                component: component.as_deref(),
                only_new: *only_new,
                workers: workers.map_or(analysis::DEFAULT_WORKERS, usize::from),
                max_rounds: max_rounds.unwrap_or(auto::DEFAULT_ROUNDS),
                instance: instance.as_deref(),
                scripted: scripted.as_deref(),
                model: llm,
            });
        }
        if [
            llm.provider.is_some(),
            llm.model.is_some(),
            llm.effort.is_some(),
        ]
        .contains(&true)
        {
            return Err("`--provider`, `--model` and `--effort` need `--auto`".to_string());
        }
        if *refresh {
            plan.files.append(&mut contracts.missing);
        }
        if component.is_some() {
            plan.files.retain(|f| {
                auto::Draft::spec_folder(&f.path.replace(".connor.jsonc", ".connor.md"))
                    .is_some_and(|f| contracts.parts.contains_key(&f))
            });
            plan.gitignore.clear();
        }
        let mut draft = auto::Draft::new(&root, true);
        for file in &plan.files {
            draft.record(&file.path, None, &file.content);
        }
        let gaps = contracts.render(&mut draft, *refresh)?;
        for file in &mut plan.files {
            if let Some(text) = draft.read(&file.path) {
                file.content = text;
            }
        }
        if *dry_run {
            if *refresh {
                let _ = writeln!(std::io::stdout(), "{}", draft.diff());
            }
            if *strict && (!gaps.is_empty() || !draft.changed().is_empty()) {
                return Err("incomplete evidence".into());
            }
            if *strict {
                Self::verify_contracts(&root, &scip)?;
            }
            Self::print_files("would create", &plan.files);
            Self::print_gitignore("would add", &plan.gitignore);
            Self::print_splits(&plan.splits);
            let _ = writeln!(
                std::io::stdout(),
                "{} file(s) to create (dry run, nothing written)",
                plan.files.len()
            );
            return Ok(ExitCode::SUCCESS);
        }
        InitHelpers::write(&root, &plan).map_err(|err| err.to_string())?;
        SessionData::update_user_files();
        let mut writer = auto::Draft::new(&root, false);
        for path in draft.changed() {
            if let Some(before) = draft.before(path)
                && let Some(after) = draft.read(path)
            {
                if writer.read(path).as_ref() != Some(&before) {
                    return Err(format!("{path} changed during init"));
                }
                writer.write(path, &after)?;
            }
        }
        if *strict && !gaps.is_empty() {
            return Err("incomplete evidence; run init --refresh".into());
        }
        if *strict {
            Self::verify_contracts(&root, &scip)?;
        }
        Self::print_files("created", &plan.files);
        Self::print_gitignore("added", &plan.gitignore);
        Self::print_splits(&plan.splits);
        let _ = writeln!(
            std::io::stdout(),
            "{} file(s) created; run `connor check`",
            plan.files.len()
        );
        let next = Self::print_next_steps(&root, &scip, &plan);
        agents_setup::AgentSetup::offer();
        next
    }

    fn verify_contracts(root: &std::path::Path, scip: &ScipIndex) -> Result<(), String> {
        let report =
            CheckHelpers::run(root, scip, CheckMode::AllStages).map_err(|e| e.to_string())?;
        if report.failed() || report.unverified() {
            return Err("contract checks incomplete or failed; run connor check --all".into());
        }
        Ok(())
    }
    fn print_files(verb: &str, files: &[connor_backend::init::InitFile]) {
        let mut out = std::io::stdout();
        for file in files {
            let _ = writeln!(out, "{verb} {}", file.path);
        }
    }

    fn print_splits(splits: &[connor_backend::init::SplitProposal]) {
        let mut out = std::io::stdout();
        for split in splits {
            let _ = writeln!(out, "proposed split of {} (nothing moved):", split.folder);
            for group in &split.groups {
                let _ = writeln!(out, "  {}: {}", group.name, group.files.join(", "));
            }
        }
    }

    fn print_gitignore(verb: &str, lines: &[String]) {
        let mut out = std::io::stdout();
        for line in lines {
            let _ = writeln!(out, "{verb} {line} to .gitignore");
        }
    }

    /// Placeholders to fill and the findings `connor check` still reports.
    fn print_next_steps(
        root: &Path,
        scip: &ScipIndex,
        plan: &connor_backend::init::InitPlan,
    ) -> Result<ExitCode, String> {
        let mut steps: Vec<String> = plan
            .placeholders
            .iter()
            .map(|file| format!("replace the placeholder `purpose` in {file}"))
            .collect();
        if !plan.files.is_empty() {
            let report = CheckHelpers::run(root, scip, CheckMode::AllStages)
                .map_err(|err| err.to_string())?;
            steps.extend(report.diagnostics.iter().map(|d| {
                let at = d
                    .line
                    .map_or_else(|| d.file.clone(), |line| format!("{}:{line}", d.file));
                format!("{at}: [{}] {}", d.code, d.message)
            }));
            let _ =
                std::io::stderr().write_all(RenderHelpers::not_indexed(&report, "init").as_bytes());
        }
        let mut out = std::io::stdout();
        if !steps.is_empty() {
            let _ = writeln!(out, "next steps:");
            for step in &steps {
                let _ = writeln!(out, "  - {step}");
            }
        }
        if !plan.files.is_empty() {
            let _ = writeln!(
                out,
                "to run `connor check` before each push: connor hooks install"
            );
        }
        Ok(ExitCode::SUCCESS)
    }
}

struct SpecCommand;

impl SpecCommand {
    fn migrate(root: Option<&Path>) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        let migrated = CheckHelpers::migrate_specs(&root).map_err(|err| err.to_string())?;
        let mut out = std::io::stdout();
        for folder in &migrated {
            let _ = writeln!(out, "migrated {folder}");
        }
        let _ = writeln!(
            out,
            "{} component(s) migrated; run `connor check`",
            migrated.len()
        );
        Ok(ExitCode::SUCCESS)
    }

    /// Prints one line per thread log; exit 1 when a logged transition is illegal.
    fn replay(root: Option<&Path>, thread: Option<&str>) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        SessionData::prepare(&root);
        let store = ThreadStore::new(&root);
        let ids = match thread {
            Some(id) => vec![id.to_string()],
            None => store
                .list()
                .map_err(|err| err.to_string())?
                .into_iter()
                .map(|header| header.id)
                .collect(),
        };
        let mut out = std::io::stdout();
        let mut failed = false;
        for id in ids {
            let log = store.transitions(&id).map_err(|err| err.to_string())?;
            match RunMachine::replay(&log) {
                Ok(count) => {
                    let _ = writeln!(out, "{id}: {count} transition(s) ok");
                }
                Err(err) => {
                    failed = true;
                    let _ = writeln!(out, "{id}: {err}");
                }
            }
        }
        Ok(if failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        })
    }

    fn mermaid(root: Option<&Path>, max_arrows: usize, plain: bool) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(root)?;
        let set = CheckHelpers::specs(&root).map_err(|err| err.to_string())?;
        if set.invalid > 0 {
            let _ = writeln!(
                std::io::stderr(),
                "warning: {} .connor.md file(s) failed to parse and were skipped; run `connor check`",
                set.invalid
            );
        }
        let verdicts = if plain { None } else { Self::verdicts(&root) };
        std::io::stdout()
            .write_all(
                MermaidHelpers::render(
                    &set.specs,
                    verdicts.as_ref(),
                    (max_arrows > 0).then_some(max_arrows),
                )
                .as_bytes(),
            )
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(ExitCode::SUCCESS)
    }

    /// The verdict of each claim that is not proven, for the diagrams. `None` (no
    /// verdicts drawn) when the repo is not trusted or the check cannot run.
    fn verdicts(root: &Path) -> Option<MermaidVerdicts> {
        let reason = if RepoTrust::is_trusted(root) {
            match CheckHelpers::run(root, &ScipIndex::new(), CheckMode::AllStages) {
                Ok(report) => {
                    return Some(
                        report
                            .claims
                            .into_iter()
                            .filter(|c| c.verdict != Verdict::Proven)
                            .map(|c| (c.id, c.verdict.name().to_string()))
                            .collect(),
                    );
                }
                Err(err) => err.to_string(),
            }
        } else {
            "the repo is not trusted (`--trust` on `connor check` trusts it)".to_string()
        };
        let _ = writeln!(
            std::io::stderr(),
            "warning: no verdicts on the diagrams: {reason}"
        );
        None
    }
}

struct RootHelpers;

impl RootHelpers {
    /// `--root`, else the git top-level of the current directory, else the current directory.
    /// Always canonical (absolute): indexers run inside the root, so a relative path would
    /// point somewhere else for them.
    fn resolve(root: Option<&Path>) -> Result<PathBuf, String> {
        let root = match root {
            Some(root) => root.to_path_buf(),
            None => Self::default_root()?,
        };
        if !root.is_dir() {
            return Err(format!("root `{}` is not a directory", root.display()));
        }
        root.canonicalize()
            .map_err(|err| format!("cannot resolve root `{}`: {err}", root.display()))
    }

    fn default_root() -> Result<PathBuf, String> {
        let cwd = std::env::current_dir()
            .map_err(|err| format!("cannot read current directory: {err}"))?;
        let toplevel =
            connor_backend::scope::GitHelpers::output(&cwd, ["rev-parse", "--show-toplevel"])
                .ok()
                .filter(|out| out.status.success())
                .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
        Ok(toplevel.unwrap_or(cwd))
    }
}
