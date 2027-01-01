pub(crate) mod sarif;

use std::collections::BTreeMap;

use connor_backend::check::{
    COVERAGE_FILE, CheckHelpers, CheckReport, Code, Diagnostic, Stage, Verdict,
};
use connor_backend::fix::{FixHelpers, FixPlan};
use connor_backend::scip::IndexLanguage;

pub struct RenderHelpers;

/// What `connor check --fix` did (or would do, in a dry run).
pub struct FixView<'a> {
    pub plan: &'a FixPlan,
    pub dry_run: bool,
    /// `--fix-uses` was given.
    pub add_uses: bool,
}

impl RenderHelpers {
    /// rustc-style blocks, one per finding.
    pub fn findings(diagnostics: &[Diagnostic]) -> String {
        let mut out = String::new();
        for d in diagnostics {
            let level = if d.code.is_warning() {
                "warning"
            } else {
                "error"
            };
            out.push_str(&format!("{level}[{}]: {}\n", d.code, d.message));
            match d.line {
                Some(line) => out.push_str(&format!("  --> {}:{line}\n", d.file)),
                None => out.push_str(&format!("  --> {}\n", d.file)),
            }
            if let Some(help) = &d.help {
                out.push_str(&format!("   = help: {help}\n"));
            }
            out.push('\n');
        }
        out
    }

    /// rustc-style text: one block per finding, a one-line summary, and, when there
    /// are findings, a hint that names `connor check --explain`.
    pub fn text(report: &CheckReport) -> String {
        let mut out = Self::findings(&report.diagnostics);
        let components = report.components.len();
        let warnings = report
            .diagnostics
            .iter()
            .filter(|d| d.code.is_warning())
            .count();
        let summary = match report.diagnostics.len() {
            0 => format!("ok: {components} components, no findings\n"),
            n if n == warnings => format!("ok: {components} components, {n} warning(s)\n"),
            1 => format!("error: 1 finding in {components} components\n"),
            n => format!("error: {n} findings in {components} components\n"),
        };
        out.push_str(&if report.unverified() && !report.failed() {
            summary.replacen("ok:", "unverified:", 1).replacen(
                '\n',
                "; some code was not indexed, so its rules were not checked\n",
                1,
            )
        } else {
            summary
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

    /// One block per index that was not built: what is missing, the components it
    /// covers, then one fix per line (install commands, `--fetch-tools`, `--skip-index`
    /// with `command`, the subcommand the user ran). A skipped index is one line. Empty
    /// when every index was built.
    pub fn not_indexed(report: &CheckReport, command: &str) -> String {
        let mut out = String::new();
        for missing in &report.not_indexed {
            let components = if missing.components.is_empty() {
                "none".to_string()
            } else {
                missing.components.join(", ")
            };
            if missing.fix.skipped {
                out.push_str(&format!(
                    "note: {}; not indexed: {components} (their rules are unverified)\n",
                    missing.reason
                ));
                continue;
            }
            let language = IndexLanguage::of_label(&missing.indexer);
            out.push_str(&format!(
                "warning: {}; its components are not indexed: {components}\n",
                missing.reason
            ));
            match missing.fix.install.as_slice() {
                [] => {}
                [one] => out.push_str(&format!("  install:\n    {one}\n")),
                many => {
                    out.push_str("  install one of:\n");
                    for line in many {
                        out.push_str(&format!("    {line}\n"));
                    }
                }
            }
            if missing.fix.fetchable {
                out.push_str(&format!(
                    "  {:<37}connor {command} --fetch-tools\n",
                    "or let Connor fetch a pinned copy:"
                ));
            }
            out.push_str(&format!(
                "  {:<37}connor {command} --skip-index {}\n",
                format!("or skip {} indexing:", language.title()),
                language.name()
            ));
            if let Some(hint) = &missing.fix.hint {
                out.push_str(&format!("  {hint}\n"));
            }
            out.push_str(
                "  until then the dependency, flow and expose rules of these components are unverified, not passing\n",
            );
        }
        out
    }

    /// The verdict counts of the claims, then each claim that is not proven, for `--verbose`.
    pub fn claims(report: &CheckReport) -> String {
        let mut out = CheckHelpers::claims_summary(&report.claims);
        out.push('\n');
        for claim in report
            .claims
            .iter()
            .filter(|c| c.verdict != Verdict::Proven)
        {
            let at = claim.line.map_or_else(
                || claim.file.clone(),
                |line| format!("{}:{line}", claim.file),
            );
            let note = match &claim.verdict {
                Verdict::Excepted {
                    reason,
                    until,
                    issue,
                } => {
                    let until = until
                        .as_deref()
                        .map_or(String::new(), |d| format!(", until {d}"));
                    let issue = issue
                        .as_deref()
                        .map_or(String::new(), |i| format!(", issue {i}"));
                    format!(": {reason}{until}{issue}")
                }
                Verdict::Unchecked { why } => format!(": {why}"),
                _ => String::new(),
            };
            let tier = claim
                .tier
                .map_or(String::new(), |t| format!(" [{}]", t.name()));
            out.push_str(&format!(
                "  {} {}: `{}`{tier}{note} ({at})\n",
                claim.verdict.name(),
                claim.component,
                claim.label
            ));
        }
        out
    }

    /// Allows that end within [`Self::EXPIRING_DAYS`] days of `today`, for `--verbose`. A
    /// note, not a finding; empty when there are none.
    pub fn expiring(report: &CheckReport, today: &str) -> String {
        let soon = CheckHelpers::expiring_allows(&report.components, today, Self::EXPIRING_DAYS);
        if soon.is_empty() {
            return String::new();
        }
        let mut out = format!("allows that end within {} days:\n", Self::EXPIRING_DAYS);
        for allow in soon {
            let at = allow.line.map_or_else(
                || allow.file.clone(),
                |line| format!("{}:{line}", allow.file),
            );
            out.push_str(&format!(
                "  {} {} `{}` until {} ({at})\n",
                allow.code, allow.component, allow.target, allow.until
            ));
        }
        out
    }

    /// The coverage counts of each rule, then each gap of a required rule that is a
    /// finding or in the coverage baseline, for `--verbose`.
    pub fn coverage(report: &CheckReport) -> String {
        if report.coverage.rules.is_empty() {
            return String::new();
        }
        let mut out = report.coverage.line();
        out.push('\n');
        let baselined: usize = report
            .coverage
            .rules
            .iter()
            .map(|r| r.gaps.iter().filter(|g| g.baselined).count())
            .sum();
        if baselined > 0 {
            out.push_str(&format!(
                "  {baselined} gap(s) in {COVERAGE_FILE} (known before the rule; not findings)\n"
            ));
        }
        out
    }

    /// How far ahead `--verbose` lists allows that end soon.
    const EXPIRING_DAYS: i64 = 30;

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
        Self::pretty(&Self::json_value(report))
    }

    /// `connor check --fix` text: the diff (dry run, or `--fix-uses`: a new `uses` entry
    /// changes intent, so it is always shown), one line per fix, a per-code count, the
    /// follow-up work, then the remaining findings as usual and which of them need a human.
    pub fn fix_text(report: &CheckReport, fix: &FixView<'_>) -> String {
        let FixView {
            plan,
            dry_run,
            add_uses,
        } = fix;
        let verb = if *dry_run { "would fix" } else { "fixed" };
        let mut out = String::new();
        if *dry_run || *add_uses {
            out.push_str(&FixHelpers::diff(plan));
        }
        for fixed in &plan.fixed {
            out.push_str(&format!(
                "{verb}[{}]: {}: {}\n",
                fixed.code, fixed.file, fixed.change
            ));
        }
        let codes = Self::per_code(plan.fixed.iter().map(|f| f.code));
        out.push_str(&format!("{verb} {}{codes}", plan.fixed.len()));
        out.push_str(if *dry_run {
            " (dry run, nothing written)\n"
        } else {
            "\n"
        });
        for todo in &plan.todo {
            out.push_str(&format!("todo: {todo}\n"));
        }
        out.push('\n');
        out.push_str(&Self::text(report));
        out.push_str(&Self::remaining(&report.diagnostics, *add_uses));
        out
    }

    /// `connor check --fix --format json`: [`RenderHelpers::json`] plus `fixed`
    /// (`code`, `file`, `change`) and `todo`; a dry run adds `dryRun` and `diff`.
    pub fn fix_json(report: &CheckReport, fix: &FixView<'_>) -> Result<String, serde_json::Error> {
        let FixView {
            plan,
            dry_run,
            add_uses: _,
        } = fix;
        let mut value = Self::json_value(report);
        if let Some(map) = value.as_object_mut() {
            map.insert("fixed".to_string(), serde_json::to_value(&plan.fixed)?);
            map.insert("todo".to_string(), serde_json::to_value(&plan.todo)?);
            if *dry_run {
                map.insert("dryRun".to_string(), serde_json::Value::Bool(true));
                map.insert(
                    "diff".to_string(),
                    serde_json::Value::String(FixHelpers::diff(plan)),
                );
            }
        }
        Self::pretty(&value)
    }

    /// `connor check --baseline --format json`: [`RenderHelpers::json`] plus `baseline`.
    pub fn json_with_baseline(
        report: &CheckReport,
        baseline: &serde_json::Value,
    ) -> Result<String, serde_json::Error> {
        let mut value = Self::json_value(report);
        value["baseline"] = baseline.clone();
        Self::pretty(&value)
    }

    fn json_value(report: &CheckReport) -> serde_json::Value {
        let components: Vec<&str> = report
            .components
            .iter()
            .map(|c| c.folder.as_str())
            .collect();
        let mut value = Self::json_fields(report, &components);
        if report.unverified() {
            value["notIndexed"] = serde_json::json!(report.not_indexed);
        }
        value
    }

    fn json_fields(report: &CheckReport, components: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "components": components,
            "diagnostics": report.diagnostics,
            "stoppedAtStage": report.stopped_at,
            "index": report.index,
            "claims": report.claims,
            "exceptions": report.exceptions,
            "snapshot": report.snapshot,
            "coverage": report.coverage,
        })
    }

    /// Keys sorted at every level: serde_json keeps insertion order when its
    /// `preserve_order` feature is on (the ACP SDK turns it on).
    fn pretty(value: &serde_json::Value) -> Result<String, serde_json::Error> {
        let mut sorted = value.clone();
        sorted.sort_all_objects();
        let mut out = serde_json::to_string_pretty(&sorted)?;
        out.push('\n');
        Ok(out)
    }

    /// The findings `--fix` left: C0004 that `--fix-uses` can add, and the rest, which
    /// need a human.
    fn remaining(diagnostics: &[Diagnostic], add_uses: bool) -> String {
        let (uses, human): (Vec<&Diagnostic>, Vec<&Diagnostic>) = diagnostics
            .iter()
            .partition(|d| d.code == Code::C0004 && !add_uses);
        let mut out = String::new();
        if !uses.is_empty() {
            let count = match uses.len() {
                1 => "1 undeclared dependency".to_string(),
                n => format!("{n} undeclared dependencies"),
            };
            out.push_str(&format!(
                "`--fix-uses` can add {count} (C0004) to `uses`; that changes intent, so check each one\n"
            ));
        }
        if !human.is_empty() {
            let codes = Self::per_code(human.iter().map(|d| d.code));
            out.push_str(&format!("needs a human: {}{codes}\n", human.len()));
        }
        out
    }

    /// ` (C0005: 2, C0007: 1)`, or nothing when there are no codes.
    fn per_code(codes: impl Iterator<Item = Code>) -> String {
        let mut counts: BTreeMap<Code, usize> = BTreeMap::new();
        for code in codes {
            *counts.entry(code).or_default() += 1;
        }
        if counts.is_empty() {
            return String::new();
        }
        let parts: Vec<String> = counts
            .iter()
            .map(|(code, n)| format!("{code}: {n}"))
            .collect();
        format!(" ({})", parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use connor_backend::check::{Code, Component, Diagnostic, Stage};
    use connor_backend::scip::MissingFix;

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
            claims: Vec::new(),
            exceptions: Vec::new(),
            coverage: Default::default(),
            snapshot: Default::default(),
            cycles: Vec::new(),
            not_indexed: Vec::new(),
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
  "claims": [],
  "components": [
    "."
  ],
  "coverage": {
    "rules": []
  },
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
  "exceptions": [],
  "index": [],
  "snapshot": {
    "changes": "",
    "dirty": false,
    "head": "",
    "id": "",
    "index": "",
    "specs": ""
  },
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
    fn code_that_was_not_indexed_is_unverified_not_ok() {
        let mut report = report(Vec::new());
        report.not_indexed = vec![connor_backend::check::NotIndexed {
            indexer: "ts web".to_string(),
            reason: "scip-typescript not found for `web`".to_string(),
            fix: Default::default(),
            components: vec!["web".to_string()],
        }];
        let text = RenderHelpers::text(&report);
        assert!(
            text.starts_with("unverified: 1 components, no findings; some code was not indexed"),
            "{text}"
        );
        let warning = RenderHelpers::not_indexed(&report, "init");
        assert!(warning.contains("unverified, not passing"), "{warning}");
        let json = RenderHelpers::json(&report).unwrap();
        assert!(json.contains("\"notIndexed\""), "{json}");
        assert!(
            !RenderHelpers::json(&self::report(Vec::new()))
                .unwrap()
                .contains("notIndexed")
        );
    }

    fn missing(indexer: &str, reason: &str, fix: MissingFix, components: &[&str]) -> CheckReport {
        let mut report = report(Vec::new());
        report.not_indexed = vec![connor_backend::check::NotIndexed {
            indexer: indexer.to_string(),
            reason: reason.to_string(),
            fix,
            components: components.iter().map(ToString::to_string).collect(),
        }];
        report
    }

    #[test]
    fn a_missing_scip_typescript_names_only_its_own_fixes() {
        let fix = MissingFix {
            install: vec![
                "npm install -g @sourcegraph/scip-typescript".to_string(),
                "cd apps/frontend && npm install --save-dev @sourcegraph/scip-typescript"
                    .to_string(),
            ],
            fetchable: true,
            ..MissingFix::default()
        };
        let report = missing(
            "ts apps/frontend",
            "scip-typescript not found for apps/frontend",
            fix,
            &["apps/frontend", "apps/frontend/src/chart"],
        );
        assert_eq!(
            RenderHelpers::not_indexed(&report, "init"),
            "warning: scip-typescript not found for apps/frontend; its components are not indexed: apps/frontend, apps/frontend/src/chart\n\
             \x20 install one of:\n\
             \x20   npm install -g @sourcegraph/scip-typescript\n\
             \x20   cd apps/frontend && npm install --save-dev @sourcegraph/scip-typescript\n\
             \x20 or let Connor fetch a pinned copy:   connor init --fetch-tools\n\
             \x20 or skip TypeScript indexing:         connor init --skip-index typescript\n\
             \x20 until then the dependency, flow and expose rules of these components are unverified, not passing\n"
        );
    }

    #[test]
    fn a_missing_rust_analyzer_names_only_its_own_fix() {
        let fix = MissingFix {
            install: vec!["rustup component add rust-analyzer".to_string()],
            ..MissingFix::default()
        };
        let report = missing("rust", "rust-analyzer not found", fix, &["."]);
        assert_eq!(
            RenderHelpers::not_indexed(&report, "check"),
            "warning: rust-analyzer not found; its components are not indexed: .\n\
             \x20 install:\n\
             \x20   rustup component add rust-analyzer\n\
             \x20 or skip Rust indexing:               connor check --skip-index rust\n\
             \x20 until then the dependency, flow and expose rules of these components are unverified, not passing\n"
        );
    }

    #[test]
    fn a_skipped_index_is_one_note() {
        let fix = MissingFix {
            skipped: true,
            ..MissingFix::default()
        };
        let report = missing(
            "ts web",
            "TypeScript indexing skipped (`--skip-index typescript`)",
            fix,
            &["web"],
        );
        assert_eq!(
            RenderHelpers::not_indexed(&report, "check"),
            "note: TypeScript indexing skipped (`--skip-index typescript`); not indexed: web (their rules are unverified)\n"
        );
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
