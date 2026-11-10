//! The claims of `holds` and `unverified` statements, and the C0031 warning for the old
//! prose `spec` field.

use super::super::claims::{Claim, ClaimKind, ClaimsInput, Verdict, Witnesses};
use super::super::diagnostic::{Code, Diagnostic, Stage};
use super::EvidenceTier;
use crate::scope::META_FILE;
use crate::spec::{ClaimIds, Evidence, Holds, Quote, SPEC_FILE, Spec, Unverified};

/// What the statement claims of one component read.
pub(in crate::check) struct StatementInput<'a> {
    pub(in crate::check) folder: &'a str,
    /// The component's `.connor.md`, repo-relative.
    pub(in crate::check) file: &'a str,
    /// Raw findings (before `allow`).
    pub(in crate::check) raw: &'a [Diagnostic],
    /// Why the flow stage (which checks the evidence) did not run, when it did not.
    pub(in crate::check) not_run: Option<String>,
    /// The location of each usable test, by statement claim id.
    pub(in crate::check) witnesses: &'a Witnesses,
}

impl<'a> StatementInput<'a> {
    /// The input for one component of a claims run.
    pub(in crate::check) fn new(
        folder: &'a str,
        file: &'a str,
        claims: &'a ClaimsInput<'a>,
    ) -> Self {
        let flows = Stage::Flows;
        let not_run = claims.stopped_at.filter(|last| flows > *last).map(|_| {
            format!(
                "stage {} ({}) did not run: an earlier stage has findings",
                flows.number(),
                flows.name()
            )
        });
        Self {
            folder,
            file,
            raw: claims.raw,
            not_run,
            witnesses: claims.witnesses,
        }
    }
}

pub(in crate::check) struct StatementClaims;

/// How the `holds` evidence of one check run stands (`GET /api/check` `evidence`).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct EvidenceSummary {
    /// Statements whose every test passed at the current code (run now or cached).
    pub passed: usize,
    /// Statements with a test that failed in this run (C0032).
    pub failed: usize,
    /// Statements with no result at the current code: evidence not run, or stale.
    pub not_run: usize,
}

impl EvidenceSummary {
    /// The counts over the `holds` claims of a run.
    pub fn of(claims: &[Claim]) -> Self {
        let mut out = Self::default();
        for claim in claims.iter().filter(|c| c.kind == ClaimKind::Holds) {
            match &claim.verdict {
                Verdict::Proven => out.passed += 1,
                // A violated statement with located tests: one of them failed.
                Verdict::Violated if !claim.witness.is_empty() => out.failed += 1,
                Verdict::Unchecked { .. } => out.not_run += 1,
                _ => {}
            }
        }
        out
    }
}

impl StatementClaims {
    /// One claim per `holds` and per `unverified` statement of `spec`.
    pub(in crate::check) fn build(spec: &Spec, input: &StatementInput<'_>) -> Vec<Claim> {
        let mut out: Vec<Claim> = spec.holds.iter().map(|h| Self::holds(h, input)).collect();
        out.extend(spec.unverified.iter().map(|u| Self::unverified(u, input)));
        out
    }

    /// Applies the evidence results: a statement whose every test passed at the current
    /// key is `proven`; one that did not run says why. A violated claim stays violated.
    /// Every statement with usable tests gets its tier.
    pub(in crate::check) fn apply(claims: &mut [Claim], evidence: &super::run::EvidenceOutcome) {
        for claim in claims.iter_mut().filter(|c| c.kind == ClaimKind::Holds) {
            claim.tier = evidence.tiers.get(&claim.id).copied();
            if !matches!(claim.verdict, Verdict::Unchecked { .. }) {
                continue;
            }
            if evidence.proven.contains(&claim.id) {
                claim.verdict = Verdict::Proven;
            } else if let Some(why) = evidence.not_run.get(&claim.id) {
                claim.verdict = Verdict::Unchecked { why: why.clone() };
            }
        }
    }

    /// `; holds: 12 proven, 0 violated, 3 not run (tiers: 13 example, 1 property, 1 proof);
    /// 40 unverified`, empty without statements. The tiers part is absent when no claim
    /// has one.
    pub(in crate::check) fn summary(claims: &[Claim]) -> String {
        let holds: Vec<&Claim> = claims
            .iter()
            .filter(|c| c.kind == ClaimKind::Holds)
            .collect();
        let unverified = claims
            .iter()
            .filter(|c| c.kind == ClaimKind::Unverified)
            .count();
        if holds.is_empty() && unverified == 0 {
            return String::new();
        }
        let state = |name: &str| holds.iter().filter(|c| c.verdict.name() == name).count();
        let tier = |tier: EvidenceTier| holds.iter().filter(|c| c.tier == Some(tier)).count();
        let tiers = if holds.iter().any(|c| c.tier.is_some()) {
            format!(
                " (tiers: {} example, {} property, {} proof)",
                tier(EvidenceTier::Example),
                tier(EvidenceTier::Property),
                tier(EvidenceTier::Proof)
            )
        } else {
            String::new()
        };
        format!(
            "; holds: {} proven, {} violated, {} not run{tiers}; {unverified} unverified",
            state("proven"),
            state("violated"),
            state("unchecked")
        )
    }

    /// C0031 (a warning): the old prose `spec` field. Nothing checks it; the statements
    /// belong in the spec block as `holds` or `unverified`.
    pub(in crate::check) fn prose_warning(file: &str, folder: &str, count: usize) -> Diagnostic {
        Diagnostic {
            file: file.to_string(),
            line: None,
            code: Code::C0031,
            message: format!(
                "`{META_FILE}` has {count} prose `spec` statement(s); nothing checks them"
            ),
            help: Some(format!(
                "move to holds/unverified in `{SPEC_FILE}`: `connor spec migrate` writes each one as `unverified … reason \"migrated, no evidence yet\"`"
            )),
            component: Some(folder.to_string()),
            target: Some(folder.to_string()),
            stage: Stage::Metadata,
        }
    }

    /// `violated` for a C0029 / C0030 finding; else `unchecked`: this check does not run
    /// the tests, so no result is known.
    fn holds(holds: &Holds, input: &StatementInput<'_>) -> Claim {
        let finding = input.raw.iter().find(|d| {
            matches!(d.code, Code::C0029 | Code::C0030 | Code::C0032)
                && d.component.as_deref() == Some(input.folder)
                && d.target.as_deref() == Some(holds.text.as_str())
        });
        let tests: Vec<String> = holds.by.iter().map(Evidence::text).collect();
        let mut claim = Self::claim(input, ClaimKind::Holds, holds.line, &holds.text);
        claim.witness = input.witnesses.get(&claim.id).cloned().unwrap_or_default();
        if let Some(finding) = finding {
            claim.verdict = Verdict::Violated;
            claim.detail = Some(finding.message.clone());
            // Only a failed run keeps the tests: they exist, and one of them fails.
            if finding.code != Code::C0032 {
                claim.witness.clear();
            }
            return claim;
        }
        let why = input
            .not_run
            .clone()
            .unwrap_or_else(|| "evidence not run".to_string());
        if input.not_run.is_none() {
            claim.detail = Some(format!("by {}", tests.join(", ")));
        }
        claim.verdict = Verdict::Unchecked { why };
        claim
    }

    fn unverified(statement: &Unverified, input: &StatementInput<'_>) -> Claim {
        let mut claim = Self::claim(
            input,
            ClaimKind::Unverified,
            statement.line,
            &statement.text,
        );
        claim.verdict = Verdict::Unchecked {
            why: statement.reason.clone(),
        };
        claim
    }

    fn claim(input: &StatementInput<'_>, kind: ClaimKind, line: usize, text: &str) -> Claim {
        let keyword = if kind == ClaimKind::Holds {
            "holds"
        } else {
            "unverified"
        };
        Claim {
            id: ClaimIds::statement(input.folder, text),
            component: input.folder.to_string(),
            kind,
            file: input.file.to_string(),
            line: Some(line),
            from: input.folder.to_string(),
            to: input.folder.to_string(),
            label: format!("{keyword} {}", Quote::text(text)),
            group: None,
            verdict: Verdict::Proven,
            detail: None,
            witness: Vec::new(),
            direct: false,
            tier: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    fn finding(code: Code, target: &str, line: usize) -> Diagnostic {
        Diagnostic {
            file: "a/.connor.md".to_string(),
            line: Some(line),
            code,
            message: format!("{code} at {line}"),
            help: None,
            component: Some("a".to_string()),
            target: Some(target.to_string()),
            stage: code.stage(),
        }
    }

    #[test]
    fn statements_are_one_claim_each_with_one_verdict() {
        let spec = SpecParser::parse_dsl(
            "component a\nholds \"ok\"\n  by a.tests::ok\nholds \"bad\"\n  by a.tests::gone\nholds \"bare\"\nunverified \"later\" reason \"needs a recording\"\n",
            "a",
        )
        .unwrap();
        let raw = [
            finding(Code::C0029, "bad", 5),
            finding(Code::C0030, "bare", 6),
        ];
        let witnesses = Witnesses::new();
        let input = |not_run: Option<String>| StatementInput {
            folder: "a",
            file: "a/.connor.md",
            raw: &raw,
            not_run,
            witnesses: &witnesses,
        };
        let claims = StatementClaims::build(&spec, &input(None));
        assert_eq!(claims.len(), 4, "{claims:?}");
        let verdict = |label: &str| {
            claims
                .iter()
                .find(|c| c.label == label)
                .unwrap()
                .verdict
                .clone()
        };
        assert_eq!(
            verdict("holds \"ok\""),
            Verdict::Unchecked {
                why: "evidence not run".to_string()
            }
        );
        assert_eq!(verdict("holds \"bad\""), Verdict::Violated);
        assert_eq!(verdict("holds \"bare\""), Verdict::Violated);
        let later = claims
            .iter()
            .find(|c| c.label == "unverified \"later\"")
            .unwrap();
        assert_eq!(later.kind, ClaimKind::Unverified);
        assert_eq!(
            later.verdict,
            Verdict::Unchecked {
                why: "needs a recording".to_string()
            }
        );
        assert_eq!(later.id, ClaimIds::statement("a", "later"));
        assert_eq!(
            StatementClaims::summary(&claims),
            "; holds: 0 proven, 2 violated, 1 not run; 1 unverified"
        );
        assert_eq!(StatementClaims::summary(&[]), "");
        let mut tiered = claims.clone();
        let evidence = super::super::run::EvidenceOutcome {
            tiers: [(ClaimIds::statement("a", "ok"), EvidenceTier::Property)].into(),
            ..Default::default()
        };
        StatementClaims::apply(&mut tiered, &evidence);
        let ok = tiered.iter().find(|c| c.label == "holds \"ok\"").unwrap();
        assert_eq!(ok.tier, Some(EvidenceTier::Property));
        assert_eq!(
            StatementClaims::summary(&tiered),
            "; holds: 0 proven, 2 violated, 1 not run (tiers: 0 example, 1 property, 0 proof); 1 unverified"
        );
        let early = StatementClaims::build(&spec, &input(Some("stage 4 did not run".to_string())));
        let ok = early.iter().find(|c| c.label == "holds \"ok\"").unwrap();
        assert!(
            matches!(&ok.verdict, Verdict::Unchecked { why } if why.contains("did not run")),
            "{ok:?}"
        );
    }
}
