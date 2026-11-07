//! Flow steps from `.connor.spec` must have code behind them (layout vs schematic).

use std::collections::BTreeSet;

use super::components::{Component, ComponentHelpers};
use super::deps::{DependencyHelpers, Edge};
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scip::{ScipGraph, ScipRef};
use crate::spec::{Endpoint, SPEC_FILE};

/// An endpoint resolved against the components and the SCIP index.
struct Resolved<'a> {
    folder: &'a str,
    /// SCIP ids of the named symbol; `None` for a component-level endpoint.
    symbols: Option<BTreeSet<&'a str>>,
}

pub(super) struct FlowHelpers;

impl FlowHelpers {
    /// C0011 for steps with no code behind them, C0012 for unknown symbols or folders.
    pub(super) fn check(
        components: &[Component],
        folders: &[&str],
        graph: &ScipGraph,
        edges: &[Edge],
    ) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in components {
            let Some(spec) = &component.spec else {
                continue;
            };
            let file = ComponentHelpers::rel_file(&component.folder, SPEC_FILE);
            for flow in &spec.flows {
                for step in &flow.steps {
                    let label = format!("{} -> {}", Self::show(&step.from), Self::show(&step.to));
                    let base = Diagnostic {
                        file: file.clone(),
                        line: Some(step.line),
                        code: Code::C0012,
                        message: String::new(),
                        help: None,
                        component: Some(component.folder.clone()),
                        target: Some(flow.name.clone()),
                        stage: Stage::Flows,
                    };
                    let from = Self::resolve(&step.from, folders, graph);
                    let to = Self::resolve(&step.to, folders, graph);
                    let (from, to) = match (from, to) {
                        (Ok(from), Ok(to)) => (from, to),
                        (from, to) => {
                            for problem in [from.err(), to.err()].into_iter().flatten() {
                                out.push(Diagnostic {
                                    message: format!(
                                        "flow `{}` step `{label}`: {problem}",
                                        flow.name
                                    ),
                                    help: Some(
                                        "use a component folder and a symbol defined in it"
                                            .to_string(),
                                    ),
                                    ..base.clone()
                                });
                            }
                            continue;
                        }
                    };
                    if !Self::satisfied(&from, &to, folders, graph, edges) {
                        out.push(Diagnostic {
                            code: Code::C0011,
                            message: format!("flow `{}` step `{label}` has no code behind it", flow.name),
                            help: Some(format!(
                                "implement the call, remove the step, or `allow C0011 {} reason \"…\"`",
                                flow.name
                            )),
                            ..base
                        });
                    }
                }
            }
        }
        out
    }

    fn resolve<'a>(
        endpoint: &Endpoint,
        folders: &[&'a str],
        graph: &'a ScipGraph,
    ) -> Result<Resolved<'a>, String> {
        let Some(folder) = folders.iter().copied().find(|f| *f == endpoint.folder) else {
            return Err(format!("`{}` is not a component", endpoint.folder));
        };
        let Some(name) = &endpoint.symbol else {
            return Ok(Resolved {
                folder,
                symbols: None,
            });
        };
        let symbols: BTreeSet<&str> = graph
            .symbols
            .iter()
            .filter(|s| {
                s.name == *name && DependencyHelpers::owner(folders, &s.file) == Some(folder)
            })
            .map(|s| s.id.as_str())
            .collect();
        if symbols.is_empty() {
            return Err(format!("unknown symbol `{name}` in `{folder}`"));
        }
        Ok(Resolved {
            folder,
            symbols: Some(symbols),
        })
    }

    /// A reference from `from` to `to` exists; component-level steps also accept a
    /// manifest dependency.
    fn satisfied(
        from: &Resolved<'_>,
        to: &Resolved<'_>,
        folders: &[&str],
        graph: &ScipGraph,
        edges: &[Edge],
    ) -> bool {
        let from_matches = |r: &ScipRef| match &from.symbols {
            Some(ids) => r.from_id.as_deref().is_some_and(|id| ids.contains(id)),
            None => DependencyHelpers::owner(folders, &r.from_file) == Some(from.folder),
        };
        let to_matches = |r: &ScipRef| match &to.symbols {
            Some(ids) => ids.contains(r.to_id.as_str()),
            None => DependencyHelpers::owner(folders, &r.to_file) == Some(to.folder),
        };
        let by_reference = graph.refs.iter().any(|r| from_matches(r) && to_matches(r));
        let by_manifest = from.symbols.is_none()
            && to.symbols.is_none()
            && edges
                .iter()
                .any(|e| e.from == from.folder && e.to == to.folder);
        by_reference || by_manifest
    }

    fn show(endpoint: &Endpoint) -> String {
        match &endpoint.symbol {
            Some(symbol) if endpoint.folder == "." => format!(".{symbol}"),
            Some(symbol) => format!("{}.{symbol}", endpoint.folder),
            None => endpoint.folder.clone(),
        }
    }
}
