//! Flows from `.connor.md` must be connected paths of real calls (layout vs schematic).

use super::components::{Component, ComponentHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scip::{ScipGraph, ScipRef, ScipSymbol, SymbolPath, TYPE_KINDS, VALUE_KINDS};
use crate::spec::{Endpoint, Flow, FlowStep, SPEC_FILE, StepKind};

/// How many candidates an ambiguous-name message lists.
const SHOWN_CANDIDATES: usize = 3;

/// An endpoint resolved against the components and the SCIP index.
struct Resolved<'a> {
    folder: &'a str,
    /// The one symbol the name means; `None` for a component-level endpoint.
    symbol: Option<&'a ScipSymbol>,
}

/// One flow, checked against the code.
struct FlowCheck<'a> {
    component: &'a str,
    file: String,
    flow: &'a Flow,
    folders: &'a [&'a str],
    graph: &'a ScipGraph,
}

pub(super) struct FlowHelpers;

impl FlowHelpers {
    /// C0018 for a flow that is not a connected path or a step whose arrow does not fit its
    /// symbols, C0012 for a name that does not mean exactly one symbol, C0011 for a step or
    /// `emits` with no code behind it.
    pub(super) fn check(
        components: &[Component],
        folders: &[&str],
        graph: &ScipGraph,
    ) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in components {
            let Some(spec) = &component.spec else {
                continue;
            };
            let file = ComponentHelpers::rel_file(&component.folder, SPEC_FILE);
            for flow in &spec.flows {
                let check = FlowCheck {
                    component: &component.folder,
                    file: file.clone(),
                    flow,
                    folders,
                    graph,
                };
                out.extend(check.findings());
            }
        }
        out
    }
}

impl<'a> FlowCheck<'a> {
    fn findings(&self) -> Vec<Diagnostic> {
        let mut out = self.shape();
        for step in &self.flow.steps {
            out.extend(self.step_findings(step));
        }
        out.extend(self.emit_findings());
        out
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
            let label = Self::label(step);
            let problem = match (step.branch, previous) {
                (true, None) => Some("the first step cannot be a `branch`".to_string()),
                (true, Some(_)) if !reached.contains(&&step.from) => Some(format!(
                    "`branch` must start from a point the flow already reached, not `{}`",
                    Self::show(&step.from)
                )),
                (false, Some(last)) if *last != step.from => Some(format!(
                    "does not continue from `{}`; start the line with `branch` to leave an earlier point",
                    Self::show(last)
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

    fn step_findings(&self, step: &FlowStep) -> Vec<Diagnostic> {
        let name = &self.flow.name;
        let label = Self::label(step);
        let (from, to) = match (self.resolve(&step.from), self.resolve(&step.to)) {
            (Ok(from), Ok(to)) => (from, to),
            (from, to) => {
                return [from.err(), to.err()]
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
                    .collect();
            }
        };
        if let Some(problem) = Self::misfit(step, &from, &to) {
            return vec![self.diagnostic(
                step.line,
                Code::C0018,
                format!("flow `{name}` step `{label}`: {problem}"),
                "`->` is a call between functions; `=>` is the use of a type or value",
            )];
        }
        if self.satisfied(step, &from, &to) {
            return Vec::new();
        }
        vec![self.diagnostic(
            step.line,
            Code::C0011,
            format!("flow `{name}` step `{label}` has no code behind it"),
            &format!(
                "implement the call, remove the step, or `allow C0011 {name} reason \"…\"`; calls from test code do not count"
            ),
        )]
    }

    /// Why the arrow does not fit the symbols it joins.
    fn misfit(step: &FlowStep, from: &Resolved<'_>, to: &Resolved<'_>) -> Option<String> {
        if let Some(symbol) = from.symbol
            && !symbol.callable
        {
            return Some(format!(
                "`{}` is not a function, so it cannot start a step",
                Self::show(&step.from)
            ));
        }
        let symbol = to.symbol?;
        match step.kind {
            StepKind::Call if !symbol.callable => Some(format!(
                "`{}` is not a function; `->` is a call, use `=>` for a type or value",
                Self::show(&step.to)
            )),
            StepKind::TypeUse if symbol.callable || !Self::is_data_kind(&symbol.kind) => {
                Some(format!(
                    "`{}` is not a type or value; `=>` is a use, write `->` for a call",
                    Self::show(&step.to)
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
            .collect();
        let mut out = Vec::new();
        for emit in &self.flow.emits {
            let shown = Self::show(&emit.event);
            let symbol = self.resolve(&emit.event).and_then(|r| {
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
        self.graph
            .refs
            .iter()
            .filter(|r| !r.from_test && r.to_id == symbol.id)
            .any(|r| ends.iter().any(|end| self.starts_at(end, r)))
    }

    /// A non-test reference that fits the arrow joins the two ends.
    fn satisfied(&self, step: &FlowStep, from: &Resolved<'_>, to: &Resolved<'_>) -> bool {
        self.graph
            .refs
            .iter()
            .filter(|r| !r.from_test)
            .filter(|r| match step.kind {
                StepKind::Call => r.callee_callable,
                StepKind::TypeUse => !r.callee_callable && Self::is_data_kind(&r.callee_kind),
            })
            .any(|r| self.starts_at(from, r) && self.ends_at(to, r))
    }

    fn starts_at(&self, end: &Resolved<'_>, r: &ScipRef) -> bool {
        match end.symbol {
            Some(symbol) => r.from_id.as_deref() == Some(symbol.id.as_str()),
            None => DependencyHelpers::owner(self.folders, &r.from_file) == Some(end.folder),
        }
    }

    fn ends_at(&self, end: &Resolved<'_>, r: &ScipRef) -> bool {
        match end.symbol {
            Some(symbol) => r.to_id == symbol.id,
            None => DependencyHelpers::owner(self.folders, &r.to_file) == Some(end.folder),
        }
    }

    /// A type, a value, or an untyped TypeScript symbol.
    fn is_data_kind(kind: &str) -> bool {
        TYPE_KINDS.contains(&kind)
            || VALUE_KINDS.iter().any(|(k, _)| *k == kind)
            || kind == "UnspecifiedKind"
    }

    fn resolve(&self, endpoint: &Endpoint) -> Result<Resolved<'a>, String> {
        let Some(folder) = self.folders.iter().copied().find(|f| *f == endpoint.folder) else {
            return Err(format!("`{}` is not a component", endpoint.folder));
        };
        let symbol = match &endpoint.symbol {
            Some(name) => Some(self.resolve_symbol(folder, name)?),
            None => None,
        };
        Ok(Resolved { folder, symbol })
    }

    /// The one non-test symbol `name` means in `folder`: unknown, test-only and ambiguous
    /// names are errors, and so is a method written without its type.
    fn resolve_symbol(&self, folder: &'a str, name: &str) -> Result<&'a ScipSymbol, String> {
        let owned: Vec<(&ScipSymbol, SymbolPath)> = self
            .graph
            .symbols
            .iter()
            .filter(|s| {
                !matches!(
                    s.kind.as_str(),
                    "Module" | "Field" | "Parameter" | "TypeParameter"
                ) && DependencyHelpers::owner(self.folders, &s.file) == Some(folder)
            })
            .filter_map(|s| SymbolPath::parse(&s.symbol).map(|path| (s, path)))
            .collect();
        let live: Vec<_> = owned
            .iter()
            .filter(|(s, path)| !s.test && path.is_named_by(name))
            .collect();
        match live.as_slice() {
            [(symbol, _)] => return Ok(symbol),
            [] => {}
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

    fn label(step: &FlowStep) -> String {
        let arrow = match step.kind {
            StepKind::Call => "->",
            StepKind::TypeUse => "=>",
        };
        format!(
            "{} {arrow} {}",
            Self::show(&step.from),
            Self::show(&step.to)
        )
    }

    fn show(endpoint: &Endpoint) -> String {
        match &endpoint.symbol {
            Some(symbol) if endpoint.folder == "." => format!(".{symbol}"),
            Some(symbol) => format!("{}.{symbol}", endpoint.folder),
            None => endpoint.folder.clone(),
        }
    }
}
