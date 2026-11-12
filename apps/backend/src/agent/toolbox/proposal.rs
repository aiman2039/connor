//! The `propose_plan` tool: the model states its plan as steps with the files each one
//! touches.
//!
//! Each call sends the full plan (replace semantics). The plan is saved on the thread and
//! shown by the UIs ([`crate::agent::AgentEvent::Proposal`]); it never changes repo files, so
//! it runs in plan mode and needs no approval. It names files only: Connor rules are not
//! read or changed by a plan.
//!
//! The user may also write or change the plan in the UI (`PUT …/proposal`,
//! [`ProposalHelpers::parse_user`]): a user step may name no file yet, or a component
//! folder. The next message to the agent then starts with the plan
//! ([`ProposalHelpers::take_user_note`]).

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
/// Most arrows one plan may hold.
const MAX_LINKS: usize = 30;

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

/// An arrow between two steps (1-based) with a note: a loop back (`4 → 2: repeat until
/// the tests pass`) or a jump ahead. Steps still run in order; an arrow says when to go
/// elsewhere.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PlanLink {
    pub from: usize,
    pub to: usize,
    /// When or why to follow the arrow; may be empty.
    #[serde(default)]
    pub note: String,
}

impl PlanLink {
    /// One text line: `After step 4, go back to step 2: repeat until the tests pass`.
    pub fn line(&self) -> String {
        let way = if self.to < self.from {
            "go back to"
        } else {
            "go to"
        };
        let note = if self.note.is_empty() {
            String::new()
        } else {
            format!(": {}", self.note)
        };
        format!("After step {}, {way} step {}{note}", self.from, self.to)
    }
}

/// The plan of the thread: the model's (`propose_plan` tool; each call replaces it) or
/// the user's (written or changed in the UI).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PlanProposal {
    pub title: String,
    pub steps: Vec<PlanStep>,
    /// How to verify the result; may be empty.
    #[serde(default)]
    pub verify: String,
    /// Arrows between steps (loops, jumps); none by default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<PlanLink>>", optional))]
    pub links: Vec<PlanLink>,
    /// The user wrote or changed the plan and the agent has not been told yet: the next
    /// message carries it. Never set from a `propose_plan` call.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>", optional))]
    pub edited_by_user: bool,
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
        lines.extend(self.links.iter().map(PlanLink::line));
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

    pub fn spec() -> ToolSpec {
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
                "verify": { "type": "string", "description": "How to verify the result" },
                "links": { "type": "array", "description": "Optional arrows between steps (1-based), e.g. a loop: from 4 to 2 with note 'repeat until the tests pass'", "items": { "type": "object", "properties": {
                    "from": { "type": "integer", "minimum": 1 },
                    "to": { "type": "integer", "minimum": 1 },
                    "note": { "type": "string", "description": "When or why to follow the arrow" } },
                    "required": ["from", "to"], "additionalProperties": false } } },
                "required": ["title", "steps"], "additionalProperties": false }),
        }
    }

    /// The new plan from a `propose_plan` call, or `None` for a plan with no steps (it
    /// clears the saved one). Texts are trimmed; a step needs a text and at least one
    /// repo-relative file.
    pub fn parse(input: &Value) -> Result<Option<PlanProposal>, String> {
        Self::parse_with(input, true)
    }

    /// The plan the user wrote or changed in the UI: as [`Self::parse`], but a step may
    /// name no file yet, and a path may be a folder (a component). Paths stay
    /// repo-relative: no absolute path and no `..` part. The plan is marked
    /// `edited_by_user`.
    pub fn parse_user(input: &Value) -> Result<Option<PlanProposal>, String> {
        Ok(Self::parse_with(input, false)?.map(|plan| PlanProposal {
            edited_by_user: true,
            ..plan
        }))
    }

    /// The note that starts the next message after the user changed the plan, and clears
    /// the mark; `None` when the agent already knows the plan.
    pub fn take_user_note(thread: &mut AgentThread) -> Option<String> {
        let proposal = thread.proposal.as_mut().filter(|p| p.edited_by_user)?;
        proposal.edited_by_user = false;
        Some(format!(
            "[plan] The user wrote or changed the plan; this is the plan now (a path may be a folder):\n{}",
            proposal.lines().join("\n")
        ))
    }

    fn parse_with(input: &Value, files_required: bool) -> Result<Option<PlanProposal>, String> {
        let PlanProposal {
            title,
            steps,
            verify,
            links,
            ..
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
            .map(|(index, step)| Self::step(index + 1, step, files_required))
            .collect::<Result<Vec<_>, _>>()?;
        let links = Self::links(links, steps.len())?;
        Ok(Some(PlanProposal {
            title,
            steps,
            verify: verify.to_string(),
            links,
            edited_by_user: false,
        }))
    }

    fn step(number: usize, step: PlanStep, files_required: bool) -> Result<PlanStep, String> {
        let PlanStep { text, files, kind } = step;
        let text = Self::text(&format!("step {number}"), &text, MAX_TEXT_CHARS)?;
        if files.is_empty() && files_required {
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

    /// Arrows with both ends on a step and a trimmed note; a self-arrow is refused.
    fn links(links: Vec<PlanLink>, steps: usize) -> Result<Vec<PlanLink>, String> {
        if links.len() > MAX_LINKS {
            return Err(format!(
                "the plan has {} arrows; keep it to {MAX_LINKS} or fewer",
                links.len()
            ));
        }
        links
            .into_iter()
            .map(|link| {
                let on_step = |n: usize| (1..=steps).contains(&n);
                if !on_step(link.from) || !on_step(link.to) {
                    return Err(format!(
                        "arrow {} → {}: the plan has steps 1 to {steps}",
                        link.from, link.to
                    ));
                }
                if link.from == link.to {
                    return Err(format!("arrow {0} → {0} goes nowhere", link.from));
                }
                let note = link.note.trim().to_string();
                if note.chars().count() > MAX_TEXT_CHARS {
                    return Err(format!(
                        "the note of arrow {} → {} is longer than {MAX_TEXT_CHARS} characters",
                        link.from, link.to
                    ));
                }
                Ok(PlanLink { note, ..link })
            })
            .collect()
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

    /// A repo-relative path without a leading `./` or a trailing `/`; an absolute path or
    /// one with a `..` part is refused.
    fn file(number: usize, file: &str) -> Result<String, String> {
        let file = file.trim();
        let file = file.strip_prefix("./").unwrap_or(file);
        let file = file.strip_suffix('/').unwrap_or(file);
        let outside = file.starts_with('/') || file.split('/').any(|part| part == "..");
        if file.is_empty() || outside {
            return Err(format!(
                "step {number}: `{file}` is not a repo-relative file path"
            ));
        }
        Ok(file.to_string())
    }

    /// The tool result: the plan as the user sees it.
    pub fn result(proposal: Option<&PlanProposal>) -> String {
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
    fn plan_arrows_are_checked_and_rendered() {
        let steps = json!([
            { "text": "write", "files": ["a.rs"] },
            { "text": "test", "files": ["a.rs"] },
        ]);
        let plan = ProposalHelpers::parse(&json!({
            "title": "t",
            "steps": steps,
            "links": [{ "from": 2, "to": 1, "note": " repeat until the tests pass " }],
        }))
        .unwrap()
        .unwrap();
        assert_eq!(
            plan.lines().last().unwrap(),
            "After step 2, go back to step 1: repeat until the tests pass"
        );
        for (links, want) in [
            (json!([{ "from": 1, "to": 3 }]), "steps 1 to 2"),
            (json!([{ "from": 0, "to": 1 }]), "steps 1 to 2"),
            (json!([{ "from": 2, "to": 2 }]), "goes nowhere"),
        ] {
            let err =
                ProposalHelpers::parse(&json!({ "title": "t", "steps": steps, "links": links }))
                    .unwrap_err();
            assert!(err.contains(want), "{err}");
        }
        // No arrows: the field is left out of the saved plan.
        let bare = ProposalHelpers::parse(&json!({ "title": "t", "steps": steps }))
            .unwrap()
            .unwrap();
        assert!(serde_json::to_value(&bare).unwrap().get("links").is_none());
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
            links: Vec::new(),
            edited_by_user: false,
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

    #[test]
    fn a_user_plan_may_name_folders_or_no_file_and_reaches_the_agent_once() {
        let input = json!({
            "title": "My plan",
            "steps": [
                { "text": "look at the backend", "files": ["apps/backend/"] },
                { "text": "decide later", "files": [] },
            ],
        });
        assert!(
            ProposalHelpers::parse(&input).is_err(),
            "the model's plan still needs a file per step"
        );
        let plan = ProposalHelpers::parse_user(&input).unwrap().unwrap();
        assert!(plan.edited_by_user);
        assert_eq!(plan.steps[0].files, ["apps/backend"]);
        assert!(plan.steps[1].files.is_empty());
        for bad in ["/etc", "apps/../..", "../x"] {
            let input = json!({ "title": "t", "steps": [{ "text": "x", "files": [bad] }] });
            assert!(ProposalHelpers::parse_user(&input).is_err(), "{bad}");
        }
        assert_eq!(
            ProposalHelpers::parse_user(&json!({ "title": "", "steps": [] })).unwrap(),
            None
        );

        let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "goal".to_string());
        assert_eq!(ProposalHelpers::take_user_note(&mut thread), None);
        thread.proposal = Some(plan);
        let note = ProposalHelpers::take_user_note(&mut thread).unwrap();
        assert!(note.starts_with("[plan] The user wrote or changed the plan"));
        assert!(note.contains("1. look at the backend (edit: apps/backend)"));
        assert_eq!(
            ProposalHelpers::take_user_note(&mut thread),
            None,
            "only once"
        );
        assert!(!thread.proposal.unwrap().edited_by_user);
    }
}
