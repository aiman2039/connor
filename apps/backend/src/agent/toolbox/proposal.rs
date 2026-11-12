//! The `propose_plan` tool: the model states its plan as steps with the files each one
//! touches.
//!
//! Each call sends the full plan (replace semantics). The plan is saved on the thread and
//! shown by the UIs ([`crate::agent::AgentEvent::Proposal`]); it never changes repo files, so
//! it runs in plan mode and needs no approval. It names files only: Connor rules are not
//! read or changed by a plan.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::todo::{TodoItem, TodoStatus};
use crate::agent::AgentThread;
use crate::llm::ToolSpec;

/// Most steps one plan may hold.
const MAX_STEPS: usize = 30;
/// Most files one step may name.
const MAX_FILES: usize = 20;
/// Longest title or step text, in characters.
const MAX_TEXT_CHARS: usize = 300;
/// Longest `verify` text, in characters.
const MAX_VERIFY_CHARS: usize = 1000;

/// What a step does to its files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PlanStepKind {
    #[default]
    Edit,
    Create,
    Delete,
}

impl PlanStepKind {
    /// The word text renderings show after a step (TUI, CLI, tool result).
    pub fn label(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Create => "create",
            Self::Delete => "delete",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PlanStep {
    pub text: String,
    /// Repo-relative files the step touches.
    pub files: Vec<String>,
    #[serde(default)]
    pub kind: PlanStepKind,
}

/// The model's plan for the thread (`propose_plan` tool); each call replaces it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PlanProposal {
    pub title: String,
    pub steps: Vec<PlanStep>,
    /// How to verify the result; may be empty.
    #[serde(default)]
    pub verify: String,
}

impl PlanProposal {
    /// The plan as text lines: the title, one numbered line per step with its kind and
    /// files, and the `verify` line when there is one.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("Plan: {}", self.title)];
        for (index, step) in self.steps.iter().enumerate() {
            lines.push(format!(
                "{}. {} ({}: {})",
                index + 1,
                step.text,
                step.kind.label(),
                step.files.join(", ")
            ));
        }
        if !self.verify.is_empty() {
            lines.push(format!("Verify: {}", self.verify));
        }
        lines
    }
}

pub struct ProposalHelpers;

impl ProposalHelpers {
    /// The user approved the plan (`propose_plan`): plan mode goes off and the steps
    /// become the todo list, all pending. The plan stays on the thread. Refused with no
    /// plan, and for a read-only child (see [`AgentThread::set_plan`]).
    pub fn approve(thread: &mut AgentThread) -> Result<(), String> {
        let Some(proposal) = &thread.proposal else {
            return Err("this thread has no plan to approve".to_string());
        };
        let todos = proposal
            .steps
            .iter()
            .map(|step| TodoItem {
                text: step.text.clone(),
                status: TodoStatus::Pending,
            })
            .collect();
        thread.set_plan(false)?;
        thread.todos = todos;
        Ok(())
    }

    pub(in crate::agent) fn spec() -> ToolSpec {
        ToolSpec {
            name: "propose_plan".to_string(),
            description: "State your plan for the user to review: a title, the steps in order, and for each step the repo-relative files it touches and whether it edits, creates or deletes them. Send the full plan each time (it replaces the old one). The user sees the steps on the component chart. A plan with no steps clears it.".to_string(),
            input_schema: json!({ "type": "object", "properties": {
                "title": { "type": "string", "description": "One line: what the plan achieves" },
                "steps": { "type": "array", "items": { "type": "object", "properties": {
                    "text": { "type": "string", "description": "One line: what the step does" },
                    "files": { "type": "array", "items": { "type": "string" }, "description": "Repo-relative files the step touches" },
                    "kind": { "type": "string", "enum": ["edit", "create", "delete"] } },
                    "required": ["text", "files"], "additionalProperties": false } },
                "verify": { "type": "string", "description": "How to verify the result" } },
                "required": ["title", "steps"], "additionalProperties": false }),
        }
    }

    /// The new plan from a `propose_plan` call, or `None` for a plan with no steps (it
    /// clears the saved one). Texts are trimmed; a step needs a text and at least one
    /// repo-relative file.
    pub(in crate::agent) fn parse(input: &Value) -> Result<Option<PlanProposal>, String> {
        let PlanProposal {
            title,
            steps,
            verify,
        } = serde_json::from_value(input.clone())
            .map_err(|err| format!("invalid `propose_plan` input: {err}"))?;
        if steps.is_empty() {
            return Ok(None);
        }
        if steps.len() > MAX_STEPS {
            return Err(format!(
                "the plan has {} steps; keep it to {MAX_STEPS} or fewer",
                steps.len()
            ));
        }
        let title = Self::text("the title", &title, MAX_TEXT_CHARS)?;
        let verify = verify.trim();
        if verify.chars().count() > MAX_VERIFY_CHARS {
            return Err(format!(
                "`verify` is longer than {MAX_VERIFY_CHARS} characters"
            ));
        }
        let steps = steps
            .into_iter()
            .enumerate()
            .map(|(index, step)| Self::step(index + 1, step))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(PlanProposal {
            title,
            steps,
            verify: verify.to_string(),
        }))
    }

    fn step(number: usize, step: PlanStep) -> Result<PlanStep, String> {
        let PlanStep { text, files, kind } = step;
        let text = Self::text(&format!("step {number}"), &text, MAX_TEXT_CHARS)?;
        if files.is_empty() {
            return Err(format!("step {number} names no file"));
        }
        if files.len() > MAX_FILES {
            return Err(format!(
                "step {number} names {} files; keep it to {MAX_FILES} or fewer",
                files.len()
            ));
        }
        let files = files
            .iter()
            .map(|file| Self::file(number, file))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(PlanStep { text, files, kind })
    }

    /// `text` trimmed; empty or longer than `max` characters is an error that names `what`.
    fn text(what: &str, text: &str, max: usize) -> Result<String, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err(format!("{what} has no text"));
        }
        if text.chars().count() > max {
            return Err(format!("{what} is longer than {max} characters"));
        }
        Ok(text.to_string())
    }

    /// A repo-relative file path without a leading `./`; an absolute path or one with a
    /// `..` part is refused.
    fn file(number: usize, file: &str) -> Result<String, String> {
        let file = file.trim();
        let file = file.strip_prefix("./").unwrap_or(file);
        let outside = file.starts_with('/') || file.split('/').any(|part| part == "..");
        if file.is_empty() || outside {
            return Err(format!(
                "step {number}: `{file}` is not a repo-relative file path"
            ));
        }
        Ok(file.to_string())
    }

    /// The tool result: the plan as the user sees it.
    pub(in crate::agent) fn result(proposal: Option<&PlanProposal>) -> String {
        match proposal {
            None => "plan cleared".to_string(),
            Some(proposal) => format!(
                "plan saved ({} steps); the user reviews it\n{}",
                proposal.steps.len(),
                proposal.lines().join("\n")
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_trims_checks_and_renders_the_plan() {
        let plan = ProposalHelpers::parse(&json!({
            "title": " Rate-limit the agent API ",
            "steps": [
                { "text": " add the limiter ", "files": ["./apps/backend/src/routes/ratelimit.rs"], "kind": "create" },
                { "text": "call it", "files": ["apps/backend/src/routes/agent.rs"] },
            ],
            "verify": " cargo nextest run ",
        }))
        .unwrap()
        .unwrap();
        assert_eq!(plan.title, "Rate-limit the agent API");
        assert_eq!(
            plan.steps[0].files,
            ["apps/backend/src/routes/ratelimit.rs"]
        );
        assert_eq!(plan.steps[1].kind, PlanStepKind::Edit);
        assert_eq!(
            ProposalHelpers::result(Some(&plan)),
            "plan saved (2 steps); the user reviews it\n\
             Plan: Rate-limit the agent API\n\
             1. add the limiter (create: apps/backend/src/routes/ratelimit.rs)\n\
             2. call it (edit: apps/backend/src/routes/agent.rs)\n\
             Verify: cargo nextest run"
        );

        let cleared = ProposalHelpers::parse(&json!({ "title": "", "steps": [] })).unwrap();
        assert_eq!(cleared, None);
        assert_eq!(ProposalHelpers::result(None), "plan cleared");
    }

    #[test]
    fn parse_refuses_bad_plans() {
        let step = |text: &str, files: Value| json!({ "text": text, "files": files });
        for (bad, want) in [
            (
                json!({ "title": " ", "steps": [step("x", json!(["a.rs"]))] }),
                "the title has no text",
            ),
            (
                json!({ "title": "t", "steps": [step(" ", json!(["a.rs"]))] }),
                "step 1 has no text",
            ),
            (
                json!({ "title": "t", "steps": [step("x", json!([]))] }),
                "step 1 names no file",
            ),
            (
                json!({ "title": "t", "steps": [step("x", json!(["/etc/passwd"]))] }),
                "not a repo-relative file path",
            ),
            (
                json!({ "title": "t", "steps": [step("x", json!(["a/../../b.rs"]))] }),
                "not a repo-relative file path",
            ),
            (
                json!({ "title": "t", "steps": [{ "text": "x", "files": ["a.rs"], "kind": "move" }] }),
                "invalid `propose_plan` input",
            ),
            (json!({ "steps": [] }), "invalid `propose_plan` input"),
        ] {
            let err = ProposalHelpers::parse(&bad).unwrap_err();
            assert!(err.contains(want), "{err}");
        }
        let many: Vec<Value> = (0..=MAX_STEPS)
            .map(|i| step(&format!("step {i}"), json!(["a.rs"])))
            .collect();
        assert!(ProposalHelpers::parse(&json!({ "title": "t", "steps": many })).is_err());
    }

    #[test]
    fn approving_a_plan_turns_plan_mode_off_and_seeds_the_todo_list() {
        let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "goal".to_string());
        thread.plan = true;
        assert!(
            ProposalHelpers::approve(&mut thread)
                .unwrap_err()
                .contains("no plan")
        );
        assert!(thread.plan, "a refused approval changes nothing");

        let step = |text: &str| PlanStep {
            text: text.to_string(),
            files: vec!["a/src/lib.rs".to_string()],
            kind: PlanStepKind::Edit,
        };
        thread.proposal = Some(PlanProposal {
            title: "fix".to_string(),
            steps: vec![step("read"), step("fix")],
            verify: String::new(),
        });
        ProposalHelpers::approve(&mut thread).unwrap();
        assert!(!thread.plan);
        let todos: Vec<(&str, TodoStatus)> = thread
            .todos
            .iter()
            .map(|t| (t.text.as_str(), t.status))
            .collect();
        assert_eq!(
            todos,
            [("read", TodoStatus::Pending), ("fix", TodoStatus::Pending)]
        );
        assert!(thread.proposal.is_some(), "the plan stays on the thread");

        // A read-only child stays in plan mode: its plan cannot be approved.
        thread.plan = true;
        thread.plan_locked = true;
        thread.todos.clear();
        assert!(ProposalHelpers::approve(&mut thread).is_err());
        assert!(thread.plan && thread.todos.is_empty());
    }
}
