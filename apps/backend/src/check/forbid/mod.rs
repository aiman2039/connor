//! `forbid unsafe`, `forbid panic`, `forbid index` and `forbid blocking_in_async` (C0035):
//! constructs a component's non-test Rust and TypeScript code must not have. tree-sitter
//! finds them; the SCIP index, when it has the file, confirms that a lock or a blocking
//! call is the standard library (or Node) one. No repo code runs.

mod explain;
mod scan;
mod scan_ts;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) use explain::C0035;
use scan::{Hit, RustScan, StdPath};
use scan_ts::TsScan;

use super::claims::{Claim, ClaimKind, Verdict, WitnessHop};
use super::components::{Component, ComponentHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scip::{ScipGraph, ScipHelpers};
use crate::scope::ScopeHelpers;
use crate::spec::{ClaimIds, Forbid, ForbidRule};

/// What the `forbid` check reads.
pub(super) struct ForbidCheck<'a> {
    pub(super) workspace_root: &'a Path,
    pub(super) components: &'a [Component],
    pub(super) folders: &'a [&'a str],
    pub(super) graph: &'a ScipGraph,
}

/// One `forbid` rule's claim, as the claims list judged it.
pub(super) struct ForbidClaim<'a> {
    pub(super) folder: &'a str,
    pub(super) file: &'a str,
    pub(super) forbid: &'a Forbid,
    /// The C0035 hits of the rule that no `allow` covers.
    pub(super) open: &'a [&'a Diagnostic],
    pub(super) verdict: Verdict,
    pub(super) detail: Option<String>,
}

pub(super) struct ForbidHelpers;

impl ForbidHelpers {
    /// C0035 for each hit of a `forbid` rule in the non-test Rust and TypeScript code a
    /// component owns (not its sub-components). The target is `<rule>:<file>`.
    pub(super) fn check(input: &ForbidCheck<'_>) -> Vec<Diagnostic> {
        let ForbidCheck {
            workspace_root,
            components,
            folders,
            graph,
        } = input;
        let rules: BTreeMap<&str, BTreeSet<ForbidRule>> = components
            .iter()
            .filter_map(|c| {
                let spec = c.spec.as_ref()?;
                let rules: BTreeSet<ForbidRule> = spec.forbids.iter().map(|f| f.rule).collect();
                (!rules.is_empty()).then_some((c.folder.as_str(), rules))
            })
            .collect();
        if rules.is_empty() {
            return Vec::new();
        }
        let confirmed = StdRefs::of(graph);
        let mut out = Vec::new();
        for file in Self::source_files(workspace_root, &rules) {
            let Some(owner) = DependencyHelpers::owner(folders, &file) else {
                continue;
            };
            let Some(owned) = rules.get(owner) else {
                continue;
            };
            if ScipHelpers::is_test_file(workspace_root, &file) {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(workspace_root.join(&file)) else {
                continue;
            };
            let hits = if file.ends_with(".rs") {
                RustScan::scan(&source)
            } else {
                TsScan::scan(&source, file.ends_with(".tsx"))
            };
            out.extend(
                hits.into_iter()
                    .filter(|hit| owned.contains(&hit.rule))
                    .filter(|hit| hit.std.is_none_or(|std| confirmed.has(&file, std)))
                    .map(|hit| Self::finding(owner, &file, &hit)),
            );
        }
        out
    }

    /// True for a C0035 hit of `rule` in `component`.
    pub(super) fn is_hit(finding: &Diagnostic, component: &str, rule: ForbidRule) -> bool {
        finding.code == Code::C0035
            && finding.component.as_deref() == Some(component)
            && finding.target.as_deref().and_then(ForbidRule::of_target) == Some(rule)
    }

    /// `file:line message (+n more)` of the first open hit.
    pub(super) fn detail(open: &[&Diagnostic]) -> Option<String> {
        let first = open.first()?;
        let more = match open.len().saturating_sub(1) {
            0 => String::new(),
            n => format!(" (+{n} more)"),
        };
        Some(format!(
            "{}:{} {}{more}",
            first.file,
            first.line.unwrap_or_default(),
            first.message
        ))
    }

    /// The claim; a violated one has every open hit as a witness hop at its `file:line`.
    pub(super) fn claim(input: &ForbidClaim<'_>) -> Claim {
        let ForbidClaim {
            folder,
            file,
            forbid,
            open,
            verdict,
            detail,
        } = input;
        let witness = match verdict {
            Verdict::Violated => open
                .iter()
                .map(|d| WitnessHop {
                    from: None,
                    from_name: None,
                    from_folder: Some((*folder).to_string()),
                    to: d.target.clone().unwrap_or_default(),
                    to_name: d.message.clone(),
                    to_folder: None,
                    file: d.file.clone(),
                    line: d.line.unwrap_or_default() as u32,
                })
                .collect(),
            _ => Vec::new(),
        };
        Claim {
            id: ClaimIds::forbid(folder, forbid.rule),
            component: (*folder).to_string(),
            kind: ClaimKind::Forbid,
            file: (*file).to_string(),
            line: Some(forbid.line),
            from: (*folder).to_string(),
            to: (*folder).to_string(),
            label: format!("forbid {}", forbid.rule.text()),
            group: None,
            verdict: verdict.clone(),
            detail: detail.clone(),
            witness,
            direct: false,
            tier: None,
        }
    }

    fn finding(component: &str, file: &str, hit: &Hit) -> Diagnostic {
        let rule = hit.rule.text();
        let ts = !file.ends_with(".rs");
        let fix = match hit.rule {
            ForbidRule::Unsafe if ts => {
                "use `unknown` and narrow it, fix the type error instead of hiding it, and parse instead of `eval`"
            }
            ForbidRule::Panic if ts => {
                "return a result (`{ ok: false, error }`) or catch it in the function; narrow instead of `!`"
            }
            ForbidRule::Unsafe => {
                "remove the `unsafe` code or move it to a component without `forbid unsafe`"
            }
            ForbidRule::Panic => "return an error instead (`?`, `ok_or`, `let … else`)",
            ForbidRule::Index => "use `.get(i)` / `.get(a..b)` and handle `None`",
            ForbidRule::BlockingInAsync => match hit.std {
                Some(StdPath::NodeSync) => {
                    "use the promise API (`fs/promises`, `util.promisify(exec)`) and `await` it"
                }
                Some(StdPath::SyncLock) => {
                    "drop the guard before `.await` (a block or `drop(guard)`), or use `tokio::sync::Mutex`"
                }
                _ => {
                    "use `tokio::fs` / `tokio::time::sleep`, or move the call into `tokio::task::spawn_blocking`"
                }
            },
        };
        Diagnostic {
            file: file.to_string(),
            line: Some(hit.line),
            code: Code::C0035,
            message: format!("`forbid {rule}`: {} in non-test code", hit.what),
            help: Some(format!(
                "{fix}; or add `allow C0035 {rule}:{file} reason \"<why>\" until YYYY-MM-DD`"
            )),
            component: Some(component.to_string()),
            target: Some(format!("{rule}:{file}")),
            stage: Stage::Dependencies,
        }
    }

    /// Rust and TypeScript files (repo-relative, sorted) of the folders inside a component
    /// with rules.
    fn source_files(
        workspace_root: &Path,
        rules: &BTreeMap<&str, BTreeSet<ForbidRule>>,
    ) -> Vec<String> {
        let folders = ScopeHelpers::walk_folders(workspace_root).unwrap_or_default();
        let mut out = Vec::new();
        for folder in folders.iter().filter(|f| {
            rules
                .keys()
                .any(|c| *c == "." || *c == f.as_str() || ComponentHelpers::is_inside(f, c))
        }) {
            let Ok(entries) = std::fs::read_dir(workspace_root.join(folder)) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let source = name.ends_with(".rs") || TsScan::is_ts_file(&name);
                if source && entry.file_type().is_ok_and(|t| t.is_file()) {
                    out.push(ComponentHelpers::rel_file(folder, &name));
                }
            }
        }
        out.sort();
        out
    }
}

/// What the SCIP index says about the standard library uses of each file.
struct StdRefs {
    /// Files the index has.
    indexed: BTreeSet<String>,
    /// Non-test `std` (and Node `*Sync`) references by file.
    uses: BTreeSet<(String, StdPath)>,
}

impl StdRefs {
    fn of(graph: &ScipGraph) -> Self {
        let indexed = graph
            .symbols
            .iter()
            .map(|s| s.file.clone())
            .chain(graph.refs.iter().map(|r| r.from_file.clone()))
            .chain(graph.externals.iter().map(|e| e.from_file.clone()))
            .collect();
        let uses = graph
            .externals
            .iter()
            .filter(|e| !e.from_test)
            .filter_map(|e| {
                if e.package == "@types/node" {
                    let sync = e.path.last().is_some_and(|p| p.ends_with("Sync"));
                    return sync.then(|| (e.from_file.clone(), StdPath::NodeSync));
                }
                if e.package != "std" {
                    return None;
                }
                let path: Vec<&str> = e.path.iter().map(String::as_str).collect();
                let key = match path.as_slice() {
                    ["fs", ..] => StdPath::Fs,
                    ["thread", .., "sleep"] => StdPath::ThreadSleep,
                    ["sync", rest @ ..]
                        if rest.iter().any(|p| matches!(*p, "Mutex" | "RwLock")) =>
                    {
                        StdPath::SyncLock
                    }
                    _ => return None,
                };
                Some((e.from_file.clone(), key))
            })
            .collect();
        Self { indexed, uses }
    }

    /// True unless the index has `file` and shows no such `std` use in it (then the call
    /// is a local `fs` module, a `tokio` lock, …).
    fn has(&self, file: &str, std: StdPath) -> bool {
        !self.indexed.contains(file) || self.uses.contains(&(file.to_string(), std))
    }
}

#[cfg(test)]
mod tests;
