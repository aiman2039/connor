//! Spec coverage: what the specs leave out. Entry points (HTTP route handlers and `entry`
//! lines) that no flow names, and components without a `never`, `layer`, `expose`,
//! `effects` or `holds` line. `connor check -v` prints the counts; the root `require`
//! lines turn the gaps into findings (C0033, C0034), except the gaps that the coverage
//! baseline (`connor-coverage.json`) records.

pub(super) mod explain;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;

use super::baseline::{Baseline, BaselineHelpers};
use super::components::{Component, ComponentHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use super::flows::FlowOutcome;
use super::layers::LayerHelpers;
use crate::error::BackendError;
use crate::scip::{RouteDef, RouteHelpers, ScipGraph, ScipSymbol, SymbolPath};
use crate::scope::META_FILE;
use crate::spec::{Requirement, SPEC_FILE, Spec};

/// The coverage baseline: the gaps known when the `require` lines were turned on.
pub const COVERAGE_FILE: &str = "connor-coverage.json";

/// One coverage rule: how many entry points or components the specs cover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CoverageRule"))]
#[serde(rename_all = "camelCase")]
pub struct RuleCoverage {
    /// As written after `require`: `flows for entries`, `boundary`, ….
    pub rule: String,
    /// The root spec has the `require` line, so a gap not in the baseline is a finding.
    pub required: bool,
    pub covered: usize,
    pub total: usize,
    /// How many of the `total` items each component owns (a component rule counts 1 for
    /// the component itself), so a chart card can show its own coverage.
    pub totals: BTreeMap<String, usize>,
    /// The entry points or components the rule does not cover, sorted.
    pub gaps: Vec<CoverageGap>,
}

/// One entry point or component a coverage rule does not cover.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CoverageGap {
    /// Where to look: the route's file, the `entry` line's spec, or the component's spec.
    pub file: String,
    pub line: Option<usize>,
    /// The component an `allow` for the gap goes into.
    pub component: String,
    /// The `allow` target: the handler symbol (`Type::method`) or the rule.
    pub target: String,
    /// In words: `GET /api/check -> run_check`, `entry apps/cli.Run::run`, or the component.
    pub label: String,
    /// The coverage baseline records this gap, so it is not a finding.
    pub baselined: bool,
}

/// The coverage of one check run, rule by rule (`flows for entries` only when the flow
/// stage ran).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CheckCoverage"))]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub rules: Vec<RuleCoverage>,
}

impl Coverage {
    /// `entries 3/80 in flows · boundary 33/42 · …`, for `connor check -v`.
    pub fn line(&self) -> String {
        let parts: Vec<String> = self
            .rules
            .iter()
            .map(|r| {
                let name = if r.rule == Requirement::FlowsForEntries.text() {
                    format!("entries {}/{} in flows", r.covered, r.total)
                } else {
                    format!("{} {}/{}", r.rule, r.covered, r.total)
                };
                if r.required {
                    format!("{name} (required)")
                } else {
                    name
                }
            })
            .collect();
        format!("coverage: {}", parts.join(" · "))
    }
}

/// What the entry rule reads from the flow stage.
pub(super) struct EntryInput<'a> {
    pub(super) workspace_root: &'a Path,
    pub(super) folders: &'a [&'a str],
    pub(super) graph: &'a ScipGraph,
    pub(super) flows: &'a FlowOutcome,
}

pub(super) struct CoverageHelpers;

impl CoverageHelpers {
    /// The coverage baseline of the repo; empty when the file does not exist.
    pub(super) fn baseline(workspace_root: &Path) -> Result<Baseline, BackendError> {
        Ok(
            BaselineHelpers::read(&workspace_root.join(COVERAGE_FILE))?.unwrap_or(Baseline {
                version: 1,
                findings: BTreeMap::new(),
            }),
        )
    }

    /// The gaps of every rule in `coverage` that `components` require, as a baseline.
    pub fn snapshot(coverage: &Coverage) -> Baseline {
        let mut findings = BTreeMap::new();
        for rule in coverage.rules.iter().filter(|r| r.required) {
            let code = Self::code(&rule.rule);
            for gap in &rule.gaps {
                *findings
                    .entry(format!("{code}|{}|{}", gap.component, gap.target))
                    .or_default() += 1;
            }
        }
        Baseline {
            version: 1,
            findings,
        }
    }

    /// The component rules (`boundary`, `layer`, `expose`, `effects`, `holds`).
    pub(super) fn components(components: &[Component]) -> Vec<RuleCoverage> {
        let required = Self::required(components);
        let used: BTreeSet<String> = components
            .iter()
            .filter_map(|c| c.intent().map(|i| (c.folder.clone(), i)))
            .flat_map(|(folder, i)| {
                i.uses
                    .into_iter()
                    .map(|d| d.folder)
                    .filter(move |used| Self::limits(&folder, used))
            })
            // A `shared` component is meant for every component, listed or not (#723).
            .chain(
                components
                    .iter()
                    .filter(|c| c.spec.as_ref().is_some_and(|s| s.shared.is_some()))
                    .map(|c| c.folder.clone()),
            )
            .collect();
        let rules = [
            Requirement::Boundary,
            Requirement::Layer,
            Requirement::Expose,
            Requirement::Effects,
            Requirement::Holds,
        ];
        rules
            .into_iter()
            .map(|rule| {
                let mut covered = 0;
                let mut gaps = Vec::new();
                let mut totals = BTreeMap::new();
                for component in components.iter().filter(|c| c.folder != ".") {
                    if rule == Requirement::Expose && !used.contains(&component.folder) {
                        continue;
                    }
                    totals.insert(component.folder.clone(), 1);
                    if Self::has(components, component, rule) {
                        covered += 1;
                    } else {
                        gaps.push(Self::component_gap(component, rule));
                    }
                }
                gaps.sort();
                RuleCoverage {
                    rule: rule.text().to_string(),
                    required: required.contains(&rule),
                    covered,
                    total: covered + gaps.len(),
                    totals,
                    gaps,
                }
            })
            .collect()
    }

    /// The entry points: each HTTP route handler and each `entry` line, covered when a
    /// step of some flow names its symbol.
    pub(super) fn entries(components: &[Component], input: &EntryInput<'_>) -> RuleCoverage {
        let mut seen = BTreeSet::new();
        let mut covered = 0;
        let mut gaps = Vec::new();
        let mut totals: BTreeMap<String, usize> = BTreeMap::new();
        let mut count = |id: &str, gap: CoverageGap| {
            *totals.entry(gap.component.clone()).or_default() += 1;
            if input.flows.named.contains(id) {
                covered += 1;
            } else {
                gaps.push(gap);
            }
        };
        for (route, symbol) in Self::routes(input) {
            seen.insert(symbol.id.clone());
            let Some(owner) = DependencyHelpers::owner(input.folders, &symbol.file) else {
                continue;
            };
            count(
                &symbol.id,
                CoverageGap {
                    file: route.file.clone(),
                    line: Some(route.line as usize),
                    component: owner.to_string(),
                    target: Self::short(symbol),
                    label: format!("{} {} -> {}", route.method, route.path, route.handler),
                    baselined: false,
                },
            );
        }
        for entry in &input.flows.entries {
            if !seen.insert(entry.symbol_id.clone()) {
                continue;
            }
            count(
                &entry.symbol_id,
                CoverageGap {
                    file: ComponentHelpers::rel_file(&entry.component, SPEC_FILE),
                    line: Some(entry.line),
                    component: entry.owner.clone(),
                    target: entry.short.clone(),
                    label: format!("entry {}.{}", entry.owner, entry.short),
                    baselined: false,
                },
            );
        }
        gaps.sort();
        RuleCoverage {
            rule: Requirement::FlowsForEntries.text().to_string(),
            required: Self::required(components).contains(&Requirement::FlowsForEntries),
            covered,
            total: covered + gaps.len(),
            totals,
            gaps,
        }
    }

    /// Findings for the gaps of the required rules that the baseline does not record; marks
    /// the recorded ones `baselined`.
    pub(super) fn findings(rules: &mut [RuleCoverage], baseline: &Baseline) -> Vec<Diagnostic> {
        let mut remaining = baseline.findings.clone();
        let mut out = Vec::new();
        for rule in rules.iter_mut().filter(|r| r.required) {
            let code = Self::code(&rule.rule);
            for gap in &mut rule.gaps {
                let key = format!("{code}|{}|{}", gap.component, gap.target);
                if let Some(count) = remaining.get_mut(&key).filter(|c| **c > 0) {
                    *count -= 1;
                    gap.baselined = true;
                    continue;
                }
                out.push(Self::finding(code, &rule.rule, gap));
            }
        }
        out
    }

    fn finding(code: Code, rule: &str, gap: &CoverageGap) -> Diagnostic {
        let (message, help, stage) = if code == Code::C0033 {
            (
                format!("entry point `{}` is in no flow", gap.label),
                format!(
                    "add a `flow` whose steps name `{}.{}`, or `allow C0033 {} reason \"…\"`; the root spec says `require {rule}`",
                    gap.component, gap.target, gap.target
                ),
                Stage::Flows,
            )
        } else {
            (
                format!(
                    "component `{}` has no {}; the root spec says `require {rule}`",
                    gap.component,
                    Self::wanted(rule)
                ),
                format!(
                    "add the line, or `allow C0034 {rule} reason \"…\"` in `{}`",
                    gap.file
                ),
                Stage::Intent,
            )
        };
        Diagnostic {
            file: gap.file.clone(),
            line: gap.line,
            code,
            message,
            help: Some(help),
            component: Some(gap.component.clone()),
            target: Some(gap.target.clone()),
            stage,
        }
    }

    /// The line a component rule asks for, in words.
    fn wanted(rule: &str) -> &'static str {
        match rule {
            "boundary" => "`never` line (a folder, a package or an effect)",
            "layer" => "`layer` line (its own or a parent's)",
            "expose" => "`expose` line, though other components use it",
            "effects" => "`effects` line",
            _ => "`holds` or `unverified` line",
        }
    }

    fn code(rule: &str) -> Code {
        if rule == Requirement::FlowsForEntries.text() {
            Code::C0033
        } else {
            Code::C0034
        }
    }

    fn required(components: &[Component]) -> BTreeSet<Requirement> {
        components
            .iter()
            .find(|c| c.folder == ".")
            .and_then(|c| c.spec.as_ref())
            .map(|s| s.requires.iter().map(|r| r.rule).collect())
            .unwrap_or_default()
    }

    /// True when `user`'s use of `owner` is one that an `expose` line of `owner` limits:
    /// not a use from inside `owner` (its descendants) nor from one of its ancestors (C0019).
    fn limits(user: &str, owner: &str) -> bool {
        DependencyHelpers::counts(user, owner) && !ComponentHelpers::is_inside(user, owner)
    }

    fn has(components: &[Component], component: &Component, rule: Requirement) -> bool {
        if rule == Requirement::Layer {
            return LayerHelpers::has_layer(components, &component.folder);
        }
        let Some(spec) = &component.spec else {
            return false;
        };
        match rule {
            Requirement::Boundary => Self::has_boundary(spec),
            Requirement::Expose => !spec.expose.is_empty(),
            Requirement::Effects => spec.packages.effects.is_some(),
            Requirement::Holds => !spec.holds.is_empty() || !spec.unverified.is_empty(),
            _ => true,
        }
    }

    fn has_boundary(spec: &Spec) -> bool {
        !spec.never.is_empty()
            || !spec.packages.never.is_empty()
            || !spec.packages.never_effects.is_empty()
    }

    fn component_gap(component: &Component, rule: Requirement) -> CoverageGap {
        let file = if component.spec.is_some() {
            ComponentHelpers::rel_file(&component.folder, SPEC_FILE)
        } else {
            ComponentHelpers::rel_file(&component.folder, META_FILE)
        };
        CoverageGap {
            file,
            line: None,
            component: component.folder.clone(),
            target: rule.text().to_string(),
            label: component.folder.clone(),
            baselined: false,
        }
    }

    /// Each HTTP route with its handler: a non-test function of that name in the component
    /// of the route's file or a component inside it (a `Self::handler` may be defined in
    /// another file of an `impl` split over files). The route's own file wins, then its
    /// own component, then the first by file and line.
    fn routes<'g>(input: &EntryInput<'g>) -> Vec<(RouteDef, &'g ScipSymbol)> {
        let files: BTreeSet<&str> = input
            .graph
            .symbols
            .iter()
            .filter(|s| !s.test && s.file.ends_with(".rs"))
            .map(|s| s.file.as_str())
            .collect();
        let paths: Vec<std::path::PathBuf> =
            files.iter().map(|f| input.workspace_root.join(f)).collect();
        let mut handlers: BTreeMap<&str, Vec<(&str, &ScipSymbol)>> = BTreeMap::new();
        for symbol in input.graph.symbols.iter().filter(|s| s.callable && !s.test) {
            if let Some(owner) = DependencyHelpers::owner(input.folders, &symbol.file) {
                handlers
                    .entry(symbol.name.as_str())
                    .or_default()
                    .push((owner, symbol));
            }
        }
        RouteHelpers::extract(input.workspace_root, &paths)
            .into_iter()
            .filter_map(|route| {
                let owner = DependencyHelpers::owner(input.folders, &route.file)?;
                let (_, first) = handlers
                    .get(route.handler.as_str())?
                    .iter()
                    .filter(|(o, _)| *o == owner || ComponentHelpers::is_inside(o, owner))
                    .min_by_key(|(o, s)| (s.file != route.file, *o != owner, &s.file, s.line))?;
                Some((route, *first))
            })
            .collect()
    }

    fn short(symbol: &ScipSymbol) -> String {
        SymbolPath::parse(&symbol.symbol).map_or_else(|| symbol.name.clone(), |p| p.short())
    }
}

#[cfg(test)]
mod tests;
