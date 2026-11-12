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

/// Where the user put a step's card on the plan canvas (canvas pixels).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PlanPos {
    pub x: i32,
    pub y: i32,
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
    /// The card's place on the plan canvas; none = laid out automatically. Only the UI
    /// sets it; the model never sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub pos: Option<PlanPos>,
    /// The earlier steps (1-based) this one waits for; none = the step before it (plain
    /// order), empty = it starts at once. Steps that do not wait on each other may run in
    /// parallel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub after: Option<Vec<usize>>,
}

impl PlanStep {
    /// Plain order: step `number` waits for the one before it.
    fn default_after(number: usize) -> Vec<usize> {
        if number > 1 {
            vec![number - 1]
        } else {
            Vec::new()
        }
    }

    /// The steps step `number` waits for: `after`, else the step before it.
    pub fn waits_for(&self, number: usize) -> Vec<usize> {
        match &self.after {
            Some(after) => after.clone(),
            None if number > 1 => vec![number - 1],
            None => Vec::new(),
        }
    }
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
    /// True when some steps do not wait on each other in a single line: they may run in
    /// parallel.
    pub fn parallel(&self) -> bool {
        self.steps.iter().enumerate().any(|(index, step)| {
            step.after.is_some() && step.waits_for(index + 1) != PlanStep::default_after(index + 1)
        })
    }

    /// The plan as text lines: the title, one numbered line per step with its text and
    /// parts (and what it waits for, when that is not the step before), the arrows, and the
    /// `verify` line when there is one.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("Plan: {}", self.title)];
        for (index, step) in self.steps.iter().enumerate() {
            let number = index + 1;
            let waits = step.waits_for(number);
            let order = if step.after.is_none() || waits == PlanStep::default_after(number) {
                String::new()
            } else if waits.is_empty() {
                " [starts at once]".to_string()
            } else {
                let list: Vec<String> = waits.iter().map(ToString::to_string).collect();
                format!(" [after {}]", list.join(", "))
            };
            let parts = if step.files.is_empty() {
                String::new()
            } else {
                format!(" ({})", step.files.join(", "))
            };
            lines.push(format!("{number}. {}{parts}{order}", step.text));
        }
        if self.parallel() {
            lines.push(
                "Parallel: steps that do not wait on each other may run at the same time (e.g. one `delegate` child per branch)."
                    .to_string(),
            );
        }
        lines.extend(self.links.iter().map(PlanLink::line));
        if !self.verify.is_empty() {
            lines.push(format!("Verify: {}", self.verify));
        }
        lines
    }
}

/// What approving the plan passes to the agent (`GET …/proposal/preview`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PlanPreview {
    /// The plan as the agent reads it, one line each.
    pub plan: Vec<String>,
    /// The note the approval message starts with: the plan again, when the user changed it
    /// since the agent last saw it; `null` when the agent already has it.
    pub note: Option<String>,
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
                    "kind": { "type": "string", "enum": ["edit", "create", "delete"] },
                    "after": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "description": "Optional: the earlier steps (1-based) this step waits for. Leave out to wait for the step before; [] starts at once. Steps that do not wait on each other may run in parallel." } },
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
        let note = Self::user_note(thread.proposal.as_ref()?);
        if let Some(proposal) = thread.proposal.as_mut() {
            proposal.edited_by_user = false;
        }
        note
    }

    /// The note the next message will start with, without clearing the mark; `None` when
    /// the agent already knows the plan.
    pub fn user_note(proposal: &PlanProposal) -> Option<String> {
        proposal.edited_by_user.then(|| {
            format!(
                "[plan] The user wrote or changed the plan; this is the plan now (a path may be a folder):\n{}",
                proposal.lines().join("\n")
            )
        })
    }

    /// The plan part of what approving passes to the agent, for the UI to show first.
    pub fn preview(proposal: &PlanProposal) -> PlanPreview {
        PlanPreview {
            plan: proposal.lines(),
            note: Self::user_note(proposal),
        }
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
        let PlanStep {
            text,
            files,
            kind,
            pos,
            after,
        } = step;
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
        let after = after
            .map(|mut after| {
                after.sort_unstable();
                after.dedup();
                match after.iter().find(|&&n| n == 0 || n >= number) {
                    Some(bad) => Err(format!(
                        "step {number} waits for step {bad}; a step may wait only for earlier steps"
                    )),
                    None => Ok(after),
                }
            })
            .transpose()?;
        Ok(PlanStep {
            text,
            files,
            kind,
            pos,
            after,
        })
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

    /// A new plan from the model keeps the canvas places the user gave its steps: a step
    /// with the same text as an old one gets that one's place.
    pub fn keep_positions(
        new: Option<PlanProposal>,
        old: Option<&PlanProposal>,
    ) -> Option<PlanProposal> {
        let mut new = new?;
        let Some(old) = old else {
            return Some(new);
        };
        for step in &mut new.steps {
            if step.pos.is_none() {
                step.pos = old
                    .steps
                    .iter()
                    .find(|o| o.text == step.text)
                    .and_then(|o| o.pos);
            }
        }
        Some(new)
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
             1. add the limiter (apps/backend/src/routes/ratelimit.rs)\n\
             2. call it (apps/backend/src/routes/agent.rs)\n\
             Verify: cargo nextest run"
        );

        let cleared = ProposalHelpers::parse(&json!({ "title": "", "steps": [] })).unwrap();
        assert_eq!(cleared, None);
        assert_eq!(ProposalHelpers::result(None), "plan cleared");
    }

    #[test]
    fn a_new_model_plan_keeps_the_places_of_unchanged_steps() {
        let mut old = ProposalHelpers::parse_user(&json!({
            "title": "t",
            "steps": [{ "text": "write", "files": [], "pos": { "x": 10, "y": 20 } }, { "text": "test", "files": [] }],
        }))
        .unwrap()
        .unwrap();
        old.steps[1].pos = Some(PlanPos { x: 1, y: 2 });
        let new = ProposalHelpers::parse(&json!({
            "title": "t",
            "steps": [{ "text": "test", "files": ["a.rs"] }, { "text": "ship", "files": ["a.rs"] }],
        }))
        .unwrap();
        let kept = ProposalHelpers::keep_positions(new, Some(&old)).unwrap();
        assert_eq!(kept.steps[0].pos, Some(PlanPos { x: 1, y: 2 }));
        assert_eq!(kept.steps[1].pos, None);
        assert_eq!(ProposalHelpers::keep_positions(None, Some(&old)), None);
        // Positions never reach the model's view of the plan.
        assert_eq!(
            kept.lines(),
            ["Plan: t", "1. test (a.rs)", "2. ship (a.rs)"]
        );
    }

    #[test]
    fn steps_may_wait_for_earlier_steps_and_run_in_parallel() {
        let plan = ProposalHelpers::parse(&json!({
            "title": "t",
            "steps": [
                { "text": "base", "files": ["a.rs"] },
                { "text": "left", "files": ["b.rs"] },
                { "text": "right", "files": ["c.rs"], "after": [1, 1] },
                { "text": "join", "files": ["d.rs"], "after": [3, 2] },
            ],
        }))
        .unwrap()
        .unwrap();
        assert!(plan.parallel());
        assert_eq!(plan.steps[3].after, Some(vec![2, 3]));
        assert_eq!(
            &plan.lines()[1..],
            [
                "1. base (a.rs)",
                "2. left (b.rs)",
                "3. right (c.rs) [after 1]",
                "4. join (d.rs) [after 2, 3]",
                "Parallel: steps that do not wait on each other may run at the same time (e.g. one `delegate` child per branch).",
            ]
        );
        // The step before, written out, is plain order.
        let plain = ProposalHelpers::parse(&json!({
            "title": "t",
            "steps": [{ "text": "a", "files": ["a.rs"] }, { "text": "b", "files": ["a.rs"], "after": [1] }],
        }))
        .unwrap()
        .unwrap();
        assert!(!plain.parallel());
        assert_eq!(plain.lines()[2], "2. b (a.rs)");
        for after in [json!([2]), json!([0]), json!([3])] {
            let err = ProposalHelpers::parse(&json!({
                "title": "t",
                "steps": [{ "text": "a", "files": ["a.rs"] }, { "text": "b", "files": ["a.rs"], "after": after }],
            }))
            .unwrap_err();
            assert!(err.contains("only for earlier steps"), "{err}");
        }
    }

    #[test]
    fn the_preview_shows_the_plan_and_the_note_only_when_the_agent_has_not_seen_it() {
        let plan = ProposalHelpers::parse_user(&json!({
            "title": "t",
            "steps": [{ "text": "write", "files": [] }, { "text": "test", "files": [] }],
        }))
        .unwrap()
        .unwrap();
        let shown = ProposalHelpers::preview(&plan);
        assert_eq!(shown.plan, ["Plan: t", "1. write", "2. test"]);
        assert!(shown.note.unwrap().starts_with("[plan] The user wrote"));
        let seen = PlanProposal {
            edited_by_user: false,
            ..plan
        };
        assert_eq!(ProposalHelpers::preview(&seen).note, None);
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
            pos: None,
            after: None,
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
        assert!(note.contains("1. look at the backend (apps/backend)"));
        assert_eq!(
            ProposalHelpers::take_user_note(&mut thread),
            None,
            "only once"
        );
        assert!(!thread.proposal.unwrap().edited_by_user);
    }
}
