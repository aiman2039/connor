use connor_backend::check::CheckReport;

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
        if let Some(first) = report.diagnostics.first() {
            let code = first.code;
            out.push_str(&format!(
                "For more information about a code, run `connor check --explain {code}`\n"
            ));
        }
        out
    }

    /// Stable JSON for agents and tools: component folders and diagnostics, both sorted.
    pub fn json(report: &CheckReport) -> Result<String, serde_json::Error> {
        let components: Vec<&str> = report
            .components
            .iter()
            .map(|c| c.folder.as_str())
            .collect();
        let value = serde_json::json!({
            "components": components,
            "diagnostics": report.diagnostics,
        });
        let mut out = serde_json::to_string_pretty(&value)?;
        out.push('\n');
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use connor_backend::check::{Code, Component, Diagnostic};

    use super::*;

    fn report(diagnostics: Vec<Diagnostic>) -> CheckReport {
        CheckReport {
            components: vec![Component {
                folder: ".".to_string(),
                meta: None,
                spec: None,
            }],
            diagnostics,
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
            },
            Diagnostic {
                file: "web/package.json".to_string(),
                line: None,
                code: Code::C0001,
                message: "folder `web` has `package.json` but no `.connor.jsonc` file".to_string(),
                help: None,
                component: Some(".".to_string()),
                target: Some("web".to_string()),
            },
        ]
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
      "target": null
    },
    {
      "code": "C0001",
      "component": ".",
      "file": "web/package.json",
      "help": null,
      "line": null,
      "message": "folder `web` has `package.json` but no `.connor.jsonc` file",
      "target": "web"
    }
  ]
}
"#;
        assert_eq!(RenderHelpers::json(&report(sample())).unwrap(), expected);
    }
}
