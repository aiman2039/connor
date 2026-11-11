//! `machine` blocks: the spec against the code, both ways (C0016), and an exhaustive search
//! of the declared machine for dead ends, unreachable states and broken invariants (C0017).
//! A block with `compose` is model-checked in [`super::compose`] (C0017 too).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use super::components::{Component, ComponentHelpers};
use super::compose::{ComposeCheck, ComposeHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scip::ScipGraph;
use crate::spec::{Endpoint, Machine, SPEC_FILE};

/// One problem with a machine, at a spec line.
#[derive(Debug, PartialEq, Eq)]
struct Problem {
    line: usize,
    message: String,
}

/// The machine as the code declares it (names in snake_case).
#[derive(Debug, Default)]
struct CodeMachine {
    states: BTreeSet<String>,
    /// `(from, event, to)`.
    table: BTreeSet<(String, String, String)>,
}

/// The inputs of [`MachineHelpers::check`].
pub(super) struct MachineCheck<'a> {
    pub(super) workspace_root: &'a Path,
    pub(super) components: &'a [Component],
    pub(super) folders: &'a [&'a str],
    pub(super) graph: &'a ScipGraph,
}

pub(super) struct MachineHelpers;

impl MachineHelpers {
    /// C0016 for a machine that differs from its code, C0017 for a search finding.
    pub(super) fn check(input: &MachineCheck<'_>) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in input.components {
            let Some(spec) = &component.spec else {
                continue;
            };
            let file = ComponentHelpers::rel_file(&component.folder, SPEC_FILE);
            for machine in &spec.machines {
                let base = Diagnostic {
                    file: file.clone(),
                    line: Some(machine.line),
                    code: Code::C0016,
                    message: String::new(),
                    help: None,
                    component: Some(component.folder.clone()),
                    target: Some(machine.name.clone()),
                    stage: Stage::Flows,
                };
                let drift = match Self::code_machine(input, machine) {
                    Ok(code) => Self::compare(machine, &code),
                    Err(message) => vec![Problem {
                        line: machine.line,
                        message,
                    }],
                };
                out.extend(drift.into_iter().map(|p| Diagnostic {
                    line: Some(p.line),
                    message: format!("machine `{}`: {}", machine.name, p.message),
                    help: Some("change the `machine` block or the code so they match".to_string()),
                    ..base.clone()
                }));
                out.extend(Self::search(machine).into_iter().map(|p| Diagnostic {
                    line: Some(p.line),
                    code: Code::C0017,
                    message: format!("machine `{}`: {}", machine.name, p.message),
                    help: Some("change the transitions or invariants of the machine".to_string()),
                    ..base.clone()
                }));
            }
            for composition in &spec.compositions {
                let check = ComposeCheck {
                    components: input.components,
                    folder: &component.folder,
                    composition,
                };
                out.extend(ComposeHelpers::check(&check).into_iter().map(|p| {
                    Diagnostic {
                        file: file.clone(),
                        line: Some(p.line),
                        code: Code::C0017,
                        message: format!("machine `{}`: {}", composition.name, p.message),
                        help: Some(
                            "change the composed machines or the `always` / `eventually` property"
                                .to_string(),
                        ),
                        component: Some(component.folder.clone()),
                        target: Some(composition.name.clone()),
                        stage: Stage::Flows,
                    }
                }));
            }
        }
        out
    }

    /// Reads the machine's enum variants and table entries from the code.
    fn code_machine(input: &MachineCheck<'_>, machine: &Machine) -> Result<CodeMachine, String> {
        let (enum_name, enum_text) = Self::symbol_text(input, &machine.states_enum, "enum")?;
        let (table_name, table_text) = Self::symbol_text(input, &machine.table, "table")?;
        let states = Self::enum_variants(&enum_text, enum_name)
            .ok_or_else(|| format!("cannot read the variants of enum `{enum_name}`"))?;
        let table = Self::table_entries(&table_text, table_name)
            .ok_or_else(|| format!("cannot read the entries of table `{table_name}`"))?;
        Ok(CodeMachine {
            states: states.iter().map(|s| Self::snake(s)).collect(),
            table: table
                .iter()
                .map(|(from, event, to)| (Self::snake(from), Self::snake(event), Self::snake(to)))
                .collect(),
        })
    }

    /// The source text of the file that defines `endpoint`'s symbol.
    fn symbol_text<'a>(
        input: &MachineCheck<'_>,
        endpoint: &'a Endpoint,
        role: &str,
    ) -> Result<(&'a str, String), String> {
        let name = endpoint.symbol.as_deref().unwrap_or_default();
        let symbol = input
            .graph
            .symbols
            .iter()
            .find(|s| {
                s.name == name
                    && DependencyHelpers::owner(input.folders, &s.file)
                        == Some(endpoint.folder.as_str())
            })
            .ok_or_else(|| format!("unknown {role} `{name}` in `{}`", endpoint.folder))?;
        let text = std::fs::read_to_string(input.workspace_root.join(&symbol.file))
            .map_err(|err| format!("cannot read `{}`: {err}", symbol.file))?;
        Ok((name, text))
    }

    /// Spec and code must name the same states and the same transitions.
    fn compare(machine: &Machine, code: &CodeMachine) -> Vec<Problem> {
        let mut problems = Vec::new();
        let states = machine.states();
        for state in states.iter().filter(|s| !code.states.contains(**s)) {
            problems.push(Problem {
                line: machine.line,
                message: format!("state `{state}` is not a variant of the code enum"),
            });
        }
        for state in code.states.iter().filter(|s| !states.contains(s.as_str())) {
            problems.push(Problem {
                line: machine.line,
                message: format!("code enum variant `{state}` is not a state of the machine"),
            });
        }
        let mut spec_table = BTreeSet::new();
        for t in &machine.transitions {
            spec_table.insert((t.from.clone(), t.event.clone(), t.to.clone()));
            if !code
                .table
                .contains(&(t.from.clone(), t.event.clone(), t.to.clone()))
            {
                problems.push(Problem {
                    line: t.line,
                    message: format!(
                        "transition `{} -> {} on {}` is not in the code table",
                        t.from, t.to, t.event
                    ),
                });
            }
        }
        for (from, event, to) in code.table.difference(&spec_table) {
            problems.push(Problem {
                line: machine.line,
                message: format!("code table entry `{from} -> {to} on {event}` is not in the spec"),
            });
        }
        problems
    }

    /// Exhaustive search of the declared machine.
    fn search(machine: &Machine) -> Vec<Problem> {
        let mut problems = Vec::new();
        let edges = Self::edges(machine, None);
        let states = machine.states();
        let terminal: BTreeSet<&str> = machine.terminal.iter().map(String::as_str).collect();
        let reachable = Self::reachable(&edges, &[machine.initial.as_str()]);
        for state in states.iter().filter(|s| !reachable.contains(**s)) {
            problems.push(Problem {
                line: machine.line,
                message: format!(
                    "state `{state}` is unreachable from initial state `{}`",
                    machine.initial
                ),
            });
        }
        let reversed = Self::reversed(&edges);
        let terminals: Vec<&str> = terminal.iter().copied().collect();
        let ends_somewhere = Self::reachable(&reversed, &terminals);
        for state in states.iter().filter(|s| reachable.contains(**s)) {
            if !terminal.contains(state) && !ends_somewhere.contains(*state) {
                problems.push(Problem {
                    line: machine.line,
                    message: format!("dead end: state `{state}` cannot reach a terminal state"),
                });
            }
        }
        for t in machine
            .transitions
            .iter()
            .filter(|t| terminal.contains(t.from.as_str()))
        {
            problems.push(Problem {
                line: t.line,
                message: format!(
                    "terminal state `{}` has a transition out on `{}`",
                    t.from, t.event
                ),
            });
        }
        for invariant in &machine.invariants {
            let blocked = invariant.via.as_deref();
            let graph = Self::edges(machine, blocked);
            if let Some(path) = Self::path(&graph, &invariant.from, &invariant.to) {
                let message = match blocked {
                    Some(via) => format!(
                        "invariant broken: `{}` reaches `{}` without `{via}`: {}",
                        invariant.from,
                        invariant.to,
                        path.join(" -> ")
                    ),
                    None => format!(
                        "invariant broken: `{}` reaches `{}`: {}",
                        invariant.from,
                        invariant.to,
                        path.join(" -> ")
                    ),
                };
                problems.push(Problem {
                    line: invariant.line,
                    message,
                });
            }
        }
        problems
    }

    /// Forward edges of the machine, without the transitions into or out of `blocked`.
    fn edges<'a>(machine: &'a Machine, blocked: Option<&str>) -> BTreeMap<&'a str, Vec<&'a str>> {
        let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for t in &machine.transitions {
            if blocked == Some(t.from.as_str()) || blocked == Some(t.to.as_str()) {
                continue;
            }
            edges.entry(&t.from).or_default().push(&t.to);
        }
        edges
    }

    fn reversed<'a>(edges: &BTreeMap<&'a str, Vec<&'a str>>) -> BTreeMap<&'a str, Vec<&'a str>> {
        let mut out: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (from, tos) in edges {
            for to in tos {
                out.entry(to).or_default().push(from);
            }
        }
        out
    }

    fn reachable<'a>(
        edges: &BTreeMap<&'a str, Vec<&'a str>>,
        from: &[&'a str],
    ) -> BTreeSet<&'a str> {
        let mut seen: BTreeSet<&str> = from.iter().copied().collect();
        let mut queue: VecDeque<&str> = from.iter().copied().collect();
        while let Some(state) = queue.pop_front() {
            for next in edges.get(state).into_iter().flatten() {
                if seen.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        seen
    }

    /// Shortest path of states from `from` to `to` (a non-empty path; `from == to` needs a cycle).
    fn path<'a>(
        edges: &BTreeMap<&'a str, Vec<&'a str>>,
        from: &'a str,
        to: &'a str,
    ) -> Option<Vec<&'a str>> {
        let mut parent: BTreeMap<&str, &str> = BTreeMap::new();
        let mut queue: VecDeque<&str> = VecDeque::from([from]);
        while let Some(state) = queue.pop_front() {
            for &next in edges.get(state).into_iter().flatten() {
                if parent.contains_key(next) {
                    continue;
                }
                parent.insert(next, state);
                if next == to {
                    let mut path = vec![to];
                    let mut current = to;
                    while let Some(&previous) = parent.get(current) {
                        path.push(previous);
                        if previous == from {
                            break;
                        }
                        current = previous;
                    }
                    path.reverse();
                    return Some(path);
                }
                queue.push_back(next);
            }
        }
        None
    }

    /// `Foo`, `RunPhase::Foo` -> `foo`; `CallingModel` -> `calling_model`.
    pub(super) fn snake(name: &str) -> String {
        let name = name.rsplit("::").next().unwrap_or(name);
        let mut out = String::new();
        for (index, c) in name.chars().enumerate() {
            if c.is_ascii_uppercase() {
                if index > 0 {
                    out.push('_');
                }
                out.push(c.to_ascii_lowercase());
            } else {
                out.push(c);
            }
        }
        out
    }

    /// Source text with `//` and `/* */` comments and `#[…]` attributes removed.
    fn strip(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match (c, chars.peek()) {
                ('/', Some('/')) => {
                    while chars.next().is_some_and(|d| d != '\n') {}
                    out.push('\n');
                }
                ('/', Some('*')) => {
                    chars.next();
                    let mut last = ' ';
                    for d in chars.by_ref() {
                        if last == '*' && d == '/' {
                            break;
                        }
                        last = d;
                    }
                }
                ('#', Some('[')) => {
                    chars.next();
                    let mut depth = 1;
                    for d in chars.by_ref() {
                        match d {
                            '[' => depth += 1,
                            ']' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                (other, _) => out.push(other),
            }
        }
        out
    }

    /// The text between the first `open` after `from` and its matching `close`.
    fn balanced(text: &str, from: usize, open: char, close: char) -> Option<&str> {
        let tail = text.get(from..)?;
        let start = tail.find(open)?;
        let mut depth = 0usize;
        for (i, c) in tail[start..].char_indices() {
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
                if depth == 0 {
                    return tail.get(start + 1..start + i);
                }
            }
        }
        None
    }

    /// Byte offset of `word` at a word boundary, searched after `from`.
    fn word_at(text: &str, word: &str, from: usize) -> Option<usize> {
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mut at = from;
        while let Some(found) = text.get(at..)?.find(word) {
            let start = at + found;
            let end = start + word.len();
            let before = text[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !is_word(c));
            let after = text[end..].chars().next().is_none_or(|c| !is_word(c));
            if before && after {
                return Some(start);
            }
            at = start + 1;
        }
        None
    }

    /// The variant names of `enum <name> { … }`.
    fn enum_variants(text: &str, name: &str) -> Option<Vec<String>> {
        let text = Self::strip(text);
        let mut at = 0;
        loop {
            let start = Self::word_at(&text, name, at)?;
            let before = text[..start].trim_end();
            if before.ends_with("enum") {
                let after = Self::balanced(&text, start, '{', '}')?;
                return Some(Self::items_at_depth_zero(after));
            }
            at = start + name.len();
        }
    }

    /// The identifier that starts each comma-separated item of `body`.
    fn items_at_depth_zero(body: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut depth = 0i32;
        let mut current = String::new();
        let flush = |current: &mut String, out: &mut Vec<String>| {
            let item: String = current
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !item.is_empty() {
                out.push(item);
            }
            current.clear();
        };
        for c in body.chars() {
            match c {
                '(' | '{' | '[' | '<' => {
                    depth += 1;
                    current.push(c);
                }
                ')' | '}' | ']' | '>' => {
                    depth -= 1;
                    current.push(c);
                }
                ',' if depth == 0 => flush(&mut current, &mut out),
                _ => current.push(c),
            }
        }
        flush(&mut current, &mut out);
        out
    }

    /// The `(From, Event, To)` entries of `const <name>… = [ … ];`, by the last path segment.
    fn table_entries(text: &str, name: &str) -> Option<Vec<(String, String, String)>> {
        let text = Self::strip(text);
        let mut at = 0;
        let equals = loop {
            let start = Self::word_at(&text, name, at)?;
            match text.get(start..)?.find('=') {
                Some(eq)
                    if text[..start].trim_end().ends_with("const")
                        || text[..start].trim_end().ends_with("static") =>
                {
                    break start + eq + 1;
                }
                _ => at = start + name.len(),
            }
        };
        let body = Self::balanced(&text, equals, '[', ']')?;
        let mut out = Vec::new();
        let mut rest = body;
        while let Some(open) = rest.find('(') {
            let entry = Self::balanced(rest, open, '(', ')')?;
            let parts: Vec<String> = entry
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| p.rsplit("::").next().unwrap_or(p).to_string())
                .collect();
            let [from, event, to]: [String; 3] = parts.try_into().ok()?;
            out.push((from, event, to));
            rest = rest.get(open + entry.len() + 2..)?;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    fn machine(text: &str) -> Machine {
        let full = format!("component a\nmachine m\n  enum a.Phase\n  table a.TABLE\n{text}");
        SpecParser::parse_dsl(&full, "a")
            .unwrap()
            .machines
            .remove(0)
    }

    fn messages(problems: Vec<Problem>) -> Vec<String> {
        problems.into_iter().map(|p| p.message).collect()
    }

    const OK: &str = "  initial idle\n  terminal done\n  idle -> busy on send\n  busy -> paused on wait\n  paused -> busy on go\n  busy -> done on finish\n  invariant idle -> done via busy\n  invariant never done -> idle\n";

    #[test]
    fn a_clean_machine_has_no_search_findings() {
        assert_eq!(
            messages(MachineHelpers::search(&machine(OK))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_search_finds_a_seeded_dead_end_and_unreachable_state() {
        let seeded = "  initial idle\n  terminal done\n  idle -> busy on send\n  busy -> stuck on wait\n  busy -> done on finish\n  orphan -> done on finish\n";
        let found = messages(MachineHelpers::search(&machine(seeded)));
        assert!(
            found
                .iter()
                .any(|m| m == "dead end: state `stuck` cannot reach a terminal state"),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|m| m == "state `orphan` is unreachable from initial state `idle`"),
            "{found:?}"
        );
    }

    #[test]
    fn a_cycle_with_no_exit_is_a_dead_end() {
        let seeded = "  initial idle\n  terminal done\n  idle -> a on go\n  a -> b on x\n  b -> a on y\n  idle -> done on finish\n";
        let found = messages(MachineHelpers::search(&machine(seeded)));
        assert_eq!(
            found,
            [
                "dead end: state `a` cannot reach a terminal state",
                "dead end: state `b` cannot reach a terminal state"
            ]
        );
    }

    #[test]
    fn broken_invariants_print_a_counterexample_path() {
        let text = "  initial idle\n  terminal done\n  idle -> busy on send\n  busy -> done on finish\n  idle -> done on skip\n  invariant idle -> done via busy\n  invariant never busy -> done\n";
        let found = messages(MachineHelpers::search(&machine(text)));
        assert_eq!(
            found,
            [
                "invariant broken: `idle` reaches `done` without `busy`: idle -> done",
                "invariant broken: `busy` reaches `done`: busy -> done",
            ]
        );
    }

    #[test]
    fn a_terminal_state_with_a_way_out_is_reported() {
        let text =
            "  initial idle\n  terminal done\n  idle -> done on finish\n  done -> idle on again\n";
        let found = messages(MachineHelpers::search(&machine(text)));
        assert_eq!(
            found,
            ["terminal state `done` has a transition out on `again`"]
        );
    }

    const CODE: &str = r"
/// doc
pub enum Phase {
    /// comment
    #[default]
    Idle,
    Busy { step: u32 },
    Paused(String),
    Done,
}
pub const TABLE: &[(Phase, Event, Phase)] = &[
    (Phase::Idle, Event::Send, Phase::Busy), // trailing
    (Phase::Busy, Event::Wait, Phase::Paused),
];
";

    #[test]
    fn reads_enum_variants_and_table_entries() {
        let variants = MachineHelpers::enum_variants(CODE, "Phase").unwrap();
        assert_eq!(variants, ["Idle", "Busy", "Paused", "Done"]);
        let entries = MachineHelpers::table_entries(CODE, "TABLE").unwrap();
        assert_eq!(
            entries[1],
            ("Busy".to_string(), "Wait".to_string(), "Paused".to_string())
        );
        assert_eq!(
            MachineHelpers::snake("RunPhase::CallingModel"),
            "calling_model"
        );
        assert!(MachineHelpers::enum_variants(CODE, "Missing").is_none());
    }

    fn code(states: &[&str], table: &[(&str, &str, &str)]) -> CodeMachine {
        CodeMachine {
            states: states.iter().map(ToString::to_string).collect(),
            table: table
                .iter()
                .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
                .collect(),
        }
    }

    #[test]
    fn compare_finds_drift_both_ways() {
        let m = machine("  initial idle\n  terminal done\n  idle -> done on finish\n");
        let drift = messages(MachineHelpers::compare(
            &m,
            &code(&["idle", "busy"], &[("idle", "other", "done")]),
        ));
        assert_eq!(
            drift,
            [
                "state `done` is not a variant of the code enum",
                "code enum variant `busy` is not a state of the machine",
                "transition `idle -> done on finish` is not in the code table",
                "code table entry `idle -> done on other` is not in the spec",
            ]
        );
    }

    #[test]
    fn compare_sees_only_the_shape_of_a_guarded_transition() {
        let m = machine(
            "  var n 0..2\n  initial idle\n  terminal done, failed\n  idle -> idle on fail [n < 2] / n += 1\n  idle -> failed on fail [n == 2]\n  idle -> done on finish\n",
        );
        let table = [
            ("idle", "fail", "idle"),
            ("idle", "fail", "failed"),
            ("idle", "finish", "done"),
        ];
        let states = ["idle", "done", "failed"];
        assert!(MachineHelpers::compare(&m, &code(&states, &table)).is_empty());
        assert_eq!(
            messages(MachineHelpers::compare(&m, &code(&states, &table[1..]))),
            ["transition `idle -> idle on fail` is not in the code table"]
        );
        // The flat search takes a guard as possibly true.
        assert!(MachineHelpers::search(&m).is_empty());
    }
}
