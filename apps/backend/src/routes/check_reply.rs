//! The reply of `GET /api/check` and `POST /api/check/evidence`.

use serde::Serialize;

use crate::check::{
    CheckReport, Claim, Coverage, Cycle, Diagnostic, EvidenceSummary, Exception, Snapshot,
};
use crate::scip::LiveIndexStatus;
use crate::spec::Spec;

/// The declared dependencies of one component, from its spec or `.connor.jsonc`.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct ComponentIntent {
    pub(crate) component: String,
    /// The file the intent comes from: `.connor.md`, else `.connor.jsonc`.
    pub(crate) file: String,
    pub(crate) uses: Vec<String>,
    pub(crate) never: Vec<String>,
}

/// `connor check` for the chart overlays: findings, each component's declared intent,
/// the parsed specs, and the claims with their verdicts.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CheckResponse"))]
pub(crate) struct CheckReply {
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) intents: Vec<ComponentIntent>,
    pub(crate) specs: Vec<Spec>,
    pub(crate) cycles: Vec<Cycle>,
    pub(crate) evidence: EvidenceSummary,
    pub(crate) claims: Vec<Claim>,
    pub(crate) exceptions: Vec<Exception>,
    pub(crate) snapshot: Snapshot,
    pub(crate) coverage: Coverage,
    pub(crate) index: Vec<LiveIndexStatus>,
    /// Set by `?component=` or `?scope=`: the component whose findings the reply keeps.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub(crate) component: Option<String>,
}

impl CheckReply {
    /// The reply for `report`; `index` is its SCIP status with the live state added.
    pub(crate) fn new(report: CheckReport, index: Vec<LiveIndexStatus>) -> Self {
        let intents = report
            .components
            .iter()
            .filter_map(|c| {
                let intent = c.intent()?;
                Some(ComponentIntent {
                    component: c.folder.clone(),
                    uses: intent.uses.iter().map(|d| d.folder.clone()).collect(),
                    never: intent.never.iter().map(|d| d.folder.clone()).collect(),
                    file: intent.file,
                })
            })
            .collect();
        let evidence = EvidenceSummary::of(&report.claims);
        Self {
            diagnostics: report.diagnostics,
            intents,
            specs: report
                .components
                .into_iter()
                .filter_map(|c| c.spec)
                .collect(),
            cycles: report.cycles,
            evidence,
            claims: report.claims,
            exceptions: report.exceptions,
            snapshot: report.snapshot,
            coverage: report.coverage,
            index,
            component: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// The reply as the route built it with `json!` before it had a type.
    fn legacy(report: &CheckReport, index: &[LiveIndexStatus]) -> Value {
        let intents: Vec<Value> = report
            .components
            .iter()
            .filter_map(|c| {
                let intent = c.intent()?;
                Some(json!({
                    "component": c.folder,
                    "file": intent.file,
                    "uses": intent.uses.iter().map(|d| d.folder.clone()).collect::<Vec<_>>(),
                    "never": intent.never.iter().map(|d| d.folder.clone()).collect::<Vec<_>>(),
                }))
            })
            .collect();
        let specs: Vec<&Spec> = report
            .components
            .iter()
            .filter_map(|c| c.spec.as_ref())
            .collect();
        json!({
            "diagnostics": report.diagnostics,
            "intents": intents,
            "specs": specs,
            "cycles": report.cycles,
            "evidence": EvidenceSummary::of(&report.claims),
            "claims": report.claims,
            "exceptions": report.exceptions,
            "snapshot": report.snapshot,
            "coverage": report.coverage,
            "index": index,
        })
    }

    #[test]
    fn the_typed_reply_matches_the_json_reply() {
        let root = super::super::tests::repo();
        super::super::tests::write(
            &root,
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
        );
        super::super::tests::write(
            &root,
            "a/.connor.md",
            "```connor\ncomponent a\nuses .\nnever b\nlayer core\ntag t\nflow f\n  a -> .\nholds \"x\"\n  by a.tests::x\nunverified \"y\" reason \"z\"\nallow C0004 b reason \"r\" until 2099-01-01 issue #1\n```\n",
        );
        super::super::tests::write(&root, "b/Cargo.toml", "");
        let report = crate::check::CheckHelpers::run(
            &root,
            &crate::scip::ScipIndex::new(),
            crate::check::CheckMode::AllStages,
        )
        .unwrap();
        let index: Vec<LiveIndexStatus> = Vec::new();
        let expected = legacy(&report, &index);
        let typed = serde_json::to_value(CheckReply::new(report, index)).unwrap();
        assert_eq!(typed, expected);
        assert!(typed["specs"].as_array().is_some_and(|s| !s.is_empty()));
        assert!(
            typed["diagnostics"]
                .as_array()
                .is_some_and(|d| !d.is_empty())
        );
    }
}
