//! The check-and-repair loop of `connor init --auto` (#597). After the populate and rule
//! passes, `connor check` (all stages) runs; an error in a spec line this run wrote, or a
//! coverage gap (C0034) of a component this run filled, goes back to the model with the
//! finding. The model may add `never`, `never effect`, `effects` and `layer` lines and
//! remove lines this run wrote; each change is kept only when the check passes with it
//! ([`Gate`]). Rounds stop when nothing is left to repair, a round repairs nothing, or
//! after `--max-rounds`.
//!
//! Strict: the run never writes `allow`, never turns a rule off, never writes a baseline,
//! never adds `unverified` to pass, and never removes or loosens a line that was there
//! before the run. A finding where the code breaks a rule is never repaired here.

use connor_backend::check::{Code, Diagnostic};
use connor_backend::scope::ScopeHelpers;
use connor_backend::spec::SpecMarkdown;
use serde_json::{Value, json};

use super::gate::{Gate, GateOutcome};
use super::populate::Populate;
use super::rules::{Proposal, Rules};
use super::{Ask, Draft, JsonAsker};

const SYSTEM: &str = "You repair the spec block of Connor components (`.connor.md`) for `connor init --auto`. `connor check` reported the findings below. Change only what the finding asks for. You may add spec lines of these kinds: `never <folder>`, `never effect <set>`, `effects <set>, …` or `effects none`, `layer <name>`. You may remove only lines listed as written by this run. Never write `allow`, `unverified`, `holds`, `uses`, `require` or `acyclic`; never remove another line. Connor runs `connor check` with each change and drops a change that fails.";

/// What the loop did.
#[derive(Debug, Default)]
pub struct RepairOutcome {
    pub rounds: usize,
    pub asks: usize,
    /// `<folder>: <change>`.
    pub kept: Vec<String>,
    /// `<folder>: <change>: <why>`.
    pub dropped: Vec<String>,
    /// The findings the run may repair that are still there.
    pub left: Vec<Diagnostic>,
}

/// One component with findings to repair.
struct Target {
    folder: String,
    findings: Vec<Diagnostic>,
    /// The block lines this run wrote (the model may remove these only).
    written: Vec<String>,
    /// Its part of the prompt.
    part: String,
}

pub struct Repair<'a> {
    pub gate: &'a Gate<'a>,
    pub rules: &'a Rules<'a>,
    pub asker: &'a dyn JsonAsker,
    /// The components this run filled.
    pub filled: &'a [String],
    pub max_rounds: usize,
}

impl Repair<'_> {
    pub fn run(
        &self,
        draft: &mut Draft,
        findings: &mut Vec<Diagnostic>,
    ) -> Result<RepairOutcome, String> {
        let mut outcome = RepairOutcome::default();
        while outcome.rounds < self.max_rounds {
            let targets = self.targets(draft, findings);
            let before: usize = targets.iter().map(|t| t.findings.len()).sum();
            if before == 0 {
                break;
            }
            outcome.rounds += 1;
            for batch in Populate::batches(targets, |t| (t.folder.as_str(), t.part.len())) {
                if let Err(reason) = self.ask(&batch, draft, findings, &mut outcome) {
                    if !self.asker.keeps_going() {
                        return Err(reason);
                    }
                    let folders: Vec<&str> = batch.iter().map(|t| t.folder.as_str()).collect();
                    outcome
                        .dropped
                        .push(format!("{}: repair: {reason}", folders.join(", ")));
                }
            }
            let after = self.repairable(draft, findings).len();
            if after >= before {
                break;
            }
        }
        outcome.left = self.repairable(draft, findings);
        Ok(outcome)
    }

    /// The findings the run may repair: errors in a spec line this run wrote, and the
    /// coverage gaps (C0034) of the components it filled.
    pub fn repairable(&self, draft: &Draft, findings: &[Diagnostic]) -> Vec<Diagnostic> {
        findings
            .iter()
            .filter(|d| !d.code.is_warning() && self.folder_of(draft, d).is_some())
            .cloned()
            .collect()
    }

    /// The component a repairable finding belongs to.
    fn folder_of(&self, draft: &Draft, d: &Diagnostic) -> Option<String> {
        if d.code == Code::C0034 {
            return d
                .component
                .as_ref()
                .filter(|c| self.filled.contains(c))
                .cloned();
        }
        let folder = Draft::spec_folder(&d.file)?;
        let text = draft.read(&d.file)?;
        let line = text
            .lines()
            .nth(d.line?.checked_sub(1)?)?
            .trim()
            .to_string();
        Self::written(draft, &d.file)
            .contains(&line)
            .then_some(folder)
    }

    /// The block lines of `path` that this run wrote, trimmed (each counted).
    fn written(draft: &Draft, path: &str) -> Vec<String> {
        let lines = |text: Option<String>| -> Vec<String> {
            text.and_then(|t| SpecMarkdown::block(&t).ok())
                .map_or_default(|b| b.body)
                .iter()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .collect()
        };
        let mut before = lines(draft.before(path));
        let mut out = Vec::new();
        for line in lines(draft.read(path)) {
            match before.iter().position(|b| *b == line) {
                Some(i) => {
                    before.remove(i);
                }
                None => out.push(line),
            }
        }
        out
    }

    fn targets(&self, draft: &Draft, findings: &[Diagnostic]) -> Vec<Target> {
        let mut out: Vec<Target> = Vec::new();
        for d in self.repairable(draft, findings) {
            let Some(folder) = self.folder_of(draft, &d) else {
                continue;
            };
            match out.iter_mut().find(|t| t.folder == folder) {
                Some(target) => target.findings.push(d),
                None => out.push(Target {
                    written: Self::written(draft, &Draft::spec_path(&folder)),
                    folder,
                    findings: vec![d],
                    part: String::new(),
                }),
            }
        }
        for target in &mut out {
            target.part = Self::part(draft, target);
        }
        out
    }

    fn part(draft: &Draft, target: &Target) -> String {
        let path = Draft::spec_path(&target.folder);
        let block = draft
            .read(&path)
            .and_then(|t| SpecMarkdown::block(&t).ok())
            .map_or_default(|b| b.body.join("\n"));
        let findings: Vec<String> = target
            .findings
            .iter()
            .map(|d| {
                let at = d
                    .line
                    .map_or_else(|| d.file.clone(), |l| format!("{}:{l}", d.file));
                format!("- [{}] {at}: {}", d.code, d.message)
            })
            .collect();
        let written = if target.written.is_empty() {
            "(none)".to_string()
        } else {
            target.written.join("\n")
        };
        format!(
            "### Component `{folder}`\nThe spec block of `{path}`:\n<<<\n{block}\n>>>\nLines this run wrote (you may remove only these):\n{written}\nFindings:\n{findings}\n",
            folder = target.folder,
            findings = findings.join("\n"),
        )
    }

    fn ask(
        &self,
        batch: &[Target],
        draft: &mut Draft,
        findings: &mut Vec<Diagnostic>,
        outcome: &mut RepairOutcome,
    ) -> Result<(), String> {
        let parts: Vec<&str> = batch.iter().map(|t| t.part.as_str()).collect();
        let user = format!(
            "{}\nAnswer with `components`: one object per component above, with `component` set to its folder, `add` (spec lines to add) and `remove` (lines this run wrote to remove).",
            parts.join("\n")
        );
        let answer = self.asker.ask(&Ask {
            system: SYSTEM.to_string(),
            user,
            schema: Self::schema(),
        })?;
        outcome.asks += 1;
        let items = answer
            .get("components")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for target in batch {
            let item = items.iter().find(|item| {
                item.get("component")
                    .and_then(Value::as_str)
                    .map(ScopeHelpers::normalize_rel_folder)
                    .is_some_and(|f| f == target.folder)
            });
            let Some(item) = item else {
                outcome.dropped.push(format!(
                    "{}: the model gave no answer for it",
                    target.folder
                ));
                continue;
            };
            self.remove(
                target,
                &Self::strings(item, "remove"),
                draft,
                findings,
                outcome,
            )?;
            self.add(target, Self::strings(item, "add"), draft, findings, outcome)?;
        }
        Ok(())
    }

    /// Removes the named lines this run wrote, all together, when the check then has
    /// fewer findings and no new one.
    fn remove(
        &self,
        target: &Target,
        lines: &[String],
        draft: &mut Draft,
        findings: &mut Vec<Diagnostic>,
        outcome: &mut RepairOutcome,
    ) -> Result<(), String> {
        let folder = target.folder.as_str();
        let mut ours = Vec::new();
        for line in lines {
            if target.written.iter().any(|w| w == line.trim()) {
                ours.push(line.trim().to_string());
            } else {
                outcome.dropped.push(format!(
                    "{folder}: remove `{line}`: the run removes only lines it wrote"
                ));
            }
        }
        if ours.is_empty() {
            return Ok(());
        }
        let label = format!("remove `{}`", ours.join("`, `"));
        match self.gate.remove(draft, findings, folder, &ours)? {
            None => outcome.kept.push(format!("{folder}: {label}")),
            Some(why) => outcome.dropped.push(format!("{folder}: {label}: {why}")),
        }
        Ok(())
    }

    fn add(
        &self,
        target: &Target,
        lines: Vec<String>,
        draft: &mut Draft,
        findings: &mut Vec<Diagnostic>,
        outcome: &mut RepairOutcome,
    ) -> Result<(), String> {
        let proposal = Proposal {
            folder: target.folder.clone(),
            lines,
        };
        let set = self
            .rules
            .screen(draft, &proposal, None, &mut outcome.dropped);
        let GateOutcome { kept, dropped } = self.gate.add(draft, findings, &[set])?;
        outcome.kept.extend(kept);
        outcome.dropped.extend(dropped);
        Ok(())
    }

    fn strings(item: &Value, key: &str) -> Vec<String> {
        item.get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    }

    fn schema() -> Value {
        let lines = json!({ "type": "array", "items": { "type": "string" } });
        json!({
            "type": "object",
            "properties": {
                "components": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "component": { "type": "string" },
                            "add": lines,
                            "remove": lines
                        },
                        "required": ["component", "add", "remove"]
                    }
                }
            },
            "required": ["components"]
        })
    }
}
