//! Flows from `.connor.md` must be connected paths of real calls (layout vs schematic).

use std::collections::{BTreeMap, BTreeSet};

use super::claims::{WitnessHop, Witnesses};
use super::components::{Component, ComponentHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use super::reach::CallGraph;
use crate::scip::{ScipGraph, ScipRef, ScipSymbol, SymbolPath, TYPE_KINDS, VALUE_KINDS};
use crate::spec::{
    ClaimIds, Endpoint, Flow, FlowStep, FolderRef, Generated, SPEC_FILE, Spec, StepKind,
};

/// How many candidates an ambiguous-name message lists.
const SHOWN_CANDIDATES: usize = 3;

/// An endpoint resolved against the components and the SCIP index.
pub(super) struct Resolved<'a> {
    pub(super) folder: &'a str,
    /// The one symbol the name means; `None` for a component-level endpoint.
    pub(super) symbol: Option<&'a ScipSymbol>,
    /// The `generated` line the name rests on, when the index has no such symbol.
    pub(super) declared: Option<&'a Generated>,
}

/// What a name means in a component.
enum Target<'a> {
    Indexed(&'a ScipSymbol),
    Declared(&'a Generated),
}

/// What the whole SCIP graph gives every flow check, built once.
pub(super) struct CodeIndex<'a> {
    pub(super) graph: &'a ScipGraph,
    folders: &'a [&'a str],
    calls: CallGraph<'a>,
    by_id: BTreeMap<&'a str, &'a ScipSymbol>,
    /// The spec of each component, for its `generated` names.
    specs: BTreeMap<&'a str, &'a Spec>,
    /// The symbols each component owns (no modules, fields or parameters), built once.
    by_owner: std::cell::OnceCell<BTreeMap<&'a str, Vec<&'a ScipSymbol>>>,
}

/// What backs a step that has no finding.
enum Backing<'a> {
    /// The witness path in the code.
    Code(Vec<&'a ScipRef>),
    /// An end is a `generated` name: why the step is not checked.
    Declared(String),
}

/// One flow, checked against the code.
struct FlowCheck<'a, 'c> {
    component: &'a str,
    /// The `never` folders of the flow's component: a step may not name them.
    never: &'a [FolderRef],
    file: String,
    flow: &'a Flow,
    code: &'c CodeIndex<'a>,
}

/// The flow stage's findings, and the witness path of every step the code backs.
pub(super) struct FlowOutcome {
    pub(super) findings: Vec<Diagnostic>,
    pub(super) witnesses: Witnesses,
    /// Ids of the symbols that a step of some flow names (both ends resolve, and neither
    /// is under a `never` of the flow's component): the covered entry points.
    pub(super) named: BTreeSet<String>,
    /// Each `entry` line that names one symbol.
    pub(super) entries: Vec<NamedEntry>,
    /// Flow-step claim ids that rest on a `generated` name, and why they are not checked.
    pub(super) declared: BTreeMap<String, String>,
}

/// An `entry` line, resolved to its symbol.
pub(super) struct NamedEntry {
    pub(super) component: String,
    pub(super) line: usize,
    pub(super) symbol_id: String,
    /// The symbol's short path, `Type::method`.
    pub(super) short: String,
    /// The component that defines the symbol.
    pub(super) owner: String,
}

pub(super) struct FlowHelpers;

impl FlowHelpers {
    /// C0018 for a flow that is not a connected path or a step whose arrow does not fit its
    /// symbols, C0012 for a name that does not mean exactly one symbol, C0011 for a step or
    /// `emits` with no code behind it. A `generated` name stands for a symbol the index
    /// does not have: a step that rests on one is not checked against code, and a
    /// `generated` name the index has is C0012 (the index wins).
    pub(super) fn check(
        components: &[Component],
        folders: &[&str],
        graph: &ScipGraph,
    ) -> FlowOutcome {
        let code = CodeIndex::new(components, folders, graph);
        let mut outcome = FlowOutcome {
            findings: Vec::new(),
            witnesses: Witnesses::new(),
            named: BTreeSet::new(),
            entries: Vec::new(),
            declared: BTreeMap::new(),
        };
        for component in components {
            let Some(spec) = &component.spec else {
                continue;
            };
            let file = ComponentHelpers::rel_file(&component.folder, SPEC_FILE);
            outcome
                .findings
                .extend(code.stale(&component.folder, &file, spec));
            for flow in &spec.flows {
                let check = FlowCheck {
                    component: &component.folder,
                    never: &spec.never,
                    file: file.clone(),
                    flow,
                    code: &code,
                };
                check.run(&mut outcome);
            }
            for entry in &spec.entries {
                match code.resolve(&entry.endpoint).and_then(|r| match (r.symbol, r.declared) {
                    (Some(s), _) => Ok((r.folder, s)),
                    (None, Some(_)) => Err(format!(
                        "`{}` is declared `generated`; an entry point needs a function in the index",
                        entry.endpoint.text()
                    )),
                    (None, None) => Err(format!("`{}` is not a symbol", entry.endpoint.text())),
                }) {
                    Ok((owner, symbol)) => outcome.entries.push(NamedEntry {
                        component: component.folder.clone(),
                        line: entry.line,
                        symbol_id: symbol.id.clone(),
                        short: SymbolPath::parse(&symbol.symbol)
                            .map_or_else(|| symbol.name.clone(), |p| p.short()),
                        owner: owner.to_string(),
                    }),
                    Err(problem) => outcome.findings.push(Diagnostic {
                        file: file.clone(),
                        line: Some(entry.line),
                        code: Code::C0012,
                        message: format!("entry `{}`: {problem}", entry.endpoint.text()),
                        help: Some(
                            "name a component folder and one function defined in it, for example `Type::method`"
                                .to_string(),
                        ),
                        component: Some(component.folder.clone()),
                        target: Some(entry.endpoint.text()),
                        stage: Stage::Flows,
                    }),
                }
            }
        }
        outcome
    }
}

impl<'a> FlowCheck<'a, '_> {
    fn run(&self, outcome: &mut FlowOutcome) {
        outcome.findings.extend(self.shape());
        for (index, step) in self.flow.steps.iter().enumerate() {
            match self.step(step) {
                Ok(Backing::Code(path)) => {
                    let id = ClaimIds::flow_step(self.component, &self.flow.name, index);
                    outcome.witnesses.insert(id, self.witness(&path));
                }
                Ok(Backing::Declared(why)) => {
                    let id = ClaimIds::flow_step(self.component, &self.flow.name, index);
                    outcome.declared.insert(id, why);
                }
                Err(findings) => outcome.findings.extend(findings),
            }
            outcome.named.extend(self.named(step));
        }
        outcome.findings.extend(self.emit_findings());
    }

    fn diagnostic(&self, line: usize, code: Code, message: String, help: &str) -> Diagnostic {
        Diagnostic {
            file: self.file.clone(),
            line: Some(line),
            code,
            message,
            help: Some(help.to_string()),
            component: Some(self.component.to_string()),
            target: Some(self.flow.name.clone()),
            stage: Stage::Flows,
        }
    }

    /// C0018: every step continues the previous one, or starts a `branch` from a point
    /// the flow already reached.
    fn shape(&self) -> Vec<Diagnostic> {
        let name = &self.flow.name;
        if self.flow.steps.is_empty() {
            return vec![self.diagnostic(
                self.flow.line,
                Code::C0018,
                format!("flow `{name}` has no steps"),
                "add a step or remove the flow",
            )];
        }
        let mut out = Vec::new();
        let mut reached: Vec<&Endpoint> = Vec::new();
        let mut previous: Option<&Endpoint> = None;
        for step in &self.flow.steps {
            let label = step.text();
            let problem = match (step.branch, previous) {
                (true, None) => Some("the first step cannot be a `branch`".to_string()),
                (true, Some(_)) if !reached.contains(&&step.from) => Some(format!(
                    "`branch` must start from a point the flow already reached, not `{}`",
                    step.from.text()
                )),
                (false, Some(last)) if *last != step.from => Some(format!(
                    "does not continue from `{}`; start the line with `branch` to leave an earlier point",
                    last.text()
                )),
                _ => None,
            };
            if let Some(problem) = problem {
                out.push(self.diagnostic(
                    step.line,
                    Code::C0018,
                    format!("flow `{name}` step `{label}` {problem}"),
                    "make each step continue from the last one, or use `branch`",
                ));
            }
            reached.push(&step.from);
            reached.push(&step.to);
            previous = Some(&step.to);
        }
        out
    }

    /// The references that back `step` (its witness path), the `generated` name it rests
    /// on, or the findings against it.
    fn step(&self, step: &FlowStep) -> Result<Backing<'a>, Vec<Diagnostic>> {
        let name = &self.flow.name;
        let label = step.text();
        let (from, to) = match (self.resolve(&step.from), self.resolve(&step.to)) {
            (Ok(from), Ok(to)) => (from, to),
            (from, to) => {
                return Err([from.err(), to.err()]
                    .into_iter()
                    .flatten()
                    .map(|problem| {
                        self.diagnostic(
                            step.line,
                            Code::C0012,
                            format!("flow `{name}` step `{label}`: {problem}"),
                            "use a component folder and one symbol defined in it, for example `Type::method`",
                        )
                    })
                    .collect());
            }
        };
        if let Some(problem) = self.forbidden(&from, &to) {
            return Err(vec![self.diagnostic(
                step.line,
                Code::C0012,
                format!("flow `{name}` step `{label}`: {problem}"),
                "a flow may not pass through a folder its component lists under `never`; move the flow or fix the `never` line",
            )]);
        }
        if let Some(problem) = Self::misfit(step, &from, &to) {
            return Err(vec![self.diagnostic(
                step.line,
                Code::C0018,
                format!("flow `{name}` step `{label}`: {problem}"),
                "`->` is a call between functions, `~>` a chain of calls; `=>` is the use of a type or value",
            )]);
        }
        // The index cannot see a call to or from a generated symbol: not C0011.
        let declared = [(&step.from, &from), (&step.to, &to)]
            .into_iter()
            .find_map(|(end, r)| Some(r.declared?.why(end.symbol.as_deref()?)));
        if let Some(why) = declared {
            return Ok(Backing::Declared(why));
        }
        if let Some(path) = self.satisfied(step, &from, &to) {
            return Ok(Backing::Code(path));
        }
        let (message, help) = match step.kind {
            StepKind::Reach => (
                format!(
                    "flow `{name}` step `{label}` has no chain of at most {} calls behind it",
                    step.max_hops()
                ),
                format!(
                    "implement the calls, raise `within` (up to {}), or `allow C0011 {name} reason \"…\"`; calls from test code do not count",
                    FlowStep::MAX_HOPS
                ),
            ),
            StepKind::Call | StepKind::TypeUse => (
                format!("flow `{name}` step `{label}` has no code behind it"),
                format!(
                    "implement the call, write `~>` for a chain of calls, remove the step, or `allow C0011 {name} reason \"…\"`; calls from test code do not count"
                ),
            ),
        };
        Err(vec![self.diagnostic(
            step.line,
            Code::C0011,
            message,
            &help,
        )])
    }

    /// The step's end that is a `never` folder of the flow's component (or inside one).
    fn forbidden(&self, from: &Resolved<'_>, to: &Resolved<'_>) -> Option<String> {
        [from.folder, to.folder].into_iter().find_map(|folder| {
            self.never
                .iter()
                .find(|n| folder == n.folder || ComponentHelpers::is_inside(folder, &n.folder))
                .map(|n| {
                    format!(
                        "`{folder}` is under `never {}` of `{}`",
                        n.folder, self.component
                    )
                })
        })
    }

    /// The symbol ids the step names, when both ends resolve and neither is forbidden.
    fn named(&self, step: &FlowStep) -> Vec<String> {
        let (Ok(from), Ok(to)) = (self.resolve(&step.from), self.resolve(&step.to)) else {
            return Vec::new();
        };
        if self.forbidden(&from, &to).is_some() {
            return Vec::new();
        }
        [from.symbol, to.symbol]
            .into_iter()
            .flatten()
            .map(|s| s.id.clone())
            .collect()
    }

    /// Why the arrow does not fit the symbols it joins.
    fn misfit(step: &FlowStep, from: &Resolved<'_>, to: &Resolved<'_>) -> Option<String> {
        if let Some(symbol) = from.symbol
            && !symbol.callable
        {
            return Some(format!(
                "`{}` is not a function, so it cannot start a step",
                step.from.text()
            ));
        }
        let symbol = to.symbol?;
        match step.kind {
            StepKind::Call | StepKind::Reach if !symbol.callable => Some(format!(
                "`{}` is not a function; `{}` is a call, use `=>` for a type or value",
                step.to.text(),
                step.kind.arrow()
            )),
            StepKind::TypeUse if symbol.callable || !Self::is_data_kind(&symbol.kind) => {
                Some(format!(
                    "`{}` is not a type or value; `=>` is a use, write `->` for a call",
                    step.to.text()
                ))
            }
            _ => None,
        }
    }

    /// `emits` binds to one symbol, and a function of the flow refers to it.
    fn emit_findings(&self) -> Vec<Diagnostic> {
        let name = &self.flow.name;
        let ends: Vec<Resolved<'a>> = self
            .flow
            .steps
            .iter()
            .flat_map(|step| [&step.from, &step.to])
            .filter_map(|endpoint| self.resolve(endpoint).ok())
            .filter(|end| end.declared.is_none())
            .collect();
        let mut out = Vec::new();
        for emit in &self.flow.emits {
            let shown = emit.event.text();
            let resolved = self.resolve(&emit.event);
            if resolved.as_ref().is_ok_and(|r| r.declared.is_some()) {
                // A generated symbol: the index cannot see who refers to it.
                continue;
            }
            let symbol = resolved.and_then(|r| {
                r.symbol
                    .ok_or_else(|| format!("`{shown}` is not a `<folder>.<symbol>`"))
            });
            match symbol {
                Err(problem) => out.push(self.diagnostic(
                    emit.line,
                    Code::C0012,
                    format!("flow `{name}` emits `{shown}`: {problem}"),
                    "name one symbol that the flow produces, as `<folder>.<symbol>`",
                )),
                Ok(symbol) if !ends.is_empty() && !self.refers(&ends, symbol) => out.push(
                    self.diagnostic(
                        emit.line,
                        Code::C0011,
                        format!(
                            "flow `{name}` emits `{shown}`, but no function of the flow refers to it"
                        ),
                        "name a symbol a step of the flow uses, or add the step that produces it",
                    ),
                ),
                Ok(_) => {}
            }
        }
        out
    }

    fn refers(&self, ends: &[Resolved<'_>], symbol: &ScipSymbol) -> bool {
        self.code
            .graph
            .refs
            .iter()
            .filter(|r| !r.from_test && r.to_id == symbol.id)
            .any(|r| ends.iter().any(|end| self.starts_at(end, r)))
    }

    /// The non-test references that join the two ends: one that fits the arrow for `->`
    /// and `=>`, the shortest chain of calls for `~>`.
    fn satisfied(
        &self,
        step: &FlowStep,
        from: &Resolved<'a>,
        to: &Resolved<'_>,
    ) -> Option<Vec<&'a ScipRef>> {
        if step.kind == StepKind::Reach {
            let starts: Vec<&str> = match from.symbol {
                Some(symbol) => vec![symbol.id.as_str()],
                None => self
                    .code
                    .calls
                    .callers()
                    .filter(|id| {
                        self.code.by_id.get(id).is_some_and(|s| {
                            DependencyHelpers::owner(self.code.folders, &s.file)
                                == Some(from.folder)
                        })
                    })
                    .collect(),
            };
            return self
                .code
                .calls
                .shortest(&starts, step.max_hops(), |r| self.ends_at(to, r));
        }
        self.code
            .graph
            .refs
            .iter()
            .filter(|r| !r.from_test)
            .filter(|r| match step.kind {
                StepKind::Call | StepKind::Reach => r.callee_callable,
                StepKind::TypeUse => !r.callee_callable && Self::is_data_kind(&r.callee_kind),
            })
            .find(|r| self.starts_at(from, r) && self.ends_at(to, r))
            .map(|r| vec![r])
    }

    /// The witness path in the words of the claims list.
    fn witness(&self, path: &[&ScipRef]) -> Vec<WitnessHop> {
        self.code.witness(path)
    }

    fn starts_at(&self, end: &Resolved<'_>, r: &ScipRef) -> bool {
        match end.symbol {
            Some(symbol) => r.from_id.as_deref() == Some(symbol.id.as_str()),
            None => DependencyHelpers::owner(self.code.folders, &r.from_file) == Some(end.folder),
        }
    }

    fn ends_at(&self, end: &Resolved<'_>, r: &ScipRef) -> bool {
        match end.symbol {
            Some(symbol) => r.to_id == symbol.id,
            None => DependencyHelpers::owner(self.code.folders, &r.to_file) == Some(end.folder),
        }
    }

    /// A type, a value, or an untyped TypeScript symbol.
    fn is_data_kind(kind: &str) -> bool {
        TYPE_KINDS.contains(&kind)
            || VALUE_KINDS.iter().any(|(k, _)| *k == kind)
            || kind == "UnspecifiedKind"
    }

    fn resolve(&self, endpoint: &Endpoint) -> Result<Resolved<'a>, String> {
        self.code.resolve(endpoint)
    }
}

impl<'a> CodeIndex<'a> {
    pub(super) fn new(
        components: &'a [Component],
        folders: &'a [&'a str],
        graph: &'a ScipGraph,
    ) -> Self {
        Self {
            graph,
            folders,
            calls: CallGraph::new(&graph.refs),
            by_id: graph.symbols.iter().map(|s| (s.id.as_str(), s)).collect(),
            specs: components
                .iter()
                .filter_map(|c| Some((c.folder.as_str(), c.spec.as_ref()?)))
                .collect(),
            by_owner: std::cell::OnceCell::new(),
        }
    }

    /// Witness hops of a call path, with short names and owning folders.
    pub(super) fn witness(&self, path: &[&ScipRef]) -> Vec<WitnessHop> {
        let folder = |file: &str| DependencyHelpers::owner(self.folders, file).map(str::to_string);
        let name = |id: &str| {
            self.by_id
                .get(id)
                .and_then(|s| SymbolPath::parse(&s.symbol))
                .map(|p| p.short())
        };
        path.iter()
            .map(|r| WitnessHop {
                from: r.from_id.clone(),
                from_name: r.from_id.as_deref().and_then(name),
                from_folder: folder(&r.from_file),
                to: r.to_id.clone(),
                to_name: name(&r.to_id).unwrap_or_else(|| r.callee_name.clone()),
                to_folder: folder(&r.to_file),
                file: r.from_file.clone(),
                line: r.line,
            })
            .collect()
    }

    pub(super) fn resolve(&self, endpoint: &Endpoint) -> Result<Resolved<'a>, String> {
        let Some(folder) = self.folders.iter().copied().find(|f| *f == endpoint.folder) else {
            return Err(format!("`{}` is not a component", endpoint.folder));
        };
        let (symbol, declared) = match &endpoint.symbol {
            Some(name) => match self.resolve_symbol(folder, name)? {
                Target::Indexed(symbol) => (Some(symbol), None),
                Target::Declared(generated) => (None, Some(generated)),
            },
            None => (None, None),
        };
        Ok(Resolved {
            folder,
            symbol,
            declared,
        })
    }

    /// The symbols of `folder` (no modules, fields or parameters), with their paths.
    pub(super) fn owned(&self, folder: &str) -> Vec<(&'a ScipSymbol, SymbolPath)> {
        let by_owner = self.by_owner.get_or_init(|| {
            let mut owner_of: BTreeMap<&str, Option<&'a str>> = BTreeMap::new();
            let mut out: BTreeMap<&'a str, Vec<&'a ScipSymbol>> = BTreeMap::new();
            for s in &self.graph.symbols {
                if matches!(
                    s.kind.as_str(),
                    "Module" | "Field" | "Parameter" | "TypeParameter"
                ) {
                    continue;
                }
                let owner = *owner_of
                    .entry(s.file.as_str())
                    .or_insert_with(|| DependencyHelpers::owner(self.folders, &s.file));
                if let Some(owner) = owner {
                    out.entry(owner).or_default().push(s);
                }
            }
            out
        });
        by_owner
            .get(folder)
            .into_iter()
            .flatten()
            .filter_map(|s| SymbolPath::parse(&s.symbol).map(|path| (*s, path)))
            .collect()
    }

    /// C0012 for each `generated` name of `spec` that the index has (outside tests): the
    /// line is stale, and the index wins.
    fn stale(&self, folder: &str, file: &str, spec: &Spec) -> Vec<Diagnostic> {
        if spec.generated.is_empty() {
            return Vec::new();
        }
        let owned = self.owned(folder);
        spec.generated
            .iter()
            .filter(|g| {
                owned
                    .iter()
                    .any(|(s, path)| !s.test && path.is_named_by(&g.name))
            })
            .map(|g| Diagnostic {
                file: file.to_string(),
                line: Some(g.line),
                code: Code::C0012,
                message: format!("`{}` is in the index; remove it from `generated`", g.name),
                help: Some(
                    "`generated` is only for a symbol that the index does not have (made by a build script or a macro)"
                        .to_string(),
                ),
                component: Some(folder.to_string()),
                target: Some(format!("{folder}|generated|{}", g.name)),
                stage: Stage::Flows,
            })
            .collect()
    }

    /// The one non-test symbol `name` means in `folder`: unknown, test-only and ambiguous
    /// names are errors, and so is a method written without its type.
    /// A name the index does not have resolves to the `generated` line of `folder` that
    /// covers it.
    fn resolve_symbol(&self, folder: &'a str, name: &str) -> Result<Target<'a>, String> {
        let owned = self.owned(folder);
        let live: Vec<_> = owned
            .iter()
            .filter(|(s, path)| !s.test && path.is_named_by(name))
            .collect();
        match live.as_slice() {
            [(symbol, _)] => return Ok(Target::Indexed(symbol)),
            [] => {
                if let Some(generated) = self
                    .specs
                    .get(folder)
                    .and_then(|spec| spec.generated_for(name))
                {
                    return Ok(Target::Declared(generated));
                }
            }
            many => {
                let shown: Vec<String> = many
                    .iter()
                    .take(SHOWN_CANDIDATES)
                    .map(|(s, path)| format!("`{}` ({}:{})", path.short(), s.file, s.line))
                    .collect();
                let more = many.len().saturating_sub(SHOWN_CANDIDATES);
                let extra = if more == 0 {
                    String::new()
                } else {
                    format!(" and {more} more")
                };
                return Err(format!(
                    "ambiguous symbol `{name}` in `{folder}`: {}{extra}; qualify it, for example `Type::method`",
                    shown.join(", ")
                ));
            }
        }
        if owned.iter().any(|(s, path)| s.test && path.ends_with(name)) {
            return Err(format!(
                "`{name}` in `{folder}` is only defined in test code"
            ));
        }
        if let Some((_, path)) = owned.iter().find(|(_, path)| path.ends_with(name)) {
            return Err(format!(
                "`{name}` is a method in `{folder}`: write `{}`",
                path.short()
            ));
        }
        Err(format!("unknown symbol `{name}` in `{folder}`"))
    }
}

#[cfg(test)]
#[path = "generated_test.rs"]
mod generated_tests;

#[cfg(test)]
#[path = "flows_test.rs"]
mod tests;
