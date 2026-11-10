//! `/init` (#263 P2): draft or refresh one component's `.connor.md` from the code.
//!
//! No `.connor.md`: [`SpecInitHelpers::create`] writes one as `connor init` does (title,
//! one line, `uses` from the real dependencies); no model. A `.connor.md`: the caller asks
//! its model with [`SpecInitHelpers::refresh_ask`] for new prose (before and after the
//! block), and [`SpecInitHelpers::proposal`] puts the original ```` ```connor ```` block
//! back, with only the missing real `uses` added. [`SpecInitHelpers::apply`] writes a
//! proposal after the user confirms, and only while the file is still the one the
//! proposal was made from. This module never calls a model.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::check::{CheckHelpers, ComponentSummary};
use crate::error::BackendError;
use crate::scip::ScipIndex;
use crate::scope::{ConnorFolderMeta, ScopeHelpers};
use crate::spec::{
    MODEL_REASON, MigrateHelpers, Quote, SPEC_FILE, SpecEditor, SpecMarkdown, SpecParser,
};

use super::sections::{SectionHelpers, SectionProse};

/// Files of the component the refresh prompt lists at most.
const MAX_PROMPT_FILES: usize = 60;

/// The component `/init` works on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitTarget {
    /// Repo-relative folder, `.` for the root.
    pub component: String,
    /// Repo-relative path of its `.connor.md`.
    pub file: String,
    pub title: String,
    pub one_liner: Option<String>,
    /// The `.connor.md` text, when the file exists.
    pub existing: Option<String>,
}

/// What `/init` proposes for an existing `.connor.md`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpecProposal {
    pub component: String,
    pub file: String,
    /// The file as it was when the proposal was made; apply refuses when it changed.
    pub base: String,
    pub content: String,
    /// Unified diff from `base` to `content`; empty when nothing changes.
    pub diff: String,
    /// Real dependencies the block did not list; the proposal adds them to `uses`.
    pub added_uses: Vec<String>,
    /// The model's invariants, added as `unverified "…" reason "proposed by model"`.
    pub added_statements: Vec<String>,
}

/// One component's answer: the prose sections, the invariants and the text after the
/// block ([`SpecInitHelpers::answer_schema`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FillAnswer {
    pub prose: SectionProse,
    /// Statements that stay true; they become `unverified` lines (owner answer on #534).
    pub invariants: Vec<String>,
    pub after: String,
}

impl FillAnswer {
    /// Reads an answer object; `Err` names what is wrong.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let invariants = match value.get("invariants") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            Some(_) => return Err("`invariants` is not a list of strings".to_string()),
        };
        Ok(Self {
            prose: SectionProse {
                overview: text("overview"),
                side_effects: text("sideEffects"),
                notes: text("notes"),
            },
            invariants,
            after: text("after"),
        })
    }
}

/// What [`SpecInitHelpers::fill`] needs.
#[derive(Clone, Copy)]
pub struct FillInput<'a> {
    pub workspace_root: &'a Path,
    pub folder: &'a str,
    pub title: &'a str,
    /// The current `.connor.md` text.
    pub base: &'a str,
    /// Real dependencies of the component.
    pub uses: &'a [String],
    pub answer: &'a FillAnswer,
}

/// The new `.connor.md` text and what it adds to the block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilledSpec {
    pub content: String,
    pub added_uses: Vec<String>,
    pub added_statements: Vec<String>,
}

/// The model request for a refresh: the caller sends it with a JSON-object ask.
#[derive(Clone, Debug)]
pub struct RefreshAsk {
    pub system: String,
    pub user: String,
    /// JSON Schema of the answer: `{ "before": string, "after": string }`.
    pub schema: Value,
}

/// `POST /api/init/apply`, and the terminal's `y`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyProposal {
    pub component: String,
    pub base: String,
    pub content: String,
}

/// What [`SpecInitHelpers::refresh_ask`] and [`SpecInitHelpers::proposal`] need.
pub struct RefreshInput<'a> {
    pub workspace_root: &'a Path,
    pub target: &'a InitTarget,
    /// Real dependencies of the component ([`SpecInitHelpers::real_uses`]).
    pub uses: &'a [String],
}

const SYSTEM: &str = "You edit the prose of a Connor component spec file (`.connor.md`). The file is Markdown with exactly one fenced ```connor block that holds the machine-checked spec; you never write or change that block. Write in plain, short sentences (ASD-STE100 Simplified Technical English). State only what the file list, the spec block and the current text show; do not invent features.";

/// What the answer holds; the same for `/init` and `connor init --auto`.
pub const FILL_INSTRUCTIONS: &str = "Write the prose sections of this component's `.connor.md` so they help a coding agent that works in this component. Connor adds the title, the headings, and the generated sections (Interface, Invariants, Verification). Keep facts from the current text that are still true.\n- `overview`: what the component does and why (one or two short paragraphs).\n- `invariants`: up to 5 short statements of behaviour that stay true and that a test could prove (for example \"A second run creates nothing\"). Leave out what a structural rule says (`uses`, `never`, `layer`, `effects`, `expose`). Connor adds each as an `unverified` line in the block.\n- `sideEffects`: what the component changes outside itself: files, processes, network. Write \"None.\" when it has none.\n- `notes`: \"Notes for agents\": how to work here, what to keep in mind (a short list).\n- `after`: Markdown after the block (often empty).\nDo not write headings, a ```connor block or any spec lines.";

pub struct SpecInitHelpers;

impl SpecInitHelpers {
    /// Blocking: the named component folder, or the component that holds `scope`.
    pub fn target(
        workspace_root: &Path,
        scope: &str,
        component: Option<&str>,
    ) -> Result<InitTarget, BackendError> {
        let list = CheckHelpers::component_list(workspace_root)?;
        let folder = match component.map(str::trim).filter(|c| !c.is_empty()) {
            Some(name) => {
                let folder = ScopeHelpers::normalize_rel_folder(name);
                if !list.iter().any(|c| c.folder == folder) {
                    return Err(BackendError::NotFound {
                        item: format!(
                            "component `{folder}` (no `.connor.jsonc` there; `connor init` adds one)"
                        ),
                    });
                }
                folder
            }
            None => CheckHelpers::holding_component(&list, scope),
        };
        let summary = list.iter().find(|c| c.folder == folder);
        let Some(ComponentSummary {
            title, one_liner, ..
        }) = summary
        else {
            return Err(BackendError::NotFound {
                item: format!(
                    "a component for `{scope}` (no `.connor.jsonc` on the way to the root; run `connor init`)"
                ),
            });
        };
        let file = Self::spec_path(&folder);
        let existing = std::fs::read_to_string(workspace_root.join(&file)).ok();
        Ok(InitTarget {
            title: title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| folder.clone()),
            one_liner: one_liner.clone().filter(|o| !o.trim().is_empty()),
            component: folder,
            file,
            existing,
        })
    }

    /// Blocking (may run the indexers): the components `folder` really depends on.
    pub fn real_uses(
        workspace_root: &Path,
        scip: &ScipIndex,
        folder: &str,
    ) -> Result<Vec<String>, BackendError> {
        let layout = CheckHelpers::layout(workspace_root)?;
        let folders: Vec<&str> = layout.components.iter().map(String::as_str).collect();
        let edges = CheckHelpers::dependencies(workspace_root, scip, &folders)?;
        let mut uses: Vec<String> = edges
            .into_iter()
            .filter(|(from, to)| from == folder && to != folder)
            .map(|(_, to)| to)
            .collect();
        uses.sort();
        uses.dedup();
        Ok(uses)
    }

    /// Writes a new `.connor.md` as `connor init` does and returns its text. Fails,
    /// without overwriting, when the file exists.
    pub fn create(
        workspace_root: &Path,
        target: &InitTarget,
        uses: &[String],
    ) -> Result<String, BackendError> {
        let content = MigrateHelpers::spec_document(
            &target.component,
            &ConnorFolderMeta {
                title: Some(target.title.clone()),
                one_liner: target.one_liner.clone(),
                declared_deps: uses.to_vec(),
                ..ConnorFolderMeta::default()
            },
        );
        let path = workspace_root.join(&target.file);
        let io = |source| BackendError::Io {
            path: path.display().to_string(),
            source,
        };
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut out| out.write_all(content.as_bytes()))
            .map_err(io)?;
        Ok(content)
    }

    /// The model request that asks for new prose around the block.
    pub fn refresh_ask(input: &RefreshInput<'_>) -> Result<RefreshAsk, BackendError> {
        let RefreshInput {
            workspace_root,
            target,
            uses,
        } = input;
        let existing = Self::existing(target)?;
        let files = Self::component_files(workspace_root, &target.component);
        let user = format!(
            "Component folder: `{component}`\nTitle: {title}\nOne line: {one_liner}\nReal dependencies (from the code): {uses}\n\nFiles in the component (up to {MAX_PROMPT_FILES}):\n{files}\n\nThe current `{file}`:\n<<<\n{existing}\n>>>\n\n{FILL_INSTRUCTIONS}",
            component = target.component,
            title = target.title,
            one_liner = target.one_liner.as_deref().unwrap_or("(none)"),
            uses = if uses.is_empty() {
                "(none)".to_string()
            } else {
                uses.join(", ")
            },
            files = if files.is_empty() {
                "(none)".to_string()
            } else {
                files.join("\n")
            },
            file = target.file,
        );
        Ok(RefreshAsk {
            system: SYSTEM.to_string(),
            user,
            schema: Self::answer_schema(),
        })
    }

    /// The new text from the model's answer: the section template (#534) around the
    /// current block, with the missing real `uses` added and the model's invariants as
    /// `unverified "…" reason "proposed by model"` lines. Nothing is written.
    pub fn proposal(
        input: &RefreshInput<'_>,
        answer: &Value,
    ) -> Result<SpecProposal, BackendError> {
        let RefreshInput {
            workspace_root,
            target,
            uses,
        } = input;
        let base = Self::existing(target)?;
        let not_usable = |reason: String| BackendError::Provider {
            reason: format!("the model's text is not usable: {reason}"),
        };
        let answer = FillAnswer::from_value(answer).map_err(not_usable)?;
        let filled = Self::fill(&FillInput {
            workspace_root,
            folder: &target.component,
            title: &target.title,
            base,
            uses,
            answer: &answer,
        })
        .map_err(not_usable)?;
        Ok(SpecProposal {
            component: target.component.clone(),
            file: target.file.clone(),
            base: base.to_string(),
            diff: Self::diff(&target.file, base, &filled.content),
            content: filled.content,
            added_uses: filled.added_uses,
            added_statements: filled.added_statements,
        })
    }

    /// The JSON Schema of one component's answer ([`FillAnswer`]).
    pub fn answer_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "overview": { "type": "string" },
                "invariants": { "type": "array", "items": { "type": "string" } },
                "sideEffects": { "type": "string" },
                "notes": { "type": "string" },
                "after": { "type": "string" }
            },
            "required": ["overview", "invariants", "sideEffects", "notes"]
        })
    }

    /// `base` in the section template: the model's prose and the generated sections
    /// before the block, the block with the missing real `uses` and the new invariants,
    /// then `after`. `Err` when the result does not parse or the block changed otherwise.
    pub fn fill(input: &FillInput<'_>) -> Result<FilledSpec, String> {
        let FillInput {
            workspace_root,
            folder,
            title,
            base,
            uses,
            answer,
        } = *input;
        if answer.prose.overview.trim().is_empty() {
            return Err("the model gave no overview".to_string());
        }
        let (with_uses, added_uses) = Self::add_missing_uses(base, folder, uses);
        let with_statements =
            SpecEditor::add_unverified(&with_uses, folder, &answer.invariants, MODEL_REASON)
                .unwrap_or(with_uses);
        let spec = SpecParser::parse(&with_statements, folder).map_err(|errors| {
            errors
                .iter()
                .map(|e| format!("line {}: {}", e.line, e.message))
                .collect::<Vec<_>>()
                .join("; ")
        })?;
        let before_texts: Vec<String> = SpecParser::parse(base, folder)
            .map(|old| old.unverified.into_iter().map(|u| u.text).collect())
            .unwrap_or_default();
        let added_statements: Vec<String> = spec
            .unverified
            .iter()
            .filter(|u| !before_texts.contains(&u.text))
            .map(|u| u.text.clone())
            .collect();
        let block = Self::block_text(&with_statements).map_err(|err| err.to_string())?;
        let generated = SectionHelpers::generated(workspace_root, &spec);
        let mut content = format!(
            "{}\n{block}",
            SectionHelpers::before(title, &answer.prose, &generated)
        );
        let after = answer.after.trim();
        if !after.is_empty() {
            content.push_str(&format!("\n{after}\n"));
        }
        Self::validate(folder, base, &content)?;
        Ok(FilledSpec {
            content,
            added_uses,
            added_statements,
        })
    }

    /// Writes a confirmed proposal. Refuses when the file changed since the proposal,
    /// or when the new text changes the block other than in `uses` and new model statements.
    pub fn apply(workspace_root: &Path, apply: &ApplyProposal) -> Result<String, BackendError> {
        let ApplyProposal {
            component,
            base,
            content,
        } = apply;
        let component = ScopeHelpers::normalize_rel_folder(component);
        let file = Self::spec_path(&component);
        let path = workspace_root.join(&file);
        let current = std::fs::read_to_string(&path).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })?;
        if current != *base {
            return Err(BackendError::Conflict {
                reason: format!("`{file}` changed since the proposal; run /init again"),
            });
        }
        Self::validate(&component, base, content)
            .map_err(|reason| BackendError::BadRequest { reason })?;
        std::fs::write(&path, content).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(file)
    }

    fn spec_path(folder: &str) -> String {
        if folder == "." {
            SPEC_FILE.to_string()
        } else {
            format!("{folder}/{SPEC_FILE}")
        }
    }

    fn existing(target: &InitTarget) -> Result<&str, BackendError> {
        target
            .existing
            .as_deref()
            .ok_or_else(|| BackendError::BadRequest {
                reason: format!("`{}` does not exist yet; /init creates it", target.file),
            })
    }

    /// `text` with each real dependency it does not list added to `uses` (a folder the
    /// spec lists under `never`, or an edit that would not parse, is left out).
    fn add_missing_uses(text: &str, folder: &str, uses: &[String]) -> (String, Vec<String>) {
        let listed: Vec<String> = SpecParser::parse(text, folder)
            .map(|spec| spec.uses.into_iter().map(|u| u.folder).collect())
            .unwrap_or_default();
        let mut out = text.to_string();
        let mut added = Vec::new();
        for target in uses.iter().filter(|u| !listed.contains(u)) {
            if let Some(edited) = SpecEditor::add_uses(&out, folder, target) {
                out = edited;
                added.push(target.clone());
            }
        }
        (out, added)
    }

    /// The block with its fences, as lines of `text`, ending with a newline.
    fn block_text(text: &str) -> Result<String, BackendError> {
        let block = SpecMarkdown::block(text).map_err(|err| BackendError::BadRequest {
            reason: format!(
                "the current `.connor.md` has no usable ```connor block: line {}: {}",
                err.line, err.message
            ),
        })?;
        let lines: Vec<&str> = text
            .lines()
            .skip(block.fence_line - 1)
            .take(block.close_line - block.fence_line + 1)
            .collect();
        Ok(format!("{}\n", lines.join("\n")))
    }

    /// The new text parses, and its block equals the base block except for `uses` lines
    /// and added `unverified "…" reason "proposed by model"` lines.
    fn validate(folder: &str, base: &str, content: &str) -> Result<(), String> {
        SpecParser::parse(content, folder).map_err(|errors| {
            errors
                .iter()
                .map(|e| format!("line {}: {}", e.line, e.message))
                .collect::<Vec<_>>()
                .join("; ")
        })?;
        let body = |text: &str| -> Result<Vec<String>, String> {
            SpecMarkdown::block(text)
                .map(|block| block.body)
                .map_err(|err| format!("line {}: {}", err.line, err.message))
        };
        let (old, new) = (body(base)?, body(content)?);
        let model_tail = format!(" reason {}", Quote::text(MODEL_REASON));
        let kept = |lines: &[String], added_ok: bool| -> Vec<String> {
            lines
                .iter()
                .filter(|l| !l.trim_start().starts_with("uses "))
                .filter(|l| {
                    !(added_ok
                        && l.starts_with("unverified ")
                        && l.trim_end().ends_with(&model_tail)
                        && !old.contains(l))
                })
                .cloned()
                .collect()
        };
        if kept(&old, false) != kept(&new, true) {
            return Err(
                "the ```connor block changed other than in `uses` and new model statements"
                    .to_string(),
            );
        }
        Ok(())
    }

    fn diff(file: &str, base: &str, content: &str) -> String {
        if base == content {
            return String::new();
        }
        similar::TextDiff::from_lines(base, content)
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{file}"), &format!("b/{file}"))
            .to_string()
    }

    /// Repo-relative files of the component (git-ignore aware, hidden skipped), sorted.
    pub fn component_files(workspace_root: &Path, folder: &str) -> Vec<String> {
        let dir = workspace_root.join(folder);
        let mut files: Vec<String> = ignore::WalkBuilder::new(&dir)
            .max_depth(Some(4))
            .build()
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .filter_map(|e| {
                e.path()
                    .strip_prefix(workspace_root)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
            })
            .take(MAX_PROMPT_FILES * 4)
            .collect();
        files.sort();
        files.truncate(MAX_PROMPT_FILES);
        files
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn fixture(files: &[(&str, &str)]) -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("init-spec-test");
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    const EXISTING: &str = "# A\n\nOld text.\n\n```connor\ncomponent a\npurpose \"the a\"\nnever c\n```\n\nTail notes.\n";

    const PROPOSED: &str = "# A

## Overview

Does a.

## Interface

<!-- connor:interface -->
No `expose` list: other components may use every public item.

No public Rust items in `connor-api.json`.
<!-- /connor:interface -->

## Invariants

<!-- connor:invariants -->
From the block below:

- Never writes outside a (unverified: proposed by model)
<!-- /connor:invariants -->

## Side effects

None.

## Verification

<!-- connor:verification -->
No component checks in `.connor.jsonc`.
<!-- /connor:verification -->

## Notes for agents

- Keep it small.

```connor
component a
purpose \"the a\"
uses b
never c
unverified \"Never writes outside a\" reason \"proposed by model\"
```
";

    fn repo() -> crate::scope::TestRepo {
        fixture(&[
            (".connor.jsonc", r#"{ "title": "Root", "oneLiner": "r" }"#),
            (
                "a/.connor.jsonc",
                r#"{ "title": "A", "oneLiner": "the a" }"#,
            ),
            ("a/.connor.md", EXISTING),
            ("a/src/lib.rs", "pub fn a() {}\n"),
            (
                "b/.connor.jsonc",
                r#"{ "title": "B", "oneLiner": "the b" }"#,
            ),
            ("c/.connor.jsonc", r#"{ "title": "C" }"#),
        ])
    }

    #[test]
    fn target_is_the_holding_component_or_the_named_one() {
        let dir = repo();
        let a = SpecInitHelpers::target(&dir, "a/src", None).unwrap();
        assert_eq!(a.component, "a");
        assert_eq!(a.file, "a/.connor.md");
        assert_eq!(a.existing.as_deref(), Some(EXISTING));
        let b = SpecInitHelpers::target(&dir, "a", Some("b/")).unwrap();
        assert_eq!((b.component.as_str(), b.title.as_str()), ("b", "B"));
        assert_eq!(b.one_liner.as_deref(), Some("the b"));
        assert!(b.existing.is_none());
        let err = SpecInitHelpers::target(&dir, ".", Some("nope")).unwrap_err();
        assert!(err.to_string().contains("component `nope`"), "{err}");
    }

    #[test]
    fn create_writes_the_connor_init_draft_once() {
        let dir = repo();
        let target = SpecInitHelpers::target(&dir, "b", None).unwrap();
        let text = SpecInitHelpers::create(&dir, &target, &["a".to_string()]).unwrap();
        assert_eq!(
            text,
            "# B\n\nthe b\n\n```connor\ncomponent b\npurpose \"the b\"\nuses a\n```\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("b/.connor.md")).unwrap(),
            text
        );
        assert!(SpecInitHelpers::create(&dir, &target, &[]).is_err());
        let report = CheckHelpers::spec_findings(&dir, "b").unwrap();
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn proposal_keeps_the_block_adds_missing_uses_and_applies_once() {
        let dir = repo();
        let target = SpecInitHelpers::target(&dir, "a", None).unwrap();
        let uses = vec!["b".to_string(), "c".to_string()];
        let input = RefreshInput {
            workspace_root: &dir,
            target: &target,
            uses: &uses,
        };
        let ask = SpecInitHelpers::refresh_ask(&input).unwrap();
        for want in ["`a/.connor.md`", "Old text.", "a/src/lib.rs", "b, c"] {
            assert!(
                ask.user.contains(want),
                "missing `{want}` in:\n{}",
                ask.user
            );
        }
        assert_eq!(ask.schema, SpecInitHelpers::answer_schema());
        let answer = json!({
            "overview": "Does a.",
            "invariants": ["Never writes outside a", " "],
            "sideEffects": "None.",
            "notes": "- Keep it small."
        });
        let proposal = SpecInitHelpers::proposal(&input, &answer).unwrap();
        // `c` is under `never`, so only `b` is added.
        assert_eq!(proposal.added_uses, ["b"]);
        assert_eq!(proposal.added_statements, ["Never writes outside a"]);
        assert_eq!(proposal.content, PROPOSED);
        assert!(proposal.diff.contains("-Old text."), "{}", proposal.diff);
        assert!(proposal.diff.contains("+uses b"), "{}", proposal.diff);
        assert!(
            proposal.diff.starts_with("--- a/a/.connor.md"),
            "{}",
            proposal.diff
        );
        // Nothing is written until the proposal is applied.
        assert_eq!(
            std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
            EXISTING
        );

        let apply = ApplyProposal {
            component: "a".into(),
            base: proposal.base.clone(),
            content: proposal.content.clone(),
        };
        assert_eq!(
            SpecInitHelpers::apply(&dir, &apply).unwrap(),
            "a/.connor.md"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
            proposal.content
        );
        // The base is stale now.
        let again = SpecInitHelpers::apply(&dir, &apply).unwrap_err();
        assert!(
            again.to_string().contains("changed since the proposal"),
            "{again}"
        );
    }

    #[test]
    fn a_model_block_or_a_changed_block_is_refused() {
        let dir = repo();
        let target = SpecInitHelpers::target(&dir, "a", None).unwrap();
        let input = RefreshInput {
            workspace_root: &dir,
            target: &target,
            uses: &[],
        };
        let answer = |overview: &str, after: &str| json!({ "overview": overview, "invariants": [], "sideEffects": "", "notes": "", "after": after });
        let own_block = answer("A\n\n```connor\ncomponent a\n```", "");
        assert!(SpecInitHelpers::proposal(&input, &own_block).is_err());
        assert!(SpecInitHelpers::proposal(&input, &answer(" ", "")).is_err());
        let bad = json!({ "overview": "A", "invariants": "x", "sideEffects": "", "notes": "" });
        assert!(SpecInitHelpers::proposal(&input, &bad).is_err());
        let tampered = ApplyProposal {
            component: "a".into(),
            base: EXISTING.into(),
            content: EXISTING.replace("never c", "never b"),
        };
        let err = SpecInitHelpers::apply(&dir, &tampered).unwrap_err();
        assert!(err.to_string().contains("other than in `uses`"), "{err}");
        let edited = ApplyProposal {
            component: "a".into(),
            base: EXISTING.into(),
            content: EXISTING.replace(
                "never c\n",
                "never c\nunverified \"x\" reason \"because\"\n",
            ),
        };
        // Only the model's reason may be added.
        assert!(SpecInitHelpers::apply(&dir, &edited).is_err());
        let kept = SpecInitHelpers::proposal(&input, &answer("New.", "Tail notes.")).unwrap();
        assert!(
            kept.content.ends_with("```\n\nTail notes.\n"),
            "{}",
            kept.content
        );
        assert!(kept.added_uses.is_empty());
    }
}
