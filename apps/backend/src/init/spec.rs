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
use crate::spec::{MigrateHelpers, SPEC_FILE, SpecEditor, SpecMarkdown, SpecParser};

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
            "Component folder: `{component}`\nTitle: {title}\nOne line: {one_liner}\nReal dependencies (from the code): {uses}\n\nFiles in the component (up to {MAX_PROMPT_FILES}):\n{files}\n\nThe current `{file}`:\n<<<\n{existing}\n>>>\n\nRewrite the prose around the ```connor block so it helps a coding agent that works in this component:\n- `before`: the Markdown before the block: a `# {title}` heading, a purpose paragraph (what the component does and why), and \"Notes for agents\" (how to work here, what to keep in mind). Keep facts from the current text that are still true.\n- `after`: Markdown after the block (often empty). Keep what the current text has after the block when it is still true.\nDo not write a ```connor block or any spec lines; Connor puts the current block back between `before` and `after`.",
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
            schema: json!({
                "type": "object",
                "properties": {
                    "before": { "type": "string" },
                    "after": { "type": "string" }
                },
                "required": ["before", "after"]
            }),
        })
    }

    /// The new text from the model's answer: its prose around the current block, with
    /// the missing real `uses` added. An error when the answer has its own block.
    pub fn proposal(
        input: &RefreshInput<'_>,
        answer: &Value,
    ) -> Result<SpecProposal, BackendError> {
        let RefreshInput {
            workspace_root: _,
            target,
            uses,
        } = input;
        let base = Self::existing(target)?;
        let (with_uses, added_uses) = Self::add_missing_uses(base, &target.component, uses);
        let block = Self::block_text(&with_uses)?;
        let text = |key: &str| {
            answer
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let (before, after) = (text("before"), text("after"));
        if before.is_empty() {
            return Err(BackendError::Provider {
                reason: "the model gave no text before the block".to_string(),
            });
        }
        let mut content = format!("{before}\n\n{block}");
        if !after.is_empty() {
            content.push_str(&format!("\n{after}\n"));
        }
        Self::validate(&target.component, base, &content).map_err(|reason| {
            BackendError::Provider {
                reason: format!("the model's text is not usable: {reason}"),
            }
        })?;
        Ok(SpecProposal {
            component: target.component.clone(),
            file: target.file.clone(),
            base: base.to_string(),
            diff: Self::diff(&target.file, base, &content),
            content,
            added_uses,
        })
    }

    /// Writes a confirmed proposal. Refuses when the file changed since the proposal,
    /// or when the new text changes the block other than in `uses`.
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

    /// The new text parses, and its block equals the base block except for `uses` lines.
    fn validate(folder: &str, base: &str, content: &str) -> Result<(), String> {
        SpecParser::parse(content, folder).map_err(|errors| {
            errors
                .iter()
                .map(|e| format!("line {}: {}", e.line, e.message))
                .collect::<Vec<_>>()
                .join("; ")
        })?;
        let non_uses = |text: &str| -> Result<Vec<String>, String> {
            let block = SpecMarkdown::block(text)
                .map_err(|err| format!("line {}: {}", err.line, err.message))?;
            Ok(block
                .body
                .into_iter()
                .filter(|l| !l.trim_start().starts_with("uses "))
                .collect())
        };
        if non_uses(base)? != non_uses(content)? {
            return Err("the ```connor block changed other than in `uses`".to_string());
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
    fn component_files(workspace_root: &Path, folder: &str) -> Vec<String> {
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
    use std::path::PathBuf;

    use super::*;

    fn fixture(files: &[(&str, &str)]) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-init-spec-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    const EXISTING: &str = "# A\n\nOld text.\n\n```connor\ncomponent a\npurpose \"the a\"\nnever c\n```\n\nTail notes.\n";

    fn repo() -> PathBuf {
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
        let answer = json!({ "before": "# A\n\nDoes a.\n\n## Notes for agents\n\n- Keep it small.", "after": "" });
        let proposal = SpecInitHelpers::proposal(&input, &answer).unwrap();
        // `c` is under `never`, so only `b` is added.
        assert_eq!(proposal.added_uses, ["b"]);
        assert_eq!(
            proposal.content,
            "# A\n\nDoes a.\n\n## Notes for agents\n\n- Keep it small.\n\n```connor\ncomponent a\npurpose \"the a\"\nuses b\nnever c\n```\n"
        );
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
        let own_block = json!({ "before": "# A\n\n```connor\ncomponent a\n```", "after": "" });
        assert!(SpecInitHelpers::proposal(&input, &own_block).is_err());
        assert!(SpecInitHelpers::proposal(&input, &json!({ "before": " ", "after": "" })).is_err());
        let tampered = ApplyProposal {
            component: "a".into(),
            base: EXISTING.into(),
            content: EXISTING.replace("never c", "never b"),
        };
        let err = SpecInitHelpers::apply(&dir, &tampered).unwrap_err();
        assert!(err.to_string().contains("other than in `uses`"), "{err}");
        let tail = json!({ "before": "# A\n\nNew.", "after": "Tail notes." });
        let kept = SpecInitHelpers::proposal(&input, &tail).unwrap();
        assert!(
            kept.content.ends_with("```\n\nTail notes.\n"),
            "{}",
            kept.content
        );
        assert!(kept.added_uses.is_empty());
    }
}
