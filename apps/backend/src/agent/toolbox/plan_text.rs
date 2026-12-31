//! A plan as Markdown the user edits: a title, numbered steps, and under a step the files it
//! touches and what it waits for.
//!
//! ```markdown
//! # Rate-limit the API
//!
//! 1. Add the limiter
//!    - create: src/limit.rs
//! 2. Call it
//!    - edit: src/api.rs
//!    - after: 1
//!
//! Go: 2 -> 1: repeat until the tests pass
//! Verify: cargo nextest run
//! ```
//!
//! `after` and `Go` name the steps by the numbers written in the text, so a step can move or
//! go without counting the others again.

use std::fmt::Write as _;

use super::proposal::{PlanLink, PlanProposal, PlanStep, PlanStepKind};

pub(super) struct PlanText;

impl PlanText {
    pub(super) fn render(plan: &PlanProposal) -> String {
        let mut out = format!("# {}\n\n", Self::one_line(&plan.title));
        for (index, step) in plan.steps.iter().enumerate() {
            let _ = writeln!(out, "{}. {}", index + 1, Self::one_line(&step.text));
            if !step.files.is_empty() {
                let _ = writeln!(out, "   - {}: {}", step.kind.label(), step.files.join(", "));
            }
            if let Some(after) = &step.after {
                let list: Vec<String> = after.iter().map(ToString::to_string).collect();
                let list = if list.is_empty() {
                    "none".to_string()
                } else {
                    list.join(", ")
                };
                let _ = writeln!(out, "   - after: {list}");
            }
        }
        if !plan.links.is_empty() || !plan.verify.is_empty() {
            out.push('\n');
        }
        for link in &plan.links {
            let note = Self::one_line(&link.note);
            let _ = writeln!(out, "Go: {} -> {}: {note}", link.from, link.to);
        }
        if !plan.verify.is_empty() {
            let _ = writeln!(out, "Verify: {}", plan.verify);
        }
        out
    }

    /// The plan in `text`, not checked beyond its form.
    pub(super) fn parse(text: &str) -> Result<PlanProposal, String> {
        let mut plan = PlanProposal {
            title: String::new(),
            steps: Vec::new(),
            verify: String::new(),
            links: Vec::new(),
            edited_by_user: true,
        };
        // The number written before each step.
        let mut numbers: Vec<usize> = Vec::new();
        let mut in_verify = false;
        for (index, raw) in text.lines().enumerate() {
            let at = |what: String| format!("line {}: {what}", index + 1);
            let line = raw.trim();
            if in_verify {
                plan.verify.push('\n');
                plan.verify.push_str(raw.trim_end());
            } else if line.is_empty() {
            } else if let Some(title) = line.strip_prefix("# ") {
                plan.title = title.trim().to_string();
            } else if let Some(verify) = line.strip_prefix("Verify:") {
                plan.verify = verify.trim().to_string();
                in_verify = true;
            } else if let Some(link) = line.strip_prefix("Go:") {
                plan.links.push(Self::link(link).map_err(at)?);
            } else if let Some((number, text)) = Self::numbered(line) {
                numbers.push(number);
                plan.steps.push(PlanStep {
                    text: text.to_string(),
                    files: Vec::new(),
                    kind: PlanStepKind::Edit,
                    pos: None,
                    after: None,
                });
            } else if let Some(step) = plan.steps.last_mut() {
                Self::detail(step, line).map_err(at)?;
            } else {
                return Err(at(format!(
                    "`{line}` is not a title (`# …`) or a step (`1. …`)"
                )));
            }
        }
        // From the numbers in the text to places in the list.
        let place = |number: usize| {
            let mut found = (1..).zip(&numbers).filter(|(_, n)| **n == number);
            match (found.next(), found.next()) {
                (Some((place, _)), None) => Ok(place),
                (None, _) => Err(format!("there is no step {number}")),
                _ => Err(format!(
                    "two steps have the number {number}; give each its own"
                )),
            }
        };
        for step in &mut plan.steps {
            if let Some(after) = &mut step.after {
                for number in after {
                    *number = place(*number)?;
                }
            }
        }
        for link in &mut plan.links {
            link.from = place(link.from)?;
            link.to = place(link.to)?;
        }
        Ok(plan)
    }

    /// A line under a step: its files, what it waits for, or more of its text.
    fn detail(step: &mut PlanStep, line: &str) -> Result<(), String> {
        let Some(item) = line.strip_prefix("- ") else {
            step.text.push(' ');
            step.text.push_str(line);
            return Ok(());
        };
        let list = |value: &str| -> Vec<String> {
            let parts = value.split(',').map(str::trim).filter(|p| !p.is_empty());
            parts.map(str::to_string).collect()
        };
        let (key, value) = item.split_once(':').unwrap_or((item, ""));
        step.kind = match key.trim() {
            "after" => {
                let numbers = list(value).into_iter().filter(|n| n != "none");
                let parse =
                    |n: String| n.parse().map_err(|_| format!("`{n}` is not a step number"));
                step.after = Some(numbers.map(parse).collect::<Result<_, _>>()?);
                return Ok(());
            }
            "edit" => PlanStepKind::Edit,
            "create" => PlanStepKind::Create,
            "delete" => PlanStepKind::Delete,
            other => {
                return Err(format!(
                    "`{other}` is not known here; use edit, create, delete or after"
                ));
            }
        };
        if !step.files.is_empty() {
            return Err("a step has one line of files".to_string());
        }
        step.files = list(value);
        Ok(())
    }

    fn numbered(line: &str) -> Option<(usize, &str)> {
        let (number, text) = line.split_once(". ")?;
        Some((number.parse().ok()?, text.trim()))
    }

    fn link(text: &str) -> Result<PlanLink, String> {
        let (ends, note) = text.split_once(':').unwrap_or((text, ""));
        let number = |n: &str| n.trim().parse().ok();
        let ends = ends
            .split_once("->")
            .and_then(|(from, to)| Some((number(from)?, number(to)?)));
        let (from, to) = ends.ok_or("write it as `Go: 4 -> 2: when`")?;
        Ok(PlanLink {
            from,
            to,
            note: note.trim().to_string(),
        })
    }

    fn one_line(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::agent::{AgentThread, ProposalHelpers};

    #[test]
    fn a_plan_comes_back_from_its_text() {
        let plan = ProposalHelpers::parse(&json!({
            "title": "Limit",
            "steps": [
                { "text": "add it", "files": ["a.rs", "b.rs"], "kind": "create" },
                { "text": "call it", "files": ["c.rs"], "after": [] },
                { "text": "test", "files": ["d.rs"], "after": [1, 2] },
            ],
            "links": [{ "from": 3, "to": 1, "note": "until: green" }],
            "verify": "cargo test\n\nthen look",
        }))
        .unwrap()
        .unwrap();
        let text = ProposalHelpers::user_text(&plan);
        let mut back = ProposalHelpers::parse_user(&text).unwrap();
        assert!(back.edited_by_user);
        back.edited_by_user = false;
        assert_eq!(back, plan, "{text}");
    }

    #[test]
    fn numbers_in_the_text_name_the_steps_and_mistakes_say_where() {
        let plan =
            ProposalHelpers::parse_user("# T\n5. first\n   goes on\n2. second\n   - after: 5\n")
                .unwrap();
        assert_eq!(plan.steps[0].text, "first goes on");
        assert_eq!(plan.steps[1].after, Some(vec![1]));
        for (text, want) in [
            ("# T\n", "no steps"),
            ("1. a\n", "title"),
            ("# T\nhello\n1. a\n", "line 2"),
            ("# T\n1. a\n   - moves: b\n", "`moves` is not known"),
            ("# T\n1. a\n2. b\n   - after: 9\n", "no step 9"),
            ("# T\n1. a\n1. b\n2. c\n   - after: 1\n", "two steps"),
            ("# T\n1. a\n   - edit: ../x\n", "repo-relative"),
        ] {
            let err = ProposalHelpers::parse_user(text).unwrap_err();
            assert!(err.contains(want), "{text}: {err}");
        }
    }

    #[test]
    fn the_agent_hears_an_edited_plan_once() {
        let mut thread = AgentThread::new("t".to_string(), "a".to_string(), "g".to_string());
        thread.proposal = Some(ProposalHelpers::parse_user("# T\n1. mine\n").unwrap());
        ProposalHelpers::take_user_note(&mut thread);
        let note = thread.pending_context().unwrap();
        assert!(
            note.contains("[plan]") && note.contains("1. mine"),
            "{note}"
        );
        ProposalHelpers::take_user_note(&mut thread);
        assert_eq!(thread.pending_context().unwrap(), note);
    }
}
