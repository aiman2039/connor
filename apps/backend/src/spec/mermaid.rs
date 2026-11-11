//! Mermaid export of the specs: one flowchart of components, one sequence diagram per flow.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::arrows::{Arrow, ArrowBudget, ArrowKind};
use super::{ClaimIds, Endpoint, Spec, StepKind};

const VIOLATED: &str = "violated";
/// A `violated` arrow (C0003, C0010).
const RED_LINK: &str = "stroke:#d32f2f,stroke-width:2px";
/// An `open` arrow: declared, no code behind it (C0005).
const OPEN_LINK: &str = "stroke-dasharray:4 4";
/// A component with a `violated` claim (for example C0010, C0012, C0016).
const RED_NODE: &str = "stroke:#d32f2f,stroke-width:3px";
/// A component with an `open` claim and no `violated` one (for example C0005, C0011).
const OPEN_NODE: &str = "stroke-dasharray:4 4";

/// Claim id -> verdict label for a claim that is not proven (`open`, `violated`, …).
/// A proven claim has no entry and is drawn plain.
pub type MermaidVerdicts = BTreeMap<String, String>;

pub struct MermaidHelpers;

impl MermaidHelpers {
    /// Markdown with fenced Mermaid blocks, deterministic for the same specs. With
    /// `verdicts`, each claim that is not proven carries its verdict and findings are
    /// marked. Above `max_arrows` arrows (`None`: no limit), child folders collapse into
    /// their parent component; an arrow with a finding is never hidden.
    pub fn render(
        specs: &[Spec],
        verdicts: Option<&MermaidVerdicts>,
        max_arrows: Option<usize>,
    ) -> String {
        let mut specs: Vec<&Spec> = specs.iter().collect();
        specs.sort_by(|a, b| a.component.cmp(&b.component));
        let mut out = String::from("## Components\n\n```mermaid\n");
        out.push_str(&Self::flowchart(&specs, verdicts, max_arrows));
        out.push_str("```\n");
        for spec in &specs {
            for flow in &spec.flows {
                let _ = write!(
                    out,
                    "\n## Flow `{}` ({})\n\n```mermaid\n",
                    flow.name, spec.component
                );
                out.push_str(&Self::sequence(&spec.component, flow, verdicts));
                out.push_str("```\n");
            }
            for machine in &spec.machines {
                let _ = write!(
                    out,
                    "\n## Machine `{}` ({})\n\n```mermaid\n",
                    machine.name, spec.component
                );
                out.push_str(&Self::state_diagram(&spec.component, machine, verdicts));
                out.push_str("```\n");
            }
        }
        out
    }

    /// ` (open)` for a claim with a verdict, empty for a proven one.
    fn mark(verdicts: Option<&MermaidVerdicts>, id: &str) -> String {
        verdicts
            .and_then(|v| v.get(id))
            .map_or(String::new(), |verdict| format!(" ({verdict})"))
    }

    fn label(name: Option<&str>, verdict: Option<&str>) -> String {
        match (name, verdict) {
            (Some(name), Some(verdict)) => format!("|{name}, {verdict}|"),
            (Some(name), None) => format!("|{name}|"),
            (None, Some(verdict)) => format!("|{verdict}|"),
            (None, None) => String::new(),
        }
    }

    fn state_diagram(
        component: &str,
        machine: &super::Machine,
        verdicts: Option<&MermaidVerdicts>,
    ) -> String {
        let mut out = String::from("stateDiagram-v2\n");
        let _ = writeln!(out, "  [*] --> {}", machine.initial);
        for t in &machine.transitions {
            let id = ClaimIds::transition(component, &machine.name, t);
            // `event [guard] / updates`, as written in the spec.
            let _ = writeln!(
                out,
                "  {} --> {}: {}{}{}",
                t.from,
                t.to,
                t.event,
                t.effects(),
                Self::mark(verdicts, &id)
            );
        }
        for state in &machine.terminal {
            let _ = writeln!(out, "  {state} --> [*]");
        }
        out
    }

    fn flowchart(
        specs: &[&Spec],
        verdicts: Option<&MermaidVerdicts>,
        max_arrows: Option<usize>,
    ) -> String {
        let mut folders: Vec<String> = Vec::new();
        let mut add = |folder: &str| {
            if !folders.iter().any(|f| f == folder) {
                folders.push(folder.to_string());
            }
        };
        let verdict = |id: &str| verdicts.and_then(|v| v.get(id)).cloned();
        let mut arrows = Vec::new();
        let mut marked = BTreeSet::new();
        let mut open = BTreeSet::new();
        for spec in specs {
            add(&spec.component);
            for used in &spec.uses {
                add(&used.folder);
                arrows.push(Arrow {
                    from: spec.component.clone(),
                    to: used.folder.clone(),
                    kind: ArrowKind::Uses,
                    verdict: verdict(&ClaimIds::uses(&spec.component, &used.folder)),
                });
            }
            for never in &spec.never {
                add(&never.folder);
                arrows.push(Arrow {
                    from: spec.component.clone(),
                    to: never.folder.clone(),
                    kind: ArrowKind::Never,
                    verdict: verdict(&ClaimIds::never(&spec.component, &never.folder)),
                });
            }
            let claims: Vec<Option<String>> =
                Self::claim_ids(spec).iter().map(|id| verdict(id)).collect();
            if claims.iter().any(|v| v.as_deref() == Some(VIOLATED)) {
                marked.insert(spec.component.clone());
            } else if claims.iter().any(|v| v.as_deref() == Some("open")) {
                open.insert(spec.component.clone());
            }
        }
        let collapsed =
            ArrowBudget::apply(&folders, &arrows, &marked, max_arrows.unwrap_or(usize::MAX));
        let mut ids: BTreeMap<&str, String> = BTreeMap::new();
        let mut out = String::from("flowchart LR\n");
        for folder in &folders {
            let shown = collapsed.shown.get(folder).unwrap_or(folder);
            if ids.contains_key(shown.as_str()) {
                continue;
            }
            let id = format!("n{}", ids.len());
            let mut label = match collapsed.inside.get(shown) {
                Some(n) => format!("{shown} (+{n} inside)"),
                None => shown.clone(),
            };
            if let Some(spec) = specs.iter().find(|s| &s.component == shown) {
                label.push_str(&Self::layering(spec));
                label.push_str(&Self::exposing(spec, verdicts));
                label.push_str(&Self::statements(spec, verdicts));
            }
            let _ = writeln!(out, "  {id}[\"{}\"]", Self::escape(&label));
            ids.insert(shown, id);
        }
        let (mut red, mut dashed) = (Vec::new(), Vec::new());
        for (index, arrow) in collapsed.arrows.iter().enumerate() {
            let (line, name) = match arrow.kind {
                ArrowKind::Uses => ("-->", None),
                ArrowKind::Never => ("-.->", Some("never")),
            };
            let count = (arrow.count > 1).then(|| format!("×{}", arrow.count));
            let name = match (name, count) {
                (Some(name), Some(count)) => Some(format!("{name} {count}")),
                (name, count) => name.map(str::to_string).or(count),
            };
            let _ = writeln!(
                out,
                "  {} {line}{} {}",
                ids[arrow.from.as_str()],
                Self::label(name.as_deref(), arrow.verdict.as_deref()),
                ids[arrow.to.as_str()]
            );
            match arrow.verdict.as_deref() {
                Some(VIOLATED) => red.push(index.to_string()),
                Some("open") => dashed.push(index.to_string()),
                _ => {}
            }
        }
        if !red.is_empty() {
            let _ = writeln!(out, "  linkStyle {} {RED_LINK}", red.join(","));
        }
        if !dashed.is_empty() {
            let _ = writeln!(out, "  linkStyle {} {OPEN_LINK}", dashed.join(","));
        }
        if !marked.is_empty() {
            let marked: Vec<&str> = marked.iter().map(|f| ids[f.as_str()].as_str()).collect();
            let _ = writeln!(out, "  classDef finding {RED_NODE}");
            let _ = writeln!(out, "  class {} finding", marked.join(","));
        }
        // A component folded into a parent drops its own `open` mark.
        let open: BTreeSet<&str> = open
            .iter()
            .filter_map(|f| ids.get(f.as_str()).map(String::as_str))
            .collect();
        if !open.is_empty() {
            let open: Vec<&str> = open.into_iter().collect();
            let _ = writeln!(out, "  classDef open {OPEN_NODE}");
            let _ = writeln!(out, "  class {} open", open.join(","));
        }
        if !collapsed.inside.is_empty() {
            let folded: usize = collapsed.inside.values().sum();
            let _ = writeln!(
                out,
                "  %% arrow budget {}: {folded} folder(s) drawn inside a parent; {} arrow(s) inside one parent not drawn",
                max_arrows.unwrap_or_default(),
                collapsed.hidden
            );
        }
        out
    }

    /// Every claim id of a spec, for the node mark.
    fn claim_ids(spec: &Spec) -> Vec<String> {
        let c = &spec.component;
        let mut ids: Vec<String> = spec
            .uses
            .iter()
            .map(|u| ClaimIds::uses(c, &u.folder))
            .collect();
        ids.extend(spec.never.iter().map(|n| ClaimIds::never(c, &n.folder)));
        ids.extend(
            ClaimIds::expose_lines(&spec.expose)
                .into_iter()
                .map(|line| ClaimIds::expose(c, line)),
        );
        for flow in &spec.flows {
            ids.extend((0..flow.steps.len()).map(|i| ClaimIds::flow_step(c, &flow.name, i)));
        }
        for machine in &spec.machines {
            ids.extend(
                machine
                    .transitions
                    .iter()
                    .map(|t| ClaimIds::transition(c, &machine.name, t)),
            );
        }
        ids.extend(spec.holds.iter().map(|h| ClaimIds::statement(c, &h.text)));
        ids
    }

    /// ` · holds 2/3 · unverified 1`: the `holds` statements (proven of all, with
    /// verdicts) and the `unverified` ones, the note under the component.
    fn statements(spec: &Spec, verdicts: Option<&MermaidVerdicts>) -> String {
        let mut text = String::new();
        if !spec.holds.is_empty() {
            let total = spec.holds.len();
            match verdicts {
                Some(verdicts) => {
                    let proven = spec
                        .holds
                        .iter()
                        .filter(|h| {
                            !verdicts.contains_key(&ClaimIds::statement(&spec.component, &h.text))
                        })
                        .count();
                    text.push_str(&format!(" · holds {proven}/{total}"));
                }
                None => text.push_str(&format!(" · holds {total}")),
            }
        }
        if !spec.unverified.is_empty() {
            text.push_str(&format!(" · unverified {}", spec.unverified.len()));
        }
        text
    }

    fn sequence(component: &str, flow: &super::Flow, verdicts: Option<&MermaidVerdicts>) -> String {
        let mut participants: Vec<&str> = Vec::new();
        for step in &flow.steps {
            for ep in [&step.from, &step.to] {
                if !participants.contains(&ep.folder.as_str()) {
                    participants.push(&ep.folder);
                }
            }
        }
        let id = |folder: &str| {
            format!(
                "p{}",
                participants.iter().position(|p| *p == folder).unwrap_or(0)
            )
        };
        let mut out = String::from("sequenceDiagram\n");
        for (index, folder) in participants.iter().enumerate() {
            let _ = writeln!(out, "  participant p{index} as {}", Self::escape(folder));
        }
        for (index, step) in flow.steps.iter().enumerate() {
            let claim = ClaimIds::flow_step(component, &flow.name, index);
            let verdict = verdicts.and_then(|v| v.get(&claim)).map(String::as_str);
            // An open step (C0011) ends in a cross: the wire is not connected.
            let arrow = match (step.kind, verdict == Some("open")) {
                (StepKind::Call, false) => "->>",
                (StepKind::TypeUse, false) => "-->>",
                // A chain of calls: the open (async) arrow.
                (StepKind::Reach, false) => "-)",
                (StepKind::Call | StepKind::Reach, true) => "-x",
                (StepKind::TypeUse, true) => "--x",
            };
            // A violated step (C0012, C0018) sits in a red box.
            let violated = verdict == Some(VIOLATED);
            if violated {
                out.push_str("  rect rgb(255, 205, 210)\n");
            }
            let _ = writeln!(
                out,
                "  {}{}{arrow}{}: {}{}",
                if violated { "  " } else { "" },
                id(&step.from.folder),
                id(&step.to.folder),
                Self::message(&step.from, &step.to),
                Self::mark(verdicts, &claim)
            );
            if violated {
                out.push_str("  end\n");
            }
        }
        if let Some(last) = flow.steps.last() {
            for emit in &flow.emits {
                let event = emit.event.symbol.as_deref().unwrap_or(&emit.event.folder);
                let _ = writeln!(out, "  Note over {}: emits {event}", id(&last.to.folder));
            }
        }
        out
    }

    fn message(from: &Endpoint, to: &Endpoint) -> String {
        match (&from.symbol, &to.symbol) {
            (Some(f), Some(t)) => format!("{f} → {t}"),
            (None, Some(t)) => t.clone(),
            (Some(f), None) => format!("{f} →"),
            (None, None) => "uses".to_string(),
        }
    }

    /// ` · layer domain · tag ui, web` for a component with a layer or tags.
    fn layering(spec: &Spec) -> String {
        let mut text = String::new();
        if let Some(layer) = &spec.layer {
            text.push_str(&format!(" · layer {}", layer.name));
        }
        if !spec.tags.is_empty() {
            let tags: Vec<&str> = spec.tags.iter().map(|t| t.name.as_str()).collect();
            text.push_str(&format!(" · tag {}", tags.join(", ")));
        }
        text
    }

    /// ` · expose 3 names` for a component with `expose`, with the worst verdict of its
    /// `expose` lines when one is not proven: ` · expose 3 names (violated)`.
    fn exposing(spec: &Spec, verdicts: Option<&MermaidVerdicts>) -> String {
        if spec.expose.is_empty() {
            return String::new();
        }
        let marks: Vec<&String> = ClaimIds::expose_lines(&spec.expose)
            .into_iter()
            .filter_map(|line| verdicts?.get(&ClaimIds::expose(&spec.component, line)))
            .collect();
        let mark = marks
            .iter()
            .find(|v| v.as_str() == VIOLATED)
            .or(marks.first())
            .map_or(String::new(), |v| format!(" ({v})"));
        let n = spec.expose.len();
        format!(" · expose {n} name{}{mark}", if n == 1 { "" } else { "s" })
    }

    /// Mermaid labels: quotes and angle brackets would break the syntax.
    fn escape(text: &str) -> String {
        text.replace('"', "#quot;")
            .replace('<', "#lt;")
            .replace('>', "#gt;")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{ClaimIds, SpecParser};

    const ARROW_BUDGET: usize = 20;

    #[test]
    fn labels_count_holds_and_unverified() {
        let a = SpecParser::parse_dsl(
            "component a\nholds \"x\"\n  by a.t::x\nholds \"y\"\n  by a.t::y\nunverified \"z\" reason \"r\"\n",
            "a",
        )
        .unwrap();
        let plain = MermaidHelpers::render(std::slice::from_ref(&a), None, None);
        assert!(plain.contains("a · holds 2 · unverified 1"), "{plain}");
        let mut verdicts = MermaidVerdicts::new();
        verdicts.insert(ClaimIds::statement("a", "y"), "violated".to_string());
        let checked = MermaidHelpers::render(&[a], Some(&verdicts), None);
        assert!(
            checked.contains("a · holds 1/2 · unverified 1"),
            "{checked}"
        );
        assert!(checked.contains("class n0 finding"), "{checked}");
    }

    #[test]
    fn labels_show_layer_and_tags() {
        let a =
            SpecParser::parse_dsl("component a\nlayer domain\ntag ui, web\nuses b\n", "a").unwrap();
        let out = MermaidHelpers::render(&[a], None, None);
        assert!(
            out.contains("n0[\"a · layer domain · tag ui, web\"]"),
            "{out}"
        );
        assert!(out.contains("n1[\"b\"]"), "{out}");
    }

    #[test]
    fn renders_flowchart_and_sequences() {
        let cli = SpecParser::parse_dsl(
            "component apps/cli\nuses apps/backend\nnever apps/frontend\nflow check\n  apps/cli.execute -> apps/backend.run\n  branch apps/backend -> apps/backend/src/scip\n  branch apps/backend.run => apps/backend/src/scip.ScipGraph\n  emits apps/backend.CheckReport\n",
            "apps/cli",
        )
        .unwrap();
        let backend = SpecParser::parse_dsl(
            "component apps/backend\nuses apps/backend/src/scip\n",
            "apps/backend",
        )
        .unwrap();
        let expected = "\
## Components

```mermaid
flowchart LR
  n0[\"apps/backend\"]
  n1[\"apps/backend/src/scip\"]
  n2[\"apps/cli\"]
  n3[\"apps/frontend\"]
  n0 --> n1
  n2 --> n0
  n2 -.->|never| n3
```

## Flow `check` (apps/cli)

```mermaid
sequenceDiagram
  participant p0 as apps/cli
  participant p1 as apps/backend
  participant p2 as apps/backend/src/scip
  p0->>p1: execute → run
  p1->>p2: uses
  p1-->>p2: run → ScipGraph
  Note over p2: emits CheckReport
```
";
        assert_eq!(
            MermaidHelpers::render(&[cli, backend], None, Some(20)),
            expected
        );
    }

    #[test]
    fn verdicts_label_claims_that_are_not_proven() {
        let spec = SpecParser::parse_dsl(
            "component a\nuses b\nnever c\nflow f\n  a.x -> b.y\nmachine m\n  enum a.P\n  table a.T\n  initial i\n  terminal d\n  i -> d on go\n",
            "a",
        )
        .unwrap();
        let mut verdicts = MermaidVerdicts::new();
        verdicts.insert(ClaimIds::uses("a", "b"), "open".to_string());
        verdicts.insert(ClaimIds::never("a", "c"), "violated".to_string());
        verdicts.insert(ClaimIds::flow_step("a", "f", 0), "excepted".to_string());
        verdicts.insert(
            ClaimIds::transition("a", "m", &spec.machines[0].transitions[0]),
            "unchecked".to_string(),
        );
        let text = MermaidHelpers::render(&[spec], Some(&verdicts), Some(20));
        assert!(text.contains("n0 -->|open| n1"), "{text}");
        assert!(text.contains("n0 -.->|never, violated| n2"), "{text}");
        assert!(text.contains("x → y (excepted)"), "{text}");
        assert!(text.contains("i --> d: go (unchecked)"), "{text}");
        // The `never` arrow (C0010) is red, the open `uses` arrow is dashed, and the
        // component with a violated claim is marked.
        assert!(text.contains(&format!("linkStyle 1 {RED_LINK}")), "{text}");
        assert!(text.contains(&format!("linkStyle 0 {OPEN_LINK}")), "{text}");
        assert!(text.contains("class n0 finding"), "{text}");
    }

    #[test]
    fn machine_transitions_show_their_guard_and_updates() {
        let spec = SpecParser::parse_dsl(
            "component a\nmachine m\n  enum a.P\n  table a.T\n  var n 0..3\n  initial i\n  terminal d\n  i -> i on retry [n < 3] / n += 1\n  i -> d on stop [n >= 1 and n != 2]\n  i -> d on reset / n = 0, n += 1\n",
            "a",
        )
        .unwrap();
        let mut verdicts = MermaidVerdicts::new();
        verdicts.insert(
            ClaimIds::transition("a", "m", &spec.machines[0].transitions[0]),
            "unchecked".to_string(),
        );
        let text = MermaidHelpers::render(&[spec], Some(&verdicts), None);
        assert!(
            text.contains("  i --> i: retry [n < 3] / n += 1 (unchecked)\n"),
            "{text}"
        );
        assert!(
            text.contains("  i --> d: stop [n >= 1 and n != 2]\n"),
            "{text}"
        );
        assert!(
            text.contains("  i --> d: reset / n = 0, n += 1\n"),
            "{text}"
        );
    }

    #[test]
    fn a_component_with_only_open_claims_is_dashed() {
        let a = SpecParser::parse_dsl("component a\nuses b\nflow f\n  a.x -> b.y\n", "a").unwrap();
        let b = SpecParser::parse_dsl("component b\nnever c\n", "b").unwrap();
        let plain = MermaidHelpers::render(&[a.clone(), b.clone()], None, None);
        assert!(!plain.contains("classDef"), "{plain}");
        let mut verdicts = MermaidVerdicts::new();
        verdicts.insert(ClaimIds::flow_step("a", "f", 0), "open".to_string());
        verdicts.insert(ClaimIds::never("b", "c"), "violated".to_string());
        let text = MermaidHelpers::render(&[a, b], Some(&verdicts), None);
        assert!(
            text.contains(&format!("classDef open {OPEN_NODE}\n  class n0 open\n")),
            "{text}"
        );
        assert!(text.contains("class n1 finding"), "{text}");
    }

    #[test]
    fn an_expose_list_shows_its_verdict_and_marks_the_component() {
        let spec =
            SpecParser::parse_dsl("component a\nexpose run, Config\nexpose Store\n", "a").unwrap();
        let plain = MermaidHelpers::render(std::slice::from_ref(&spec), None, None);
        assert!(plain.contains("n0[\"a · expose 3 names\"]"), "{plain}");
        let mut verdicts = MermaidVerdicts::new();
        verdicts.insert(
            ClaimIds::expose("a", &spec.expose[2..]),
            "violated".to_string(),
        );
        let text = MermaidHelpers::render(&[spec], Some(&verdicts), None);
        assert!(
            text.contains("n0[\"a · expose 3 names (violated)\"]"),
            "{text}"
        );
        assert!(text.contains("class n0 finding"), "{text}");
    }

    #[test]
    fn open_steps_end_in_a_cross_and_violated_steps_sit_in_a_red_box() {
        let spec = SpecParser::parse_dsl(
            "component a\nuses b\nflow f\n  a.x -> b.y\n  b.y => b.Z\n  branch a.x -> b.w\n",
            "a",
        )
        .unwrap();
        let mut verdicts = MermaidVerdicts::new();
        verdicts.insert(ClaimIds::flow_step("a", "f", 0), "open".to_string());
        verdicts.insert(ClaimIds::flow_step("a", "f", 1), "open".to_string());
        verdicts.insert(ClaimIds::flow_step("a", "f", 2), "violated".to_string());
        let text = MermaidHelpers::render(&[spec], Some(&verdicts), Some(20));
        assert!(text.contains("  p0-xp1: x → y (open)\n"), "{text}");
        assert!(text.contains("  p1--xp1: y → Z (open)\n"), "{text}");
        assert!(
            text.contains("  rect rgb(255, 205, 210)\n    p0->>p1: x → w (violated)\n  end\n"),
            "{text}"
        );
        // A violated flow step (C0012, C0018) marks its component in the flowchart.
        assert!(text.contains("class n0 finding"), "{text}");
    }

    #[test]
    fn above_the_arrow_budget_children_collapse_but_findings_stay() {
        let mut dsl = String::from("component app\n");
        for i in 0..ARROW_BUDGET {
            dsl.push_str(&format!("uses app/c{i}\n"));
        }
        let mut specs = vec![SpecParser::parse_dsl(&dsl, "app").unwrap()];
        for i in 0..ARROW_BUDGET {
            let child = format!("component app/c{i}\nuses lib\nnever web\n");
            specs.push(SpecParser::parse_dsl(&child, &format!("app/c{i}")).unwrap());
        }
        let mut verdicts = MermaidVerdicts::new();
        verdicts.insert(ClaimIds::never("app/c3", "web"), "violated".to_string());
        let text = MermaidHelpers::render(&specs, Some(&verdicts), Some(ARROW_BUDGET));
        let all = MermaidHelpers::render(&specs, Some(&verdicts), None);
        assert!(!all.contains("inside"), "{all}");
        let flowchart = text.split("```").nth(1).unwrap();
        let arrows = flowchart.lines().filter(|l| l.contains("--")).count();
        assert!(arrows <= ARROW_BUDGET, "{flowchart}");
        // The violated arrow keeps its real ends and its red style.
        assert!(flowchart.contains("[\"app/c3\"]"), "{flowchart}");
        assert!(flowchart.contains("-.->|never, violated|"), "{flowchart}");
        assert!(flowchart.contains("[\"app (+19 inside)\"]"), "{flowchart}");
        assert!(flowchart.contains("-->|×19|"), "{flowchart}");
        assert!(flowchart.contains("%% arrow budget 20"), "{flowchart}");
    }
}
