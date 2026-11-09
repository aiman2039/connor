//! Mermaid export of the specs: one flowchart of components, one sequence diagram per flow.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::{ClaimIds, Endpoint, Spec, StepKind};

/// Claim id -> verdict label for a claim that is not proven (`open`, `violated`, …).
/// A proven claim has no entry and is drawn plain.
pub type MermaidVerdicts = BTreeMap<String, String>;

pub struct MermaidHelpers;

impl MermaidHelpers {
    /// Markdown with fenced Mermaid blocks, deterministic for the same specs. With
    /// `verdicts`, each claim that is not proven carries its verdict.
    pub fn render(specs: &[Spec], verdicts: Option<&MermaidVerdicts>) -> String {
        let mut specs: Vec<&Spec> = specs.iter().collect();
        specs.sort_by(|a, b| a.component.cmp(&b.component));
        let mut out = String::from("## Components\n\n```mermaid\n");
        out.push_str(&Self::flowchart(&specs, verdicts));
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

    fn edge_label(verdicts: Option<&MermaidVerdicts>, id: &str, name: Option<&str>) -> String {
        let verdict = verdicts.and_then(|v| v.get(id));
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
            let _ = writeln!(
                out,
                "  {} --> {}: {}{}",
                t.from,
                t.to,
                t.event,
                Self::mark(verdicts, &id)
            );
        }
        for state in &machine.terminal {
            let _ = writeln!(out, "  {state} --> [*]");
        }
        out
    }

    fn flowchart(specs: &[&Spec], verdicts: Option<&MermaidVerdicts>) -> String {
        let mut ids: BTreeMap<String, String> = BTreeMap::new();
        let node = |folder: &str, ids: &mut BTreeMap<String, String>| -> String {
            let next = format!("n{}", ids.len());
            ids.entry(folder.to_string()).or_insert(next).clone()
        };
        let mut edges = Vec::new();
        for spec in specs {
            let from = node(&spec.component, &mut ids);
            for used in &spec.uses {
                let id = ClaimIds::uses(&spec.component, &used.folder);
                edges.push(format!(
                    "  {from} -->{} {}",
                    Self::edge_label(verdicts, &id, None),
                    node(&used.folder, &mut ids)
                ));
            }
            for never in &spec.never {
                let id = ClaimIds::never(&spec.component, &never.folder);
                edges.push(format!(
                    "  {from} -.->{} {}",
                    Self::edge_label(verdicts, &id, Some("never")),
                    node(&never.folder, &mut ids)
                ));
            }
        }
        let mut out = String::from("flowchart LR\n");
        let mut nodes: Vec<(&String, &String)> = ids.iter().collect();
        nodes.sort_by_key(|(_, id)| id[1..].parse::<usize>().unwrap_or(usize::MAX));
        for (folder, id) in nodes {
            let _ = writeln!(out, "  {id}[\"{}\"]", Self::escape(folder));
        }
        for edge in edges {
            out.push_str(&edge);
            out.push('\n');
        }
        out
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
            let arrow = match step.kind {
                StepKind::Call => "->>",
                StepKind::TypeUse => "-->>",
            };
            let claim = ClaimIds::flow_step(component, &flow.name, index);
            let _ = writeln!(
                out,
                "  {}{arrow}{}: {}{}",
                id(&step.from.folder),
                id(&step.to.folder),
                Self::message(&step.from, &step.to),
                Self::mark(verdicts, &claim)
            );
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
        assert_eq!(MermaidHelpers::render(&[cli, backend], None), expected);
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
        let text = MermaidHelpers::render(&[spec], Some(&verdicts));
        assert!(text.contains("n0 -->|open| n1"), "{text}");
        assert!(text.contains("n0 -.->|never, violated| n2"), "{text}");
        assert!(text.contains("x → y (excepted)"), "{text}");
        assert!(text.contains("i --> d: go (unchecked)"), "{text}");
    }
}
