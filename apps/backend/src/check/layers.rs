//! C0024: layers and tags. The root `.connor.md` orders the layers (`layers app > domain`)
//! and forbids tag pairs (`tag ui never tag infra`); components join with `layer` and
//! `tag`. Child components inherit both from the nearest component above them.

use std::collections::BTreeSet;

use super::components::{Component, ComponentHelpers};
use super::deps::Edge;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::spec::{SPEC_FILE, Spec, TagRule};

pub(super) struct LayerHelpers;

/// The root rules and each component's layer and tags (inherited).
pub(super) struct Layering<'a> {
    pub(super) order: Vec<&'a str>,
    pub(super) tag_rules: &'a [TagRule],
    components: &'a [Component],
}

/// A `layer` or `tag` line a component has, itself or from a component above it.
pub(super) struct Membership<'a> {
    pub(super) name: &'a str,
    /// The component whose `.connor.md` has the line.
    pub(super) folder: &'a str,
    pub(super) line: usize,
}

impl<'a> Layering<'a> {
    pub(super) fn new(components: &'a [Component]) -> Self {
        let root = components
            .iter()
            .find(|c| c.folder == ".")
            .and_then(|c| c.spec.as_ref());
        Self {
            order: root.map_or(Vec::new(), |s| {
                s.layers.iter().map(|l| l.name.as_str()).collect()
            }),
            tag_rules: root.map_or(&[], |s| s.tag_rules.as_slice()),
            components,
        }
    }

    /// Specs of `folder` and the components above it, deepest first.
    fn chain(&self, folder: &str) -> Vec<&'a Spec> {
        self.owned_chain(folder)
            .into_iter()
            .map(|(_, s)| s)
            .collect()
    }

    /// [`Self::chain`] with the folder of each spec.
    fn owned_chain(&self, folder: &str) -> Vec<(&'a str, &'a Spec)> {
        let mut specs: Vec<(&'a str, &'a Spec)> = self
            .components
            .iter()
            .filter(|c| {
                c.folder == folder
                    || c.folder == "."
                    || ComponentHelpers::is_inside(folder, &c.folder)
            })
            .filter_map(|c| c.spec.as_ref().map(|s| (c.folder.as_str(), s)))
            .collect();
        specs.sort_by_key(|(f, _)| std::cmp::Reverse(if *f == "." { 0 } else { f.len() }));
        specs
    }

    /// The `layer` line that gives `folder` its layer, and the layer's position (0 = top).
    pub(super) fn layer_line(&self, folder: &str) -> Option<(Membership<'a>, usize)> {
        let (owner, named) = self
            .owned_chain(folder)
            .into_iter()
            .find_map(|(f, s)| s.layer.as_ref().map(|l| (f, l)))?;
        let at = self.order.iter().position(|l| *l == named.name)?;
        Some((
            Membership {
                name: &named.name,
                folder: owner,
                line: named.line,
            },
            at,
        ))
    }

    /// The `tag` lines of `folder` and the components above it.
    pub(super) fn tag_lines(&self, folder: &str) -> Vec<Membership<'a>> {
        self.owned_chain(folder)
            .into_iter()
            .flat_map(|(f, s)| {
                s.tags.iter().map(move |t| Membership {
                    name: &t.name,
                    folder: f,
                    line: t.line,
                })
            })
            .collect()
    }

    /// The layer of `folder` and its position in `layers` (0 = top).
    fn layer(&self, folder: &str) -> Option<(&'a str, usize)> {
        let name = self
            .chain(folder)
            .into_iter()
            .find_map(|s| s.layer.as_ref())?
            .name
            .as_str();
        self.order
            .iter()
            .position(|l| *l == name)
            .map(|i| (name, i))
    }

    fn tags(&self, folder: &str) -> BTreeSet<&'a str> {
        self.chain(folder)
            .into_iter()
            .flat_map(|s| s.tags.iter().map(|t| t.name.as_str()))
            .collect()
    }
}

impl LayerHelpers {
    /// True when `folder` or a component above it has a `layer` line.
    pub(super) fn has_layer(components: &[Component], folder: &str) -> bool {
        Layering::new(components)
            .chain(folder)
            .iter()
            .any(|s| s.layer.is_some())
    }

    /// C0024 for each real edge that goes up the layers or breaks a tag rule, and for each
    /// `layer` that names no layer of the root `layers`.
    pub(super) fn check(components: &[Component], edges: &[Edge]) -> Vec<Diagnostic> {
        let rules = Layering::new(components);
        let mut out = Self::unknown_layers(components, &rules);
        for edge in edges {
            if let (Some((from_layer, from_at)), Some((to_layer, to_at))) =
                (rules.layer(&edge.from), rules.layer(&edge.to))
                && to_at < from_at
            {
                out.push(Self::finding(
                    edge,
                    format!(
                        "upward dependency: `{}` (layer `{from_layer}`) uses `{}` (layer `{to_layer}`) ({}); the root `layers` puts `{to_layer}` above `{from_layer}`",
                        edge.from, edge.to, edge.via
                    ),
                    format!("remove the dependency, or change the `layer` of `{}` or `{}`", edge.from, edge.to),
                ));
            }
            if rules.tag_rules.is_empty() {
                continue;
            }
            let (from_tags, to_tags) = (rules.tags(&edge.from), rules.tags(&edge.to));
            for rule in rules.tag_rules {
                if from_tags.contains(rule.from.as_str()) && to_tags.contains(rule.to.as_str()) {
                    out.push(Self::finding(
                        edge,
                        format!(
                            "tag rule broken: `{}` (tag `{}`) uses `{}` (tag `{}`) ({}); the root says `tag {} never tag {}`",
                            edge.from, rule.from, edge.to, rule.to, edge.via, rule.from, rule.to
                        ),
                        format!("remove the dependency, or change the tags of `{}` or `{}`", edge.from, edge.to),
                    ));
                }
            }
        }
        out
    }

    fn unknown_layers(components: &[Component], rules: &Layering<'_>) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in components {
            let Some(layer) = component.spec.as_ref().and_then(|s| s.layer.as_ref()) else {
                continue;
            };
            if rules.order.contains(&layer.name.as_str()) {
                continue;
            }
            let known = if rules.order.is_empty() {
                "the root `.connor.md` has no `layers`".to_string()
            } else {
                format!("the root `layers` are {}", rules.order.join(" > "))
            };
            out.push(Diagnostic {
                file: ComponentHelpers::rel_file(&component.folder, SPEC_FILE),
                line: Some(layer.line),
                code: Code::C0024,
                message: format!("unknown layer `{}`: {known}", layer.name),
                help: Some(format!(
                    "add `{}` to the root `layers`, or fix the name",
                    layer.name
                )),
                component: Some(component.folder.clone()),
                target: Some(layer.name.clone()),
                stage: Stage::Dependencies,
            });
        }
        out
    }

    fn finding(edge: &Edge, message: String, help: String) -> Diagnostic {
        Diagnostic {
            file: edge.file.clone(),
            line: edge.line,
            code: Code::C0024,
            message,
            help: Some(help),
            component: Some(edge.from.clone()),
            target: Some(edge.to.clone()),
            stage: Stage::Dependencies,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    fn component(folder: &str, body: &str) -> Component {
        let spec = SpecParser::parse_dsl(&format!("component {folder}\n{body}\n"), folder).unwrap();
        Component {
            folder: folder.to_string(),
            meta: None,
            spec: Some(spec),
        }
    }

    fn edge(from: &str, to: &str) -> Edge {
        Edge {
            from: from.to_string(),
            to: to.to_string(),
            file: format!("{from}/lib.rs"),
            line: Some(2),
            via: "calls `f()`".to_string(),
            to_id: "f".to_string(),
            to_name: "f".to_string(),
            test: false,
        }
    }

    fn messages(out: &[Diagnostic]) -> Vec<&str> {
        out.iter().map(|d| d.message.as_str()).collect()
    }

    #[test]
    fn an_upward_edge_is_c0020_with_its_evidence() {
        let components = [
            component(".", "layers app > domain > infra"),
            component("a", "layer domain"),
            component("b", "layer app"),
            component("c", "layer infra"),
        ];
        let out = LayerHelpers::check(
            &components,
            &[edge("a", "b"), edge("a", "c"), edge("b", "a")],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].code, Code::C0024);
        assert_eq!((out[0].file.as_str(), out[0].line), ("a/lib.rs", Some(2)));
        assert_eq!(out[0].target.as_deref(), Some("b"));
        assert!(
            out[0]
                .message
                .contains("`a` (layer `domain`) uses `b` (layer `app`) (calls `f()`)")
        );
    }

    #[test]
    fn children_inherit_layer_and_tags() {
        let components = [
            component(".", "layers app > infra\ntag ui never tag db"),
            component("web", "layer infra\ntag ui"),
            component("web/view", ""),
            component("store", "layer app\ntag db"),
        ];
        let out = LayerHelpers::check(&components, &[edge("web/view", "store")]);
        let found = messages(&out);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].starts_with("upward dependency: `web/view` (layer `infra`)"));
        assert!(
            found[1].starts_with("tag rule broken: `web/view` (tag `ui`) uses `store` (tag `db`)")
        );
    }

    #[test]
    fn unknown_layer_and_no_rules() {
        let components = [
            component(".", ""),
            component("a", "layer core"),
            component("b", ""),
        ];
        let out = LayerHelpers::check(&components, &[edge("a", "b")]);
        assert_eq!(
            messages(&out),
            ["unknown layer `core`: the root `.connor.md` has no `layers`"]
        );
        assert_eq!(out[0].line, Some(2));
        assert_eq!(out[0].file, "a/.connor.md");
    }
}
