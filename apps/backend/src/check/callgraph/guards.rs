//! Guards (#686): `guard <from> -> <sink> via <gate>` claims that every non-test call path
//! from `from` to `sink` passes through `gate`. The proof is reachability with the gate
//! removed: a breadth-first search from `from` that never enters a gate function. When it
//! reaches `sink`, that chain is the shortest bypass (C0036). When it does not, `gate`
//! dominates `sink` on every path from `from`, and the shortest path through the gate is
//! the witness.

use std::collections::HashSet;

use super::{FnGraph, FnNode};
use crate::check::claims::Witnesses;
use crate::check::claims::{Claim, ClaimKind, Judge, Verdict, WitnessHop};
use crate::check::components::{Component, ComponentHelpers};
use crate::check::diagnostic::{Code, Diagnostic, Stage};
use crate::check::flows::CodeIndex;
use crate::scip::{ScipGraph, ScipRef, SymbolPath};
use crate::spec::{ClaimIds, SPEC_FILE};
use crate::spec::{Endpoint, Guard};

/// The guard findings and the witness of each proven guard.
pub(in crate::check) struct GuardOutcome {
    pub(in crate::check) findings: Vec<Diagnostic>,
    pub(in crate::check) witnesses: Witnesses,
}

pub(in crate::check) struct GuardHelpers;

impl GuardHelpers {
    /// C0012 for a guard end that names no function, C0036 for a bypass.
    pub(in crate::check) fn check(
        components: &[Component],
        folders: &[&str],
        scip: &ScipGraph,
        calls: &FnGraph,
    ) -> GuardOutcome {
        let mut outcome = GuardOutcome {
            findings: Vec::new(),
            witnesses: Witnesses::new(),
        };
        if components
            .iter()
            .all(|c| c.spec.as_ref().is_none_or(|s| s.guards.is_empty()))
        {
            return outcome;
        }
        let ends = Endpoints::new(components, folders, scip);
        for component in components {
            let Some(spec) = &component.spec else {
                continue;
            };
            let file = ComponentHelpers::rel_file(&component.folder, SPEC_FILE);
            for guard in &spec.guards {
                let finding = |code: Code, message: String, help: &str| Diagnostic {
                    file: file.clone(),
                    line: Some(guard.line),
                    code,
                    message: format!("guard `{}`: {message}", guard.text()),
                    help: Some(help.to_string()),
                    component: Some(component.folder.clone()),
                    target: Some(guard.sink.folder.clone()),
                    stage: Stage::Flows,
                };
                let resolved = [&guard.from, &guard.sink, &guard.gate]
                    .map(|end| ends.functions(end).map(|ids| Self::nodes(calls, &ids)));
                let [Ok(from), Ok(sink), Ok(gate)] = resolved else {
                    for problem in resolved.into_iter().filter_map(Result::err) {
                        outcome.findings.push(finding(
                            Code::C0012,
                            problem,
                            "name a component folder, or one function or type defined in it (`Type::method`)",
                        ));
                    }
                    continue;
                };
                let mut starts: Vec<FnNode> = from.iter().copied().collect();
                starts.sort_by(|a, b| calls.id(*a).cmp(calls.id(*b)));
                let bypass =
                    calls.shortest(scip, &starts, |n| sink.contains(&n), |n| gate.contains(&n));
                if let Some((_, path)) = bypass {
                    outcome.findings.push(finding(
                        Code::C0036,
                        format!(
                            "`{}` reaches `{}` without `{}`: {}",
                            guard.from.text(),
                            guard.sink.text(),
                            guard.gate.text(),
                            Self::chain(&path)
                        ),
                        "call the gate on this path, change the guard, or `allow C0036 <sink folder> reason \"…\"`",
                    ));
                } else if let Some((_, path)) =
                    calls.shortest(scip, &starts, |n| sink.contains(&n), |_| false)
                {
                    outcome.witnesses.insert(
                        ClaimIds::guard(&component.folder, guard),
                        ends.witness(&path),
                    );
                }
            }
        }
        outcome
    }

    /// The graph nodes of function ids; a function with no non-test call in or out is
    /// on no path.
    fn nodes(calls: &FnGraph, ids: &[&str]) -> HashSet<FnNode> {
        ids.iter().filter_map(|id| calls.node(id)).collect()
    }

    /// `file:line calls `name`` per call; `(the same function)` for an empty path.
    fn chain(path: &[&crate::scip::ScipRef]) -> String {
        if path.is_empty() {
            return "the same function".to_string();
        }
        path.iter()
            .map(|r| format!("{}:{} calls `{}`", r.from_file, r.line, r.callee_name))
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

/// Guard ends (#686), resolved as flow endpoints are.
struct Endpoints<'a> {
    code: CodeIndex<'a>,
}

impl<'a> Endpoints<'a> {
    fn new(components: &'a [Component], folders: &'a [&'a str], graph: &'a ScipGraph) -> Self {
        Self {
            code: CodeIndex::new(components, folders, graph),
        }
    }

    /// The non-test function ids an endpoint means: the function itself, every method of
    /// a type, or every function of a folder (its sub-components included).
    fn functions(&self, endpoint: &Endpoint) -> Result<Vec<&'a str>, String> {
        let resolved = self.code.resolve(endpoint)?;
        let symbols = &self.code.graph.symbols;
        let ids: Vec<&str> = match (resolved.symbol, resolved.declared) {
            (Some(s), _) if s.callable => vec![s.id.as_str()],
            (Some(s), _) => {
                let Some(ty) = SymbolPath::parse(&s.symbol) else {
                    return Err(format!("`{}` names no function", endpoint.text()));
                };
                self.code
                    .owned(resolved.folder)
                    .into_iter()
                    .filter(|(m, path)| {
                        m.callable
                            && !m.test
                            && path.segments.len() == ty.segments.len() + 1
                            && path.segments.starts_with(&ty.segments)
                    })
                    .map(|(m, _)| m.id.as_str())
                    .collect()
            }
            (None, Some(_)) => {
                return Err(format!(
                    "`{}` is declared `generated`; a guard needs functions in the index",
                    endpoint.text()
                ));
            }
            (None, None) => symbols
                .iter()
                .filter(|m| {
                    m.callable
                        && !m.test
                        && (resolved.folder == "."
                            || m.file == resolved.folder
                            || ComponentHelpers::is_inside(&m.file, resolved.folder))
                })
                .map(|m| m.id.as_str())
                .collect(),
        };
        if ids.is_empty() {
            return Err(format!("`{}` names no function", endpoint.text()));
        }
        Ok(ids)
    }

    fn witness(&self, path: &[&ScipRef]) -> Vec<WitnessHop> {
        self.code.witness(path)
    }
}

impl Judge<'_> {
    /// One `guard` line (#686): violated by a bad end (C0012) or a bypass (C0036);
    /// proven with the shortest path through the gate as witness.
    pub(in crate::check) fn guard_claim(&self, folder: &str, file: &str, guard: &Guard) -> Claim {
        let finding = |code: Code| {
            self.input.raw.iter().find(|d| {
                d.code == code
                    && d.component.as_deref() == Some(folder)
                    && d.line == Some(guard.line)
            })
        };
        let (verdict, detail) = if let Some(f) = finding(Code::C0012) {
            self.judged(f, Verdict::Violated)
        } else if let Some(why) = self.not_run(Stage::Flows) {
            (Verdict::Unchecked { why }, None)
        } else if let Some(f) = finding(Code::C0036) {
            self.judged(f, Verdict::Violated)
        } else {
            (Verdict::Proven, None)
        };
        let id = ClaimIds::guard(folder, guard);
        let witness = match verdict {
            Verdict::Proven => self.input.witnesses.get(&id).cloned().unwrap_or_default(),
            _ => Vec::new(),
        };
        let detail = match (&verdict, &detail, witness.is_empty()) {
            (Verdict::Proven, None, true) => Some(format!(
                "no non-test call path from `{}` reaches `{}`",
                guard.from.text(),
                guard.sink.text()
            )),
            _ => detail,
        };
        Claim {
            id,
            component: folder.to_string(),
            kind: ClaimKind::Guard,
            file: file.to_string(),
            line: Some(guard.line),
            from: guard.from.folder.clone(),
            to: guard.sink.folder.clone(),
            label: format!("guard {}", guard.text()),
            group: None,
            verdict,
            detail,
            witness,
            direct: false,
            tier: None,
        }
    }
}

/// The `connor check --explain C0036` page.
pub(in crate::check) const C0036_PAGE: &str = r#"C0036: a call path bypasses the gate of a `guard`.

`guard <from> -> <sink> via <gate>` in a `.connor.md` claims that every non-test call
path from `from` to `sink` passes through `gate`. Each end is a component folder (every
function in it, sub-components included) or `<folder>.<symbol>` (one function, or every
method of a type). Connor removes the gate functions from the non-test SCIP call graph
and searches from `from`: when it still reaches `sink`, the shortest such chain is the
finding, one `file:line` per call. When it does not, the guard is `proven`, with the
shortest path through the gate as its witness. No code runs; the search reads the cached
index and takes milliseconds.

A gate is a function on the call path: `sink` must be called by the gate or by a
function the gate calls. A check that returns before its caller makes the call (`if
!RepoTrust::is_trusted(root) { return }; spawn()`) is not on the path to `spawn`; name
as gate the function that does both. A call through a trait or a function pointer
reaches the trait method, not an implementation, so a path through one is not seen.

Why it matters: a security or architecture rule ("every process start goes through the
sandbox", "every hook run checks repo trust") was prose. Now each new path that skips
the gate is a finding.

Example:

    a/.connor.md:
      ```connor
      component a
      guard a.handle -> b.spawn via b.sandboxed
      ```

    a/src/lib.rs:
      pub fn handle() { b::sandboxed(); b::run_fast(); }

    b/src/lib.rs:
      pub fn sandboxed() { if allowed() { spawn(); } }
      pub fn run_fast() { spawn(); }

    error[C0036]: guard `a.handle -> b.spawn via b.sandboxed`: `a.handle` reaches `b.spawn` without `b.sandboxed`: a/src/lib.rs:1 calls `run_fast` -> b/src/lib.rs:2 calls `spawn`
      --> a/.connor.md:3

Fix: call the gate on that path, or change the guard. A guard end that names no function
is C0012.

Suppress: you can suppress this finding. The target is the sink's folder:

    allow C0036 b reason "the fast path is only for the trusted CLI, #123"

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage with
findings; `connor check --all` runs every stage.
"#;

#[cfg(test)]
#[path = "guards_test.rs"]
mod tests;
