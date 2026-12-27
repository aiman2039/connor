//! The choice panel under the conversation: a permission request, a question from the
//! agent, or a confirmation. The user picks one option with ↑ ↓ and Enter, or its number.

use std::time::{Duration, Instant};

use connor_backend::agent::{Approval, Decision, GrantHelpers};

use super::lines::LineHelpers;

/// A request that has just appeared takes no Enter and no number for this long, so a key
/// the user was already typing does not answer it. Tests press keys at once.
const GUARD: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_millis(500)
};

/// Body lines a panel shows; a longer edit gets a "Show the whole edit" option.
pub const BODY_ROWS: usize = 10;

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
    /// `/delete` after its checks; `true` = `--force`.
    Delete(bool),
    /// Hide the open thread from the list.
    Archive,
    /// Nothing: the panel closes.
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Text,
    Dim,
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
    /// The panel gets the keys. A request loses them while the user writes a message.
    pub focused: bool,
    shown_at: Instant,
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
            focused: true,
            shown_at: Instant::now(),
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
            focused,
            shown_at: Instant::now(),
        }
    }

    /// False just after the panel appeared (see [`GUARD`]).
    pub fn ready(&self) -> bool {
        self.approval.is_none() || self.shown_at.elapsed() >= GUARD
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

    /// The changed lines of a unified diff, without its headers.
    fn diff_body(diff: &str) -> Vec<(BodyKind, String)> {
        diff.lines()
            .filter(|l| {
                !l.starts_with("---")
                    && !l.starts_with("+++")
                    && !l.starts_with("@@")
                    && !l.starts_with('\\')
            })
            .map(|l| {
                let kind = match l.chars().next() {
                    Some('+') => BodyKind::Add,
                    Some('-') => BodyKind::Del,
                    _ => BodyKind::Dim,
                };
                (kind, l.replace('\t', "    "))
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
        assert_eq!(panel.body[1], (BodyKind::Del, "-old".to_string()));
        assert_eq!(panel.body[2], (BodyKind::Add, "+new".to_string()));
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
