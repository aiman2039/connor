//! `connor check --format sarif`: SARIF 2.1.0 for GitHub code scanning and other tools.

use connor_backend::check::{CheckReport, Code, Diagnostic};
use serde_json::{Value, json};

const SCHEMA: &str = "https://json.schemastore.org/sarif-2.1.0.json";

pub struct SarifHelpers;

impl SarifHelpers {
    /// One SARIF run: every code as a rule, every finding as a result.
    pub fn render(report: &CheckReport) -> Result<String, serde_json::Error> {
        let mut out = serde_json::to_string_pretty(&Self::log(report))?;
        out.push('\n');
        Ok(out)
    }

    fn log(report: &CheckReport) -> Value {
        let results: Vec<Value> = report.diagnostics.iter().map(Self::result).collect();
        let rules: Vec<Value> = Code::ALL.iter().map(|code| Self::rule(*code)).collect();
        json!({
            "$schema": SCHEMA,
            "version": "2.1.0",
            "runs": [{
                "tool": { "driver": {
                    "name": "connor",
                    "version": env!("CARGO_PKG_VERSION"),
                    "rules": rules,
                } },
                "results": results,
            }],
        })
    }

    fn rule(code: Code) -> Value {
        let page = code.explain();
        let summary = page
            .lines()
            .next()
            .and_then(|line| line.split_once(": "))
            .map_or(page, |(_, text)| text);
        json!({
            "id": code.to_string(),
            "shortDescription": { "text": summary },
            "help": { "text": page },
            "defaultConfiguration": { "level": Self::level(code) },
        })
    }

    fn level(code: Code) -> &'static str {
        if code.is_warning() {
            "warning"
        } else {
            "error"
        }
    }

    fn result(d: &Diagnostic) -> Value {
        let text = match &d.help {
            Some(help) => format!("{} (help: {help})", d.message),
            None => d.message.clone(),
        };
        let mut location = json!({
            "artifactLocation": { "uri": d.file.replace(' ', "%20"), "uriBaseId": "%SRCROOT%" },
        });
        if let Some(line) = d.line {
            location["region"] = json!({ "startLine": line });
        }
        json!({
            "ruleId": d.code.to_string(),
            "level": Self::level(d.code),
            "message": { "text": text },
            "locations": [{ "physicalLocation": location }],
            "partialFingerprints": { "connorFinding/v1": d.key() },
        })
    }
}

#[cfg(test)]
mod tests {
    use connor_backend::check::Stage;

    use super::*;

    fn report(diagnostics: Vec<Diagnostic>) -> CheckReport {
        CheckReport {
            components: Vec::new(),
            diagnostics,
            stopped_at: None,
            index: Vec::new(),
            claims: Vec::new(),
            exceptions: Vec::new(),
            snapshot: Default::default(),
            cycles: Vec::new(),
            coverage: Default::default(),
            not_indexed: Vec::new(),
        }
    }

    fn finding(code: Code, line: Option<usize>) -> Diagnostic {
        Diagnostic {
            file: "a b/x.rs".to_string(),
            line,
            code,
            message: "m".to_string(),
            help: Some("h".to_string()),
            component: Some("a".to_string()),
            target: Some("b".to_string()),
            stage: Stage::Dependencies,
        }
    }

    #[test]
    fn every_code_is_a_rule_and_findings_are_results() {
        let log = SarifHelpers::log(&report(vec![
            finding(Code::C0004, Some(7)),
            finding(Code::C0014, None),
        ]));
        assert_eq!(log["version"], "2.1.0");
        let run = &log["runs"][0];
        let rules = run["tool"]["driver"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), Code::ALL.len());
        assert_eq!(rules[3]["id"], "C0004");
        assert_eq!(
            rules[3]["shortDescription"]["text"],
            "a real dependency is not declared."
        );

        let first = &run["results"][0];
        assert_eq!(first["ruleId"], "C0004");
        assert_eq!(first["level"], "error");
        assert_eq!(first["message"]["text"], "m (help: h)");
        let location = &first["locations"][0]["physicalLocation"];
        assert_eq!(location["artifactLocation"]["uri"], "a%20b/x.rs");
        assert_eq!(location["region"]["startLine"], 7);
        assert_eq!(
            first["partialFingerprints"]["connorFinding/v1"],
            "C0004|a|b"
        );

        let second = &run["results"][1];
        assert_eq!(second["level"], "warning");
        assert!(
            second["locations"][0]["physicalLocation"]
                .get("region")
                .is_none()
        );
    }

    #[test]
    fn a_clean_run_has_no_results() {
        let log = SarifHelpers::log(&report(Vec::new()));
        assert_eq!(log["runs"][0]["results"], json!([]));
    }
}
