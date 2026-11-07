use connor_backend::check::{CheckReport, Stage};

pub struct RenderHelpers;

impl RenderHelpers {
    /// rustc-style text: one block per finding, a one-line summary, and, when there
    /// are findings, a hint that names `connor check --explain`.
    pub fn text(report: &CheckReport) -> String {
        let mut out = String::new();
        for d in &report.diagnostics {
            out.push_str(&format!("error[{}]: {}\n", d.code, d.message));
            match d.line {
                Some(line) => out.push_str(&format!("  --> {}:{line}\n", d.file)),
                None => out.push_str(&format!("  --> {}\n", d.file)),
            }
            if let Some(help) = &d.help {
                out.push_str(&format!("   = help: {help}\n"));
            }
            out.push('\n');
        }
        let components = report.components.len();
        out.push_str(&match report.diagnostics.len() {
            0 => format!("ok: {components} components, no findings\n"),
            1 => format!("error: 1 finding in {components} components\n"),
            n => format!("error: {n} findings in {components} components\n"),
        });
        if let Some(stage) = report.stopped_at {
            let total = Stage::ALL.len();
            let findings = match report.diagnostics.len() {
                1 => "1 finding".to_string(),
                n => format!("{n} findings"),
            };
            out.push_str(&format!(
                "stage {} of {total} ({}): {findings}; fix these first, later stages were not reported (`--all` runs every stage)\n",
                stage.number(),
                stage.name()
            ));
        }
        if let Some(first) = report.diagnostics.first() {
            let code = first.code;
            out.push_str(&format!(
                "For more information about a code, run `connor check --explain {code}`\n"
            ));
        }
        out
    }

    /// One line on how each SCIP index was obtained, for `--verbose`:
    /// `index: rust (cached), ts apps/frontend (rebuilt 3.2s)`.
    pub fn index_line(report: &CheckReport) -> String {
        if report.index.is_empty() {
            return "index: not loaded (no stage needed it)\n".to_string();
        }
        let parts: Vec<String> = report
            .index
            .iter()
            .map(|i| {
                if i.from_cache {
                    format!("{} (cached)", i.indexer)
                } else {
                    format!("{} (rebuilt {:.1}s)", i.indexer, i.built_ms as f64 / 1000.0)
                }
            })
            .collect();
        format!("index: {}\n", parts.join(", "))
    }

    /// Stable JSON for agents and tools: component folders and diagnostics, both sorted.
    /// Each diagnostic has its `stage` (1 to 4); `stoppedAtStage` is the stage the run
    /// stopped after, or `null` when every stage ran. `index` says how each SCIP index
    /// was obtained (`indexer`, `key`, `builtMs`, `fromCache`).
    pub fn json(report: &CheckReport) -> Result<String, serde_json::Error> {
        let components: Vec<&str> = report
            .components
            .iter()
            .map(|c| c.folder.as_str())
            .collect();
        let value = serde_json::json!({
            "components": components,
            "diagnostics": report.diagnostics,
            "stoppedAtStage": report.stopped_at,
            "index": report.index,
        });
        let mut out = serde_json::to_string_pretty(&value)?;
        out.push('\n');
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use connor_backend::check::{Code, Component, Diagnostic, Stage};

    use super::*;

    fn report(diagnostics: Vec<Diagnostic>) -> CheckReport {
        CheckReport {
            components: vec![Component {
                folder: ".".to_string(),
                meta: None,
                spec: None,
            }],
            diagnostics,
            stopped_at: None,
            index: Vec::new(),
        }
    }

    fn sample() -> Vec<Diagnostic> {
        vec![
            Diagnostic {
                file: ".connor.jsonc".to_string(),
                line: Some(3),
                code: Code::C0002,
                message: "invalid JSONC: Unexpected token".to_string(),
                help: Some("`.connor.jsonc` must be a JSONC object".to_string()),
                component: None,
                target: None,
                stage: Stage::Metadata,
            },
            Diagnostic {
                file: "web/package.json".to_string(),
                line: None,
                code: Code::C0001,
                message: "folder `web` has `package.json` but no `.connor.jsonc` file".to_string(),
                help: None,
                component: Some(".".to_string()),
                target: Some("web".to_string()),
                stage: Stage::Metadata,
            },
        ]
    }

    #[test]
    fn index_line_names_cached_and_rebuilt_indexes() {
        let status = |indexer: &str, built_ms, from_cache| connor_backend::scip::IndexStatus {
            indexer: indexer.to_string(),
            key: "k".to_string(),
            built_ms,
            from_cache,
        };
        let report = CheckReport {
            index: vec![
                status("rust", 40, true),
                status("ts apps/frontend", 3210, false),
            ],
            ..report(vec![])
        };
        assert_eq!(
            RenderHelpers::index_line(&report),
            "index: rust (cached), ts apps/frontend (rebuilt 3.2s)\n"
        );
    }

    #[test]
    fn text_clean() {
        assert_eq!(
            RenderHelpers::text(&report(vec![])),
            "ok: 1 components, no findings\n"
        );
    }

    #[test]
    fn text_findings() {
        let expected = "\
error[C0002]: invalid JSONC: Unexpected token
  --> .connor.jsonc:3
   = help: `.connor.jsonc` must be a JSONC object

error[C0001]: folder `web` has `package.json` but no `.connor.jsonc` file
  --> web/package.json

error: 2 findings in 1 components
For more information about a code, run `connor check --explain C0002`
";
        assert_eq!(RenderHelpers::text(&report(sample())), expected);
    }

    #[test]
    fn json_findings() {
        let expected = r#"{
  "components": [
    "."
  ],
  "diagnostics": [
    {
      "code": "C0002",
      "component": null,
      "file": ".connor.jsonc",
      "help": "`.connor.jsonc` must be a JSONC object",
      "line": 3,
      "message": "invalid JSONC: Unexpected token",
      "stage": 1,
      "target": null
    },
    {
      "code": "C0001",
      "component": ".",
      "file": "web/package.json",
      "help": null,
      "line": null,
      "message": "folder `web` has `package.json` but no `.connor.jsonc` file",
      "stage": 1,
      "target": "web"
    }
  ],
  "index": [],
  "stoppedAtStage": null
}
"#;
        assert_eq!(RenderHelpers::json(&report(sample())).unwrap(), expected);
    }

    fn stopped() -> CheckReport {
        CheckReport {
            stopped_at: Some(Stage::Metadata),
            ..report(sample())
        }
    }

    #[test]
    fn text_names_the_stage_it_stopped_at() {
        let text = RenderHelpers::text(&stopped());
        assert!(
            text.ends_with(
                "error: 2 findings in 1 components\n\
                 stage 1 of 4 (metadata): 2 findings; fix these first, later stages were not reported (`--all` runs every stage)\n\
                 For more information about a code, run `connor check --explain C0002`\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn json_names_the_stage_it_stopped_at() {
        let json = RenderHelpers::json(&stopped()).unwrap();
        assert!(json.ends_with("  \"stoppedAtStage\": 1\n}\n"), "{json}");
    }
}
