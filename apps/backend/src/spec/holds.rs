//! `holds "<text>"` with indented `by <test>` lines, and `unverified "<text>" reason "<why>"`:
//! the behaviour a component keeps, as claims next to `uses` and `never`.

use std::collections::BTreeSet;
use std::path::Path;

use super::parser::SpecParser;
use super::{Evidence, EvidenceTest, Holds, Quote, SPEC_FILE, Unverified};
use crate::scope::ScopeHelpers;

/// The `holds` and `unverified` lines of one spec, while it is parsed.
#[derive(Default)]
pub(super) struct HoldsDraft {
    pub holds: Vec<Holds>,
    pub unverified: Vec<Unverified>,
}

impl HoldsDraft {
    /// True for the keywords this draft reads.
    pub fn owns(keyword: &str) -> bool {
        matches!(keyword, "holds" | "unverified")
    }

    /// One `holds` or `unverified` line; `Err` is the message.
    pub fn line(&mut self, line: usize, keyword: &str, rest: &str) -> Result<(), String> {
        if keyword == "holds" {
            let Some((text, tail)) = SpecParser::quoted(rest) else {
                return Err(
                    "expected `holds \"<statement>\"` and indented `by <test>` lines".to_string(),
                );
            };
            if !tail.trim().is_empty() || text.trim().is_empty() {
                return Err(
                    "expected `holds \"<statement>\"` and indented `by <test>` lines".to_string(),
                );
            }
            self.unique(&text)?;
            self.holds.push(Holds {
                text,
                by: Vec::new(),
                line,
            });
            return Ok(());
        }
        let expected =
            "expected `unverified \"<statement>\" reason \"<why>\"` (the reason is required)";
        let (text, tail) = SpecParser::quoted(rest).ok_or_else(|| expected.to_string())?;
        let reason = tail
            .trim()
            .strip_prefix("reason")
            .and_then(|r| SpecParser::quoted(r.trim()));
        match reason {
            Some((reason, tail))
                if tail.trim().is_empty()
                    && !reason.trim().is_empty()
                    && !text.trim().is_empty() =>
            {
                self.unique(&text)?;
                self.unverified.push(Unverified { text, reason, line });
                Ok(())
            }
            _ => Err(expected.to_string()),
        }
    }

    /// An indented line under the last `holds`: `by <folder>.<test>`,
    /// `by <file> "<test title>"` or `by kani <folder>.<harness>`.
    pub fn by_line(&mut self, line: usize, text: &str) -> Result<(), String> {
        let Some(holds) = self.holds.last_mut() else {
            return Err("indented line outside a `flow`, `machine` or `holds`".to_string());
        };
        let Some(rest) = text.strip_prefix("by ") else {
            return Err(
                "expected `by <folder>.<test>` or `by <file> \"<test title>\"` under `holds`"
                    .to_string(),
            );
        };
        let test = Self::test(rest.trim()).ok_or_else(|| {
            "expected `by <folder>.<test>` (a Rust test, e.g. `a/src.tests::keeps_x`), `by <file> \"<test title>\"` (a vitest test) or `by kani <folder>.<harness>` (a Kani proof)".to_string()
        })?;
        let evidence = Evidence { test, line };
        if holds.by.iter().any(|e| e.test == evidence.test) {
            return Err(format!("`by {}` appears twice", evidence.text()));
        }
        holds.by.push(evidence);
        Ok(())
    }

    fn test(rest: &str) -> Option<EvidenceTest> {
        if let Some(harness) = rest.strip_prefix("kani ") {
            let endpoint = SpecParser::endpoint(harness.trim())?;
            endpoint.symbol.as_ref()?;
            return Some(EvidenceTest::Kani { endpoint });
        }
        if let Some((file, title)) = rest.split_once(char::is_whitespace) {
            let (title, tail) = SpecParser::quoted(title.trim())?;
            let file = SpecParser::folder(file)?;
            return (tail.trim().is_empty() && !title.trim().is_empty() && file != ".")
                .then_some(EvidenceTest::Titled { file, title });
        }
        let endpoint = SpecParser::endpoint(rest)?;
        endpoint.symbol.as_ref()?;
        Some(EvidenceTest::Symbol { endpoint })
    }

    /// One statement text per spec: it is the claim's key.
    fn unique(&self, text: &str) -> Result<(), String> {
        let seen: BTreeSet<&str> = self
            .holds
            .iter()
            .map(|h| h.text.as_str())
            .chain(self.unverified.iter().map(|u| u.text.as_str()))
            .collect();
        if seen.contains(text) {
            return Err(format!("the statement \"{text}\" appears twice"));
        }
        Ok(())
    }
}

/// Writes statements that a person or a model proposed into a component's `.connor.md`.
/// A model's statements are shown first ([`StatementWriter::preview`]) and written only
/// when the user accepts them.
pub struct StatementWriter;

/// Statements waiting for the user: the exact lines a write would add to a spec, with the
/// approval text an agent's spec write shows. Nothing is written until accepted.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct StatementProposal {
    /// The component folder.
    pub folder: String,
    /// The repo-relative `.connor.md` the lines go into.
    pub path: String,
    /// The statements to send back to accept them.
    pub statements: Vec<String>,
    /// The exact lines added to the block.
    pub lines: Vec<String>,
    /// Why it needs approval and what it tightens or weakens.
    pub reason: String,
    /// A new `purpose` (the summary line) the model proposed; send `new` back to accept it.
    #[serde(default)]
    pub purpose: Option<super::PurposeChange>,
}

/// The reason of a statement that a model proposed (the review queue, a description refresh).
pub const MODEL_REASON: &str = "proposed by model";

impl StatementWriter {
    /// Adds each new statement as `unverified "<text>" reason "<reason>"` to the block of
    /// `<folder>/.connor.md`, creating a minimal spec when the folder has none. True when the
    /// file changed. A spec that does not parse is left alone (an error).
    pub fn propose(
        workspace_root: &Path,
        folder: &str,
        statements: &[String],
        reason: &str,
    ) -> Result<bool, crate::error::BackendError> {
        let Some((path, _, edited)) = Self::edit(workspace_root, folder, statements, reason)?
        else {
            return Ok(false);
        };
        crate::scope::AtomicFile::write(&path, edited.as_bytes()).map_err(|source| {
            crate::error::BackendError::Io {
                path: path.display().to_string(),
                source,
            }
        })?;
        Ok(true)
    }

    /// What [`StatementWriter::propose`] would add, without writing; `None` when every
    /// statement is already in the block.
    pub fn preview(
        workspace_root: &Path,
        folder: &str,
        statements: &[String],
        reason: &str,
    ) -> Result<Option<StatementProposal>, crate::error::BackendError> {
        let Some((_, text, edited)) = Self::edit(workspace_root, folder, statements, reason)?
        else {
            return Ok(None);
        };
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let old = SpecParser::parse(&text, &folder).ok();
        let new = SpecParser::parse(&edited, &folder).ok();
        let known: BTreeSet<&str> = old
            .iter()
            .flat_map(|s| s.unverified.iter().map(|u| u.text.as_str()))
            .collect();
        let added: Vec<String> = new
            .iter()
            .flat_map(|s| s.unverified.iter())
            .filter(|u| !known.contains(u.text.as_str()))
            .map(|u| u.text.clone())
            .collect();
        let diff = new
            .as_ref()
            .map(|new| super::SpecDiff::between(old.as_ref(), new).describe())
            .unwrap_or_default();
        let path = Self::spec_path(&folder);
        Ok(Some(StatementProposal {
            lines: added
                .iter()
                .map(|t| {
                    format!(
                        "unverified {} reason {}",
                        Quote::text(t),
                        Quote::text(reason)
                    )
                })
                .collect(),
            statements: added,
            reason: format!("`{SPEC_FILE}` defines the component; changes need approval{diff}"),
            purpose: None,
            folder,
            path,
        }))
    }

    /// The spec path, its current text (a minimal spec when missing) and the edited text;
    /// `None` when nothing is new. A spec that does not parse is an error.
    fn edit(
        workspace_root: &Path,
        folder: &str,
        statements: &[String],
        reason: &str,
    ) -> Result<Option<(std::path::PathBuf, String, String)>, crate::error::BackendError> {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let path = workspace_root.join(&folder).join(SPEC_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => format!("# {folder}\n\n```connor\ncomponent {folder}\n```\n"),
        };
        if SpecParser::parse(&text, &folder).is_err() {
            return Err(crate::error::BackendError::BadRequest {
                reason: format!("`{folder}/{SPEC_FILE}` does not parse; fix it first"),
            });
        }
        Ok(
            super::SpecEditor::add_unverified(&text, &folder, statements, reason)
                .map(|edited| (path, text, edited)),
        )
    }
}

/// The statements an agent must keep true, for its system prompt.
pub struct StatementPrompt;

impl StatementPrompt {
    /// The `holds` and `unverified` lines of every `.connor.md` from the repo root down to
    /// `scope`, with their evidence or reason; `None` when there are none. A spec that does
    /// not parse is left out (the turn gate reports it).
    pub fn collect(workspace_root: &Path, scope: &str) -> Option<String> {
        let mut out = String::new();
        for folder in ScopeHelpers::folder_chain(scope) {
            let path = workspace_root.join(&folder).join(SPEC_FILE);
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(spec) = SpecParser::parse(&text, &folder) else {
                continue;
            };
            if spec.holds.is_empty() && spec.unverified.is_empty() {
                continue;
            }
            out.push_str(&format!("### {}\n", spec.component));
            for holds in &spec.holds {
                let tests: Vec<String> = holds.by.iter().map(Evidence::text).collect();
                out.push_str(&format!(
                    "- holds {} (proved by: {})\n",
                    Quote::text(&holds.text),
                    if tests.is_empty() {
                        "nothing yet".to_string()
                    } else {
                        tests.join(", ")
                    }
                ));
            }
            for statement in &spec.unverified {
                out.push_str(&format!(
                    "- unverified {} (no test yet: {})\n",
                    Quote::text(&statement.text),
                    statement.reason
                ));
            }
        }
        (!out.is_empty()).then(|| {
            format!(
                "COMPONENT STATEMENTS (from `{SPEC_FILE}`): keep each one true. A `holds` is proved by the tests it names; do not weaken those tests to make a change pass.\n{out}"
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::spec::{EvidenceTest, SpecParser, StatementPrompt};

    #[test]
    fn proposed_statements_become_unverified_lines() {
        use crate::spec::{MODEL_REASON, StatementWriter};
        let dir = crate::scope::TestRepo::new("statement-writer");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let lines = ["Saves once".to_string()];
        assert!(StatementWriter::propose(&dir, "a", &lines, MODEL_REASON).unwrap());
        let text = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        assert!(
            text.contains("component a\nunverified \"Saves once\" reason \"proposed by model\"\n"),
            "{text}"
        );
        assert!(!StatementWriter::propose(&dir, "a", &lines, MODEL_REASON).unwrap());
        let more = ["Saves once".to_string(), "Never  retries".to_string()];
        let proposal = StatementWriter::preview(&dir, "a", &more, MODEL_REASON)
            .unwrap()
            .unwrap();
        assert_eq!(proposal.statements, ["Never retries"]);
        assert_eq!(
            proposal.lines,
            ["unverified \"Never retries\" reason \"proposed by model\""]
        );
        assert_eq!(proposal.path, "a/.connor.md");
        assert!(
            proposal
                .reason
                .contains("changes need approval\nTightens: adds `unverified \"Never retries\"`"),
            "{}",
            proposal.reason
        );
        let unchanged = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        assert!(
            !unchanged.contains("Never retries"),
            "a preview writes nothing"
        );
        assert!(
            StatementWriter::preview(&dir, "a", &lines, MODEL_REASON)
                .unwrap()
                .is_none()
        );
        std::fs::write(dir.join("a/.connor.md"), "no block").unwrap();
        assert!(StatementWriter::propose(&dir, "a", &lines, MODEL_REASON).is_err());
    }

    #[test]
    fn the_prompt_lists_statements_from_root_to_scope() {
        let dir = crate::scope::TestRepo::new("statement-prompt");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::create_dir_all(dir.join("c")).unwrap();
        let write = |folder: &str, body: &str| {
            std::fs::write(
                dir.join(folder).join(".connor.md"),
                format!("```connor\ncomponent {folder}\n{body}```\n"),
            )
            .unwrap();
        };
        write("a", "holds \"x\"\n  by a.tests::x\n");
        write("a/b", "unverified \"y\" reason \"needs a recording\"\n");
        write("c", "holds \"z\"\n  by c.tests::z\n");
        let prompt = StatementPrompt::collect(&dir, "a/b").unwrap();
        assert!(
            prompt.contains("### a\n- holds \"x\" (proved by: a.tests::x)\n"),
            "{prompt}"
        );
        assert!(
            prompt.contains("### a/b\n- unverified \"y\" (no test yet: needs a recording)\n"),
            "{prompt}"
        );
        assert!(!prompt.contains("\"z\""), "{prompt}");
        assert!(StatementPrompt::collect(&dir, "c/d").is_some());
        assert!(StatementPrompt::collect(&dir, ".").is_none());
    }

    #[test]
    fn parses_holds_with_rust_and_vitest_evidence_and_unverified() {
        let spec = SpecParser::parse_dsl(
            "component a\nholds \"Never \\\"overwrites\\\" a file\"\n  by a.tests::keeps_file\n  by a/web/x.test.ts \"keeps the file\"\nuses b\nunverified \"Fast\" reason \"needs a benchmark\"\n",
            "a",
        )
        .unwrap();
        let holds = &spec.holds[0];
        assert_eq!(
            (holds.text.as_str(), holds.line),
            ("Never \"overwrites\" a file", 2)
        );
        assert_eq!(holds.by.len(), 2);
        match &holds.by[0].test {
            EvidenceTest::Symbol { endpoint } => {
                assert_eq!(endpoint.folder, "a");
                assert_eq!(endpoint.symbol.as_deref(), Some("tests::keeps_file"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(holds.by[1].text(), "a/web/x.test.ts \"keeps the file\"");
        assert_eq!(holds.by[1].line, 4);
        assert_eq!(spec.unverified[0].reason, "needs a benchmark");
        assert_eq!(spec.uses[0].folder, "b");
    }

    #[test]
    fn parses_kani_evidence() {
        let spec = SpecParser::parse_dsl(
            "component a\nholds \"x\"\n  by kani a.proofs::no_overflow\n  by kani a\n",
            "a",
        );
        assert!(spec.is_err(), "a harness needs a name: {spec:?}");
        let spec = SpecParser::parse_dsl(
            "component a\nholds \"x\"\n  by kani a.proofs::no_overflow\n",
            "a",
        )
        .unwrap();
        let by = &spec.holds[0].by[0];
        assert!(
            matches!(&by.test, EvidenceTest::Kani { endpoint } if endpoint.folder == "a" && endpoint.symbol.as_deref() == Some("proofs::no_overflow")),
            "{by:?}"
        );
        assert_eq!(by.text(), "kani a.proofs::no_overflow");
    }

    #[test]
    fn a_holds_without_by_parses_and_the_check_reports_it() {
        let spec = SpecParser::parse_dsl("component a\nholds \"x\"\n", "a").unwrap();
        assert!(spec.holds[0].by.is_empty());
    }

    #[test]
    fn bad_lines_are_errors() {
        let cases = [
            ("unverified \"x\"", "the reason is required"),
            ("unverified \"x\" reason \"\"", "the reason is required"),
            ("holds x", "expected `holds"),
            ("holds \"x\" extra", "expected `holds"),
            ("holds \"x\"\n  by a", "expected `by"),
            ("holds \"x\"\n  by a/b.ts title", "expected `by"),
            ("holds \"x\"\n  a.y", "expected `by"),
            ("holds \"x\"\n  by a.t\n  by a.t", "appears twice"),
            (
                "holds \"x\"\nunverified \"x\" reason \"r\"",
                "appears twice",
            ),
        ];
        for (body, needle) in cases {
            let errors = SpecParser::parse_dsl(&format!("component a\n{body}\n"), "a").unwrap_err();
            assert!(
                errors.iter().any(|e| e.message.contains(needle)),
                "{body}: {errors:?}"
            );
        }
    }
}
