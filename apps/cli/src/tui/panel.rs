//! The choice panel under the conversation: a permission request, a question from the
//! agent, a confirmation, or what can be done with a thread, a file or a review item. The
//! user picks one option with ↑ ↓ and Enter, or its number.

use std::time::{Duration, Instant};

use connor_backend::agent::{Approval, Decision, GrantHelpers};

use super::diff::{DiffHelpers, DiffKind};
use super::view::lines::LineHelpers;

/// A panel the user did not ask for takes no Enter and no number for this long after it is
/// first on screen with the keys, so a key the user was already typing does not answer it.
/// Tests press keys at once.
const GUARD: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_millis(500)
};

/// Body lines a panel shows; a longer edit gets a "Show the whole edit" option.
pub const BODY_ROWS: usize = 10;

/// What happens with the words the user writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskFor {
    /// They go after this command line (without its `/`), which then runs.
    Line(String),
    /// A message to the worker with this thread id.
    Worker(String),
    /// Something that the `/init` run needs.
    InitRun(super::init_run::RunAsk),
}

/// What `Controller::ask` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskInput {
    pub to: AskFor,
    pub title: String,
    /// Shown while nothing is written.
    pub empty: String,
    /// Dimmed text below; may be empty.
    pub details: String,
}

/// What picking an option does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelAct {
    Decide(Decision),
    /// The 0-based choice of the agent's question.
    Answer(usize),
    /// Deny, and send the message the user writes next.
    Tell,
    /// The whole edit in a window; the request stays open.
    ShowEdit,
    /// `/delete` after its checks, for this thread; `true` = `--force`.
    Delete(String, bool),
    /// A command line, as if the user typed it.
    Run(String),
    /// A command that needs words of the user, asked for in place.
    Ask(AskInput),
    /// A message put in the input, for the user to finish.
    Draft(String),
    /// Leaves plan mode and starts the plan.
    ApprovePlan,
    /// The plan in the conversation gets its files; the question stays.
    PlanDetails,
    /// The plan in the in-app editor; the question comes back after it.
    EditPlan,
    /// The new fleet in the in-app editor; the question comes back after it.
    EditFleet,
    /// The model proposes the workers for the goal.
    DraftFleet,
    StartFleet,
    /// The panel closes and the user writes what to change.
    ChangePlan,
    /// Writes the `/init` proposal in the window above.
    WriteProposal,
    /// Writes the contracts of an `/init` preview that have no open points.
    WritePassed,
    DropProposal,
    /// Runs the scanned `/init --auto --refresh`.
    RunInit(crate::init_preview::AutoWork),
    /// Something done with the `/init` run.
    InitRun(super::init_run::RunAct),
    /// Asks which component of the `/init` preview to write.
    PickInit,
    ApplyInit(String),
    /// Something done with a thread of the list.
    Thread(String, ThreadAct),
    /// Asks before it undoes a file's changes.
    AskUndo(String),
    UndoFile(String),
    /// Nothing: the panel closes.
    Close,
}

/// What the thread list can do with a thread that is not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadAct {
    /// Answers its request once.
    Allow,
    Deny,
    /// Asks before it stops the threads this lead started, or the lead too.
    AskStopChildren,
    AskStopTree,
    StopChildren,
    StopTree,
    /// Goes on with an interrupted `wait_threads`.
    ResumeWait,
    /// Starts the workers of its fleet that did not start before Connor ended.
    ResumeFleet,
    /// The workers of its fleet that wait for a deleted one start without it.
    FleetWithout,
    /// They never start.
    FleetCancel,
    /// Whether this lead goes on by itself when a thread it started ends (#780).
    Wake(bool),
    /// Asks before it stops one worker of a lead.
    AskStop,
    Stop,
    /// Writes a message to a worker that is not open here.
    Message,
    Open,
    Changes,
    Rename,
    Archive,
    Unarchive,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Text,
    Dim,
    /// The path of an edit, with the lines it adds and removes.
    Path {
        added: usize,
        removed: usize,
    },
    Add,
    Del,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelOption {
    pub label: String,
    /// Shown dimmed at the right.
    pub detail: String,
    pub act: PanelAct,
}

impl PanelOption {
    pub fn new(label: impl Into<String>, act: PanelAct) -> Self {
        Self {
            label: label.into(),
            detail: String::new(),
            act,
        }
    }

    pub fn detail(self, detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            ..self
        }
    }
}

/// What the user does with a panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attention {
    /// It gets the keys.
    Keys,
    /// A request that waits while the user does something else.
    Later,
    /// "Tell Connor what to do instead": the next message denies the request first.
    Telling,
}

/// Whether a key can pick an option yet (see [`GUARD`]).
#[derive(Clone, Copy, Debug)]
enum Guard {
    /// The user opened the panel.
    Off,
    /// The panel was not on screen with the keys yet.
    Unseen,
    Since(Instant),
}

#[derive(Clone, Debug)]
pub struct Panel {
    /// The request the panel answers; `None` for a confirmation.
    pub approval: Option<Approval>,
    pub title: String,
    pub body: Vec<(BodyKind, String)>,
    pub options: Vec<PanelOption>,
    pub selected: usize,
    /// Picking wrong loses data (drawn in red).
    pub danger: bool,
    pub attention: Attention,
    /// The panel belongs to the window above it: closing one closes the other.
    pub window: bool,
    /// A letter closes the panel and starts a message.
    pub types: bool,
    guard: Guard,
}

/// Input for [`Panel::request`].
pub struct RequestInput<'a> {
    pub approval: Approval,
    /// The thread's scope.
    pub scope: &'a str,
    /// The unified diff of the edit, when the request is one and it is known.
    pub diff: Option<&'a str>,
    /// False while the user has a draft: their keys go on typing.
    pub focused: bool,
}

impl Panel {
    /// A confirmation the user asked for. The first option is the safe one.
    pub fn confirm(title: impl Into<String>, body: Vec<String>, options: Vec<PanelOption>) -> Self {
        Self {
            approval: None,
            title: title.into(),
            body: body.into_iter().map(|l| (BodyKind::Text, l)).collect(),
            options,
            selected: 0,
            danger: true,
            attention: Attention::Keys,
            window: false,
            types: false,
            guard: Guard::Off,
        }
    }

    /// What can be done with something: a confirmation that loses nothing by itself.
    pub fn menu(title: impl Into<String>, body: Vec<String>, options: Vec<PanelOption>) -> Self {
        Self {
            danger: false,
            ..Self::confirm(title, body, options)
        }
    }

    /// The panel as part of the window above it.
    pub fn of_window(self) -> Self {
        Self {
            window: true,
            ..self
        }
    }

    /// "Start this plan?" under the agent's plan.
    pub fn plan(details: bool) -> Self {
        let mut options = vec![
            PanelOption::new("Approve and start", PanelAct::ApprovePlan)
                .detail("plan mode goes off"),
            PanelOption::new("Edit plan", PanelAct::EditPlan).detail("change the steps yourself"),
            PanelOption::new("Ask for a change", PanelAct::ChangePlan)
                .detail("write what to change"),
        ];
        if !details {
            options.push(
                PanelOption::new("Show details", PanelAct::PlanDetails).detail("files and checks"),
            );
        }
        options.push(
            PanelOption::new("Keep planning", PanelAct::Close)
                .detail("/plan approve starts it later"),
        );
        Self {
            types: true,
            ..Self::menu("Start this plan?", Vec::new(), options)
        }
    }

    /// The panel opens without a key of the user: see [`GUARD`].
    pub fn unasked(self) -> Self {
        Self {
            guard: Guard::Unseen,
            ..self
        }
    }

    /// What the agent asks for, with one option per answer.
    pub fn request(input: RequestInput<'_>) -> Self {
        let RequestInput {
            approval,
            scope,
            diff,
            focused,
        } = input;
        let (title, mut body) = Self::describe(&approval, scope);
        let mut options = Self::options(&approval, scope);
        if let Some(diff) = diff {
            let lines = Self::diff_body(diff);
            let count = |kind| lines.iter().filter(|(k, _)| *k == kind).count();
            if let Some((kind, _)) = body.first_mut() {
                *kind = BodyKind::Path {
                    added: count(BodyKind::Add),
                    removed: count(BodyKind::Del),
                };
                body.push((BodyKind::Dim, String::new()));
            }
            if lines.len() > BODY_ROWS {
                options.push(PanelOption::new("Show the whole edit", PanelAct::ShowEdit));
            }
            body.extend(lines);
        }
        Self {
            approval: Some(approval),
            title,
            body,
            options,
            selected: 0,
            danger: false,
            attention: if focused {
                Attention::Keys
            } else {
                Attention::Later
            },
            window: false,
            types: true,
            guard: Guard::Unseen,
        }
    }

    /// False until the panel was on screen with the keys for the guard time.
    pub fn ready(&self) -> bool {
        self.ready_at(Instant::now(), GUARD)
    }

    pub(super) fn ready_at(&self, now: Instant, guard: Duration) -> bool {
        match self.guard {
            Guard::Off => true,
            Guard::Unseen => guard.is_zero(),
            Guard::Since(at) => now.saturating_duration_since(at) >= guard,
        }
    }

    /// The panel was drawn while it had the keys.
    pub(super) fn seen(&mut self, now: Instant) {
        if matches!(self.guard, Guard::Unseen) {
            self.guard = Guard::Since(now);
        }
    }

    /// Something took the screen or the keys: the guard starts over.
    pub(super) fn hidden(&mut self) {
        self.guard = Guard::Unseen;
    }

    /// A request that was put off gets the keys again.
    pub fn come_back(&mut self) {
        if self.attention == Attention::Later {
            self.attention = Attention::Keys;
            self.guard = Guard::Unseen;
        }
    }

    /// The user went to the panel with a key.
    pub fn focus(&mut self) {
        self.attention = Attention::Keys;
        self.guard = Guard::Off;
    }

    pub fn move_by(&mut self, delta: isize) {
        let last = self.options.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }

    /// The request in one line, for the thread list.
    pub fn one_line(approval: &Approval, scope: &str) -> String {
        match approval {
            Approval::Write { path, .. } => format!("Wants to edit {path}"),
            Approval::Command { argv } => format!("Wants to run {}", argv.join(" ")),
            Approval::Unsandboxed { argv, .. } => {
                format!("Wants to run without the sandbox: {}", argv.join(" "))
            }
            Approval::Mcp { server, tool, .. } => format!("Wants to use {tool} from {server}"),
            Approval::Fetch { host, .. } => format!("Wants to read web pages of {host}"),
            Approval::TurnGate { .. } => "Stopped by a check before finishing".to_string(),
            Approval::Question { .. } => Self::describe(approval, scope).0,
        }
    }

    fn describe(approval: &Approval, scope: &str) -> (String, Vec<(BodyKind, String)>) {
        let text = |t: &str| {
            t.lines()
                .map(|l| (BodyKind::Text, l.to_string()))
                .collect::<Vec<_>>()
        };
        match approval {
            Approval::Write { path, reason } => {
                let outside = GrantHelpers::widened_scope(scope, path).is_some();
                let title = if outside {
                    format!("Connor wants to edit a file outside {scope}")
                } else {
                    "Connor wants to edit a protected file".to_string()
                };
                let mut body = vec![(BodyKind::Text, path.clone())];
                if !outside {
                    body.push((BodyKind::Dim, reason.clone()));
                }
                (title, body)
            }
            Approval::Command { argv } => (
                "Connor wants to run a command".to_string(),
                text(&argv.join(" ")),
            ),
            Approval::Unsandboxed { argv, output } => {
                let mut body = text(&argv.join(" "));
                body.push((
                    BodyKind::Dim,
                    format!("The sandbox stopped it: {}", LineHelpers::cut(output, 400)),
                ));
                (
                    "Connor wants to run a command without the sandbox".to_string(),
                    body,
                )
            }
            Approval::Mcp {
                server,
                tool,
                input,
            } => (
                format!("Connor wants to use {tool} from the {server} server"),
                vec![(BodyKind::Dim, LineHelpers::cut(&input.to_string(), 400))],
            ),
            Approval::Fetch { host, url } => (
                format!("Connor wants to read web pages of {host}"),
                vec![(BodyKind::Dim, LineHelpers::cut(url, 400))],
            ),
            Approval::TurnGate { reason } => (
                "A check failed before Connor could finish".to_string(),
                text(reason),
            ),
            Approval::Question { question, .. } => (question.clone(), Vec::new()),
        }
    }

    fn options(approval: &Approval, scope: &str) -> Vec<PanelOption> {
        use Decision::{AllowAlways, AllowOnce, Deny};
        let decide = |label: &str, decision| PanelOption::new(label, PanelAct::Decide(decision));
        let mut options = match approval {
            Approval::Write { path, .. } => {
                let mut options = vec![decide("Allow this edit", AllowOnce)];
                if let Some(folder) = GrantHelpers::widened_scope(scope, path) {
                    let place = if folder == "." {
                        "Allow every edit in the whole repo from now on".to_string()
                    } else {
                        format!("Allow every edit in {folder} from now on")
                    };
                    options.push(decide(&place, AllowAlways).detail("this thread only"));
                }
                options.push(decide("Don't allow it", Deny));
                options
            }
            Approval::Command { .. } => vec![
                decide("Run it", AllowOnce),
                decide("Always run this exact command", AllowAlways).detail("this thread only"),
                decide("Don't run it", Deny),
            ],
            Approval::Unsandboxed { .. } => vec![
                decide("Don't run it", Deny),
                decide("Run it without the sandbox", AllowOnce),
                decide(
                    "Always run this exact command without the sandbox",
                    AllowAlways,
                )
                .detail("this thread only"),
            ],
            Approval::Mcp { tool, .. } => vec![
                decide("Allow this call", AllowOnce),
                decide(&format!("Always allow {tool}"), AllowAlways).detail("this thread only"),
                decide("Don't allow it", Deny),
            ],
            Approval::Fetch { .. } => vec![
                decide("Allow this site", AllowAlways).detail("this thread only"),
                decide("Don't allow it", Deny),
            ],
            Approval::TurnGate { .. } => vec![
                decide("Send Connor back to fix it", Deny),
                decide("Finish anyway", AllowOnce),
            ],
            Approval::Question { choices, .. } => {
                let mut options: Vec<PanelOption> = choices
                    .iter()
                    .enumerate()
                    .map(|(at, c)| {
                        PanelOption::new(c.label.clone(), PanelAct::Answer(at))
                            .detail(c.detail.clone().unwrap_or_default())
                    })
                    .collect();
                options.push(decide("Let Connor decide", Deny));
                options
            }
        };
        if !matches!(
            approval,
            Approval::Question { .. } | Approval::TurnGate { .. }
        ) {
            options.push(PanelOption::new(
                "Don't allow it, and tell Connor what to do instead",
                PanelAct::Tell,
            ));
        }
        options
    }

    /// The changed lines of a unified diff with their numbers, without its headers.
    fn diff_body(diff: &str) -> Vec<(BodyKind, String)> {
        DiffHelpers::lines(diff)
            .iter()
            .filter(|l| l.kind != DiffKind::Note)
            .map(|l| {
                let kind = match l.kind {
                    DiffKind::Add => BodyKind::Add,
                    DiffKind::Del => BodyKind::Del,
                    DiffKind::Context | DiffKind::Gap | DiffKind::Note => BodyKind::Dim,
                };
                (kind, l.numbered())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use connor_backend::agent::QuestionChoice;

    fn request(approval: Approval, diff: Option<&str>) -> Panel {
        Panel::request(RequestInput {
            approval,
            scope: "src/delivery",
            diff,
            focused: true,
        })
    }

    #[test]
    fn a_write_request_names_the_folder_always_would_open() {
        let write = |path: &str| Approval::Write {
            path: path.into(),
            reason: "defines the component".into(),
        };
        let panel = request(
            write("src/queue/mod.rs"),
            Some("--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new\n"),
        );
        assert_eq!(
            panel.title,
            "Connor wants to edit a file outside src/delivery"
        );
        assert_eq!(
            panel.options[1].label,
            "Allow every edit in src from now on"
        );
        let path = BodyKind::Path {
            added: 1,
            removed: 1,
        };
        assert_eq!(panel.body[0], (path, "src/queue/mod.rs".to_string()));
        assert_eq!(panel.body[2], (BodyKind::Del, "   1 - old".to_string()));
        assert_eq!(panel.body[3], (BodyKind::Add, "   1 + new".to_string()));
        let root = request(write("README.md"), None);
        assert!(root.options[1].label.contains("the whole repo"));
        // Inside the scope "always" would remember nothing, so it is not offered.
        let inside = request(write("src/delivery/.connor.jsonc"), None);
        assert!(
            inside
                .options
                .iter()
                .all(|o| o.act != PanelAct::Decide(Decision::AllowAlways))
        );
        assert_eq!(inside.body[1].1, "defines the component");
    }

    #[test]
    fn a_web_page_request_offers_the_site_and_not_one_call() {
        let panel = request(
            Approval::Fetch {
                host: "example.com".into(),
                url: "https://example.com/a".into(),
            },
            None,
        );
        assert_eq!(panel.title, "Connor wants to read web pages of example.com");
        assert_eq!(panel.body[0].1, "https://example.com/a");
        let acts: Vec<&PanelAct> = panel.options.iter().map(|o| &o.act).collect();
        assert_eq!(*acts[0], PanelAct::Decide(Decision::AllowAlways));
        assert_eq!(*acts[1], PanelAct::Decide(Decision::Deny));
        assert!(!acts.contains(&&PanelAct::Decide(Decision::AllowOnce)));
    }

    #[test]
    fn a_long_edit_can_be_opened_and_a_question_lists_its_choices() {
        let long = "+x\n".repeat(BODY_ROWS + 1);
        let panel = request(
            Approval::Write {
                path: "b".into(),
                reason: String::new(),
            },
            Some(&long),
        );
        assert_eq!(panel.options.last().unwrap().act, PanelAct::ShowEdit);
        let choice = |label: &str| QuestionChoice {
            label: label.into(),
            detail: Some("why".into()),
        };
        let panel = request(
            Approval::Question {
                question: "For whom?".into(),
                choices: vec![choice("Just me"), choice("Everyone")],
                allow_note: false,
            },
            None,
        );
        let labels: Vec<&str> = panel.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, ["Just me", "Everyone", "Let Connor decide"]);
        assert_eq!(panel.options[1].act, PanelAct::Answer(1));
        assert_eq!(panel.options[0].detail, "why");
    }
}
