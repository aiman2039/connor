//! The thread list with a lead and its workers, drawn at the usual widths.

use std::collections::HashMap;

use connor_backend::agent::{
    LeadBudget, RunOutcome, ThreadHeader, ThreadOrigin, ThreadRunStatus, ThreadSummary,
};
use connor_backend::llm::{CostEstimate, ModelSpeed};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::activity::Doing;
use super::worker::Worker;
use crate::tui::keys::View;
use crate::tui::state::App;
use crate::tui::tree::{TreeHelpers, TreeInput};
use crate::tui::view::render::Render;

const MINUTE: u64 = 60_000;

fn thread(id: &str, scope: &str, status: ThreadRunStatus) -> ThreadSummary {
    let worker = id != "lead" && id != "other";
    ThreadSummary {
        header: ThreadHeader {
            id: id.into(),
            goal: format!("goal of {id}"),
            title: None,
            provider: "anthropic".into(),
            model: "m".into(),
            effort: None,
            created_ms: id.bytes().last().unwrap_or(0).into(),
            origin: if worker {
                ThreadOrigin::Spawned {
                    parent: "lead".into(),
                    call: id.into(),
                }
            } else {
                ThreadOrigin::Root
            },
            worktree: None,
            archived: false,
            orchestrate: id == "lead",
            wake_on_child_done: false,
            prompted_by_call: None,
        },
        preview: None,
        last_reply: None,
        last_ms: 10 * MINUTE,
        scope: Some(scope.into()),
        status,
        usage: Default::default(),
        cost: CostEstimate {
            tokens_reported: true,
            micro_usd: Some(120_000),
            price_source: None,
        },
        speed: ModelSpeed {
            output_tokens: 380,
            millis: 10_000,
        },
        ended: None,
        rate_limit: None,
        stalled_secs: None,
        interrupted_wait: false,
    }
}

/// A lead with five workers, oldest first `w1` to `w5`, and another thread.
fn threads() -> Vec<ThreadSummary> {
    use ThreadRunStatus::{Blocked, Done, Idle, Working};
    let mut cli = thread("w2", "apps/cli/src/tui/controller", Working);
    cli.header.provider = "cli:claude".into();
    cli.cost = CostEstimate::default();
    cli.speed = ModelSpeed::default();
    let done = ThreadSummary {
        ended: Some(RunOutcome::Done),
        last_reply: Some("Added the page and its tests.".into()),
        ..thread("w3", "docs", Done)
    };
    let stopped = ThreadSummary {
        ended: Some(RunOutcome::Cancelled),
        ..thread("w5", "scripts", Idle)
    };
    vec![
        thread("lead", ".", Working),
        thread("w1", "apps/backend", Working),
        cli,
        done,
        thread("w4", "apps/web", Blocked),
        stopped,
        thread("other", "src", Idle),
    ]
}

fn list(app: &mut App, threads: &[ThreadSummary]) {
    let budget = LeadBudget {
        spent: 480_000,
        cost_cap: Some(10_000_000),
        cli_runs: 2,
        cli_cap: 10,
    };
    let rows = TreeHelpers::rows(&TreeInput {
        threads,
        now_ms: 13 * MINUTE,
        waits: &HashMap::from([("w4".into(), "Wants to run git push".into())]),
        budgets: &HashMap::from([("lead".into(), budget)]),
    });
    let selected = app.selected_thread();
    app.set_threads(rows, selected.as_deref());
}

fn app() -> App {
    let mut app = App {
        view: View::Threads,
        ..App::default()
    };
    app.changed = HashMap::from([("w1".into(), 3), ("w3".into(), 1), ("w4".into(), 12)]);
    let doing = |text: &str, todo| Doing {
        text: text.into(),
        todo,
    };
    app.doing = HashMap::from([
        (
            "w1".into(),
            doing("Editing apps/backend/src/parser.rs", Some((2, 5))),
        ),
        ("w2".into(), doing("Thinking", None)),
    ]);
    list(&mut app, &threads());
    app
}

fn screen(app: &App, width: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
    terminal.draw(|frame| Render::draw(frame, app)).unwrap();
    let buffer = terminal.backend().buffer();
    buffer
        .content()
        .chunks(usize::from(width))
        .map(|row| {
            let row: String = row.iter().map(|cell| cell.symbol()).collect();
            row.trim_end().to_string()
        })
        .collect()
}

/// The rows of the lead's group, from its own row on.
fn group(app: &App, width: u16) -> Vec<String> {
    let rows = screen(app, width);
    let at = rows.iter().position(|r| r.contains("Goal of lead"));
    rows.into_iter().skip(at.unwrap() + 1).take(6).collect()
}

#[test]
fn a_lead_shows_its_total_and_one_row_per_worker_at_each_width() {
    let app = app();
    assert_eq!(
        group(&app, 110),
        [
            "   5 workers: 1 needs you, 2 working, 1 stopped, 1 done                       ~$0.48 of $10, 2 of 10 CLI runs",
            "     needs you  apps/web                     Wants to run git push                                     3m ago",
            "     working    apps/backend                 Editing apps/backend/src/parser.rs, todo 2/5              3m ago",
            "     working    apps/cli/src/tui/controller  Thinking                                                  3m ago",
            "     done       docs                         Added the page and its tests.                             3m ago",
            "     stopped    scripts                                                                                3m ago",
        ]
    );
    // The age goes when there is no room for it.
    assert_eq!(
        group(&app, 80),
        [
            "   1 needs you, 2 working, 1 stopped, 1 done    ~$0.48 of $10, 2 of 10 CLI runs",
            "     needs you  apps/web              Wants to run git push              3m ago",
            "     working    apps/backend          Editing parser.rs, todo 2/5        3m ago",
            "     working    …/src/tui/controller  Thinking                           3m ago",
            "     done       docs                  Added the page and its tests.      3m ago",
            "     stopped    scripts                                                  3m ago",
        ]
    );
    assert_eq!(
        group(&app, 60),
        [
            "   1 needs you, 2 working, 1 stopped, 1 done     ~$0.48/$10",
            "     needs you  apps/web         Wants to run gi…    3m ago",
            "     working    apps/backend     Editing par… 2/5    3m ago",
            "     working    …tui/controller  Thinking            3m ago",
            "     done       docs             Added the page …    3m ago",
            "     stopped    scripts                              3m ago",
        ]
    );
    assert_eq!(
        group(&app, 48),
        [
            "   1 needs you, 2 working, 1 stopp…  ~$0.48/$10",
            "     needs you  apps/web      Wants to run git…",
            "     working    apps/backend  Editing pars… 2/5",
            "     working    …/controller  Thinking",
            "     done       docs          Added the page a…",
            "     stopped    scripts",
        ]
    );
    // Any width: one line per worker, and the state stays.
    for width in 16..130 {
        let rows = screen(&app, width);
        let workers = rows.iter().filter(|r| r.contains("working  "));
        assert!(workers.count() <= 2, "{width}: {rows:#?}");
        assert!(rows.iter().any(|r| r.contains("needs you")), "{width}");
    }
}

#[test]
fn a_thread_without_workers_looks_as_before() {
    let rows = screen(&app(), 60);
    let other = rows.iter().find(|r| r.contains("Goal of other"));
    assert_eq!(
        other.unwrap(),
        "   Goal of other                                src, 3m ago"
    );
    // A lead that started nothing has no total.
    let mut app = App {
        view: View::Threads,
        ..App::default()
    };
    list(&mut app, &threads()[..1]);
    let rows = screen(&app, 60);
    let lead = rows.iter().position(|r| r.contains("Goal of lead"));
    assert_eq!(rows[lead.unwrap() + 1], "");
}

#[test]
fn workers_keep_their_places_and_the_choice_stays_on_its_thread() {
    let mut app = app();
    let order = |app: &App| -> Vec<String> {
        let workers = app.threads.iter().filter(|r| r.depth == 1);
        workers.map(|r| r.id.clone()).collect()
    };
    assert_eq!(order(&app), ["w4", "w1", "w2", "w3", "w5"]);
    app.select_thread("w2");
    // A save, an end and a start move no worker.
    let mut now = threads();
    now[2].last_ms += MINUTE;
    now[3].status = ThreadRunStatus::Working;
    now[1].status = ThreadRunStatus::Done;
    now[1].ended = Some(RunOutcome::Done);
    list(&mut app, &now);
    assert_eq!(order(&app), ["w4", "w1", "w2", "w3", "w5"]);
    // One that needs the user goes up; the choice stays on its thread.
    now[2].status = ThreadRunStatus::Blocked;
    list(&mut app, &now);
    assert_eq!(order(&app), ["w2", "w4", "w1", "w3", "w5"]);
    assert_eq!(app.selected_thread().as_deref(), Some("w2"));
    // "+ New thread" stays chosen when a thread is added.
    app.move_cursor(99);
    assert_eq!(app.selected_thread(), None);
    now.push(thread("w6", "tools", ThreadRunStatus::Working));
    list(&mut app, &now);
    assert_eq!(app.selected_thread(), None);
}

#[test]
fn how_a_run_ended_shows_also_after_the_user_saw_the_thread() {
    let state = |status, ended| {
        let thread = ThreadSummary {
            ended,
            ..thread("w1", "a", status)
        };
        let worker = Worker::of(&thread, "");
        (worker.state.name(), worker.doing.text)
    };
    let idle = ThreadRunStatus::Idle;
    assert_eq!(
        state(idle, Some(RunOutcome::Failed)),
        ("error", "Stopped by an error".into())
    );
    assert_eq!(
        state(idle, Some(RunOutcome::StepLimit)),
        ("stopped", "At the step limit".into())
    );
    assert_eq!(state(idle, None), ("idle", String::new()));
    let stalled = ThreadSummary {
        stalled_secs: Some(180),
        ..thread("w1", "a", ThreadRunStatus::Working)
    };
    assert_eq!(
        Worker::of(&stalled, "Quiet for 3 min").state.name(),
        "stalled"
    );
}

#[test]
fn a_worker_says_when_it_reads_a_message() {
    let mut worker = thread("w1", "a", ThreadRunStatus::Working);
    let reads = |t: &ThreadSummary| Worker::of(t, "").reads();
    assert_eq!(reads(&worker), "it reads it after its step");
    worker.cost.tokens_reported = false;
    assert_eq!(reads(&worker), "it reads it when its turn ends");
    worker.status = ThreadRunStatus::Idle;
    assert_eq!(reads(&worker), "it starts a run");
}
