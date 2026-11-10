//! The `connor_check` tool: the model runs `connor check` on the files as they are now
//! and gets the findings of one component (and the components inside it).
//!
//! It reads only: every stage runs in-process on the thread's own checkout (its worktree),
//! like the turn-end gate. Building the code index runs indexers (repo code), so plan mode
//! refuses it, as it refuses `connor check`; an untrusted repo gets the trust error.

use std::path::Path;

use serde_json::json;

use crate::check::{CheckHelpers, CheckTarget, ComponentFindings, Diagnostic};
use crate::llm::ToolSpec;
use crate::scip::ScipIndex;

pub(in crate::agent) const CHECK_TOOL: &str = "connor_check";
/// Findings listed in one result; the rest are counted.
const MAX_LISTED: usize = 40;

pub struct CheckToolHelpers;

impl CheckToolHelpers {
    pub(in crate::agent) fn spec() -> ToolSpec {
        ToolSpec {
            name: CHECK_TOOL.to_string(),
            description: "Run `connor check` (every stage) on the files as they are now and return the findings of one component and the components inside it: errors first, then warnings. Without `component`, the component that holds your scope. It changes no files. The first run builds the code index and can take a minute; later runs reuse it until the sources change.".to_string(),
            input_schema: json!({ "type": "object", "properties": {
                "component": { "type": "string", "description": "Repo-relative component folder (one with `.connor.jsonc`)" } },
                "additionalProperties": false }),
        }
    }

    /// Runs the check on a blocking thread and renders the result for the model.
    pub(in crate::agent) async fn run(
        workspace_root: &Path,
        target: CheckTarget,
    ) -> Result<String, String> {
        let root = workspace_root.to_path_buf();
        let found = tokio::task::spawn_blocking(move || {
            CheckHelpers::run_component(&root, &ScipIndex::new(), &target)
                .map(|found| {
                    let current = ScipIndex::is_current(&root, &found.index);
                    (found, current)
                })
                .map_err(|err| format!("the check could not run: {err}"))
        })
        .await
        .map_err(|err| format!("the check stopped early: {err}"))??;
        Ok(Self::render(&found.0, found.1))
    }

    /// Errors, then warnings, at most [`MAX_LISTED`]; `current` is false when the sources
    /// changed while the check ran.
    fn render(found: &ComponentFindings, current: bool) -> String {
        let (errors, warnings): (Vec<&Diagnostic>, Vec<&Diagnostic>) =
            found.diagnostics.iter().partition(|d| !d.code.is_warning());
        let mut text = format!(
            "connor check, component `{}`: {} error(s), {} warning(s)",
            found.component,
            errors.len(),
            warnings.len()
        );
        let listed = errors.iter().chain(&warnings).take(MAX_LISTED);
        for d in listed {
            let kind = if d.code.is_warning() {
                "warning"
            } else {
                "error"
            };
            let at = match d.line {
                Some(line) => format!("{}:{line}", d.file),
                None => d.file.clone(),
            };
            text.push_str(&format!("\n{kind}[{}] {at}: {}", d.code, d.message));
        }
        let total = errors.len() + warnings.len();
        if total > MAX_LISTED {
            text.push_str(&format!("\n… and {} more", total - MAX_LISTED));
        }
        for missing in &found.not_indexed {
            text.push_str(&format!(
                "\nNot indexed, so the rules of {} are unverified: {}",
                missing.components.join(", "),
                missing.describe()
            ));
        }
        if !current && found.not_indexed.is_empty() {
            text.push_str("\nThe sources changed while the check ran, so this result may be stale; run it again.");
        }
        text
    }
}
