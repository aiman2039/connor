//! `connor schedule add|list|edit|pause|resume|rm` (#784): the user's timers. They edit
//! `.connor-state/schedules.json` and need no server; only `connor serve` runs them.
//! Exit codes: 0 = done, 2 = refused (bad input, no such schedule) or could not run.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Subcommand};
use connor_backend::agent::{ScheduleClock, ScheduleInput, ScheduleStore};

use crate::RootHelpers;
use crate::chat::Out;

#[derive(Args)]
pub(crate) struct ScheduleArgs {
    #[command(subcommand)]
    action: ScheduleAction,
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long, global = true)]
    root: Option<PathBuf>,
}

#[derive(Subcommand)]
enum ScheduleAction {
    /// Add a schedule. Each due run starts a new thread with PROMPT as its first message.
    Add {
        /// A unique name; the goal of each thread.
        #[arg(long)]
        name: String,
        /// `every 30m`, `every 2h`, `daily 09:00` or `weekly mon 09:00` (local time; at
        /// least 15 minutes apart).
        #[arg(long)]
        timer: String,
        /// The folder each run's thread is scoped to.
        #[arg(long, default_value = ".")]
        scope: String,
        /// An API provider (not a `cli:` instance). Default: the server's.
        #[arg(long)]
        provider: Option<String>,
        /// Default: the provider's.
        #[arg(long)]
        model: Option<String>,
        /// The first message of each run.
        #[arg(required = true, num_args = 1..)]
        prompt: Vec<String>,
    },
    /// List the schedules with their next time and last outcome.
    List {
        /// JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Change fields of a schedule (by id or name); a new timer counts from now.
    Edit {
        schedule: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        timer: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        /// Empty = the server's.
        #[arg(long)]
        provider: Option<String>,
        /// Empty = the provider's.
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Pause a schedule: it does not run until resumed.
    Pause { schedule: String },
    /// Resume a paused schedule; its next time counts from now.
    Resume { schedule: String },
    /// Delete a schedule. The threads it started stay.
    Rm { schedule: String },
}

pub(crate) struct ScheduleCommand;

impl ScheduleCommand {
    pub(crate) fn execute(args: &ScheduleArgs) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(args.root.as_deref())?;
        let store = ScheduleStore::new(&root);
        let clock = ScheduleClock::system();
        let text = Self::run(&store, &clock, &args.action)?;
        Out::line(text.trim_end());
        Ok(ExitCode::SUCCESS)
    }

    fn run(
        store: &ScheduleStore,
        clock: &ScheduleClock,
        action: &ScheduleAction,
    ) -> Result<String, String> {
        let err = |e: connor_backend::agent::ScheduleError| e.to_string();
        let text = match action {
            ScheduleAction::Add {
                name,
                timer,
                scope,
                provider,
                model,
                prompt,
            } => {
                let input = ScheduleInput {
                    name: name.clone(),
                    scope: scope.clone(),
                    prompt: prompt.join(" "),
                    provider: provider.clone(),
                    model: model.clone(),
                    timer: timer.clone(),
                };
                let added = store.add(&input, clock).map_err(err)?;
                format!(
                    "added {}\nIt runs only while `connor serve` runs; a due time missed while it is down is skipped.",
                    clock.line(&added)
                )
            }
            ScheduleAction::List { json } => {
                let list = store.list().map_err(err)?;
                if *json {
                    serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?
                } else if list.is_empty() {
                    "(no schedules; add one with `connor schedule add`)".to_string()
                } else {
                    list.iter()
                        .map(|s| clock.line(s))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            ScheduleAction::Edit {
                schedule,
                name,
                timer,
                scope,
                provider,
                model,
                prompt,
            } => {
                let current = store
                    .list()
                    .map_err(err)?
                    .into_iter()
                    .find(|s| s.id == *schedule || s.name == *schedule)
                    .ok_or_else(|| {
                        format!("no schedule `{schedule}`; `connor schedule list` shows them")
                    })?;
                let input = ScheduleInput {
                    name: name.clone().unwrap_or(current.name),
                    scope: scope.clone().unwrap_or(current.scope),
                    prompt: prompt.clone().unwrap_or(current.prompt),
                    provider: provider.clone().or(current.provider),
                    model: model.clone().or(current.model),
                    timer: timer.clone().unwrap_or_else(|| current.timer.to_string()),
                };
                let edited = store.edit(&current.id, &input, clock).map_err(err)?;
                format!("edited {}", clock.line(&edited))
            }
            ScheduleAction::Pause { schedule } => {
                let paused = store.set_paused(schedule, true, clock).map_err(err)?;
                format!("paused {}", clock.line(&paused))
            }
            ScheduleAction::Resume { schedule } => {
                let resumed = store.set_paused(schedule, false, clock).map_err(err)?;
                format!("resumed {}", clock.line(&resumed))
            }
            ScheduleAction::Rm { schedule } => {
                let removed = store.remove(schedule).map_err(err)?;
                format!("deleted {} (its threads stay)", removed.name)
            }
        };
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_adds_lists_edits_pauses_and_deletes_a_schedule() {
        let repo = connor_backend::scope::TestRepo::new("cli-schedule");
        std::fs::create_dir_all(repo.join("a")).unwrap();
        let store = ScheduleStore::new(&repo);
        let clock = ScheduleClock::utc(1_000);
        let run = |action| ScheduleCommand::run(&store, &clock, &action);
        let added = run(ScheduleAction::Add {
            name: "nightly".to_string(),
            timer: "daily 02:00".to_string(),
            scope: "a".to_string(),
            provider: None,
            model: None,
            prompt: vec!["check".to_string(), "the build".to_string()],
        })
        .unwrap();
        assert!(
            added.contains("nightly  daily 02:00 · a · next 1970-01-01 02:00"),
            "{added}"
        );
        assert_eq!(store.list().unwrap()[0].prompt, "check the build");
        let edited = run(ScheduleAction::Edit {
            schedule: "nightly".to_string(),
            name: None,
            timer: Some("every 1h".to_string()),
            scope: None,
            provider: None,
            model: None,
            prompt: None,
        })
        .unwrap();
        assert!(edited.contains("every 1h · a"), "{edited}");
        assert!(
            run(ScheduleAction::Pause {
                schedule: "nightly".to_string()
            })
            .unwrap()
            .contains("paused")
        );
        let list = run(ScheduleAction::List { json: false }).unwrap();
        assert!(list.contains("· paused"), "{list}");
        assert!(
            run(ScheduleAction::Resume {
                schedule: "nightly".to_string()
            })
            .unwrap()
            .contains("next")
        );
        assert!(
            run(ScheduleAction::Rm {
                schedule: "nightly".to_string()
            })
            .unwrap()
            .contains("deleted nightly")
        );
        assert!(
            run(ScheduleAction::Rm {
                schedule: "nightly".to_string()
            })
            .is_err()
        );
        assert!(
            run(ScheduleAction::List { json: false })
                .unwrap()
                .contains("no schedules")
        );
    }
}
