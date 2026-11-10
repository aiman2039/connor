//! `machine` blocks with `compose` (#692): the composed machines run side by side, and an
//! event that more than one of them knows happens in all of them at once. stateright
//! searches the composed states breadth first, so a broken property comes with a shortest
//! trace. Findings are C0017.

mod trace;

pub use trace::{
    TraceBreak, TraceFields, TraceStream, TraceVerifier, TraceVerifyInput, TraceVerifyReport,
};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use stateright::{Checker, Model, Property};

use super::components::Component;
use crate::spec::{Composition, Machine, PropertyKind, StateAtom, StateProperty};

/// A trace longer than three times this shows this many states at each end.
const SHOWN: usize = 4;

/// The name of the one property each search checks.
const GOAL: &str = "goal";

/// One composed machine, with states and events as indexes.
#[derive(Clone, Debug)]
struct Part {
    name: String,
    states: Vec<String>,
    initial: usize,
    terminal: Vec<bool>,
    /// `(state, event) -> state`.
    next: HashMap<(usize, usize), usize>,
    /// The events this machine knows, by index.
    knows: BTreeSet<usize>,
}

/// One `[not] <machine>.<state>` atom as indexes.
#[derive(Clone, Debug)]
struct Atom {
    part: usize,
    state: usize,
    negated: bool,
}

/// What one search looks for.
#[derive(Clone, Debug)]
enum Goal {
    /// A state where no event can happen and not every machine is terminal.
    Deadlock,
    Always(Vec<Vec<Atom>>),
    Eventually(Vec<Vec<Atom>>),
}

/// The stateright model of a composition and one goal.
#[derive(Debug)]
struct Composed {
    parts: Vec<Part>,
    events: Vec<String>,
    goal: Goal,
}

/// A composed state: the state of each machine, and for `eventually`, whether the run
/// passed a state where the property was true. With that flag in the state, two runs that
/// join in one state are not mixed up (stateright does not track this itself).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Node {
    at: Vec<usize>,
    met: bool,
}

impl Composed {
    fn enabled(&self, at: &[usize], event: usize) -> bool {
        self.parts
            .iter()
            .zip(at)
            .filter(|(part, _)| part.knows.contains(&event))
            .all(|(part, state)| part.next.contains_key(&(*state, event)))
    }

    fn step(&self, at: &[usize], event: usize) -> Vec<usize> {
        self.parts
            .iter()
            .zip(at)
            .map(|(part, state)| part.next.get(&(*state, event)).copied().unwrap_or(*state))
            .collect()
    }

    fn holds(any: &[Vec<Atom>], at: &[usize]) -> bool {
        any.iter().any(|all| {
            all.iter()
                .all(|atom| at.get(atom.part).is_some_and(|s| *s == atom.state) != atom.negated)
        })
    }

    /// True in the states that count for an `eventually` goal.
    fn meets(&self, at: &[usize]) -> bool {
        match &self.goal {
            Goal::Eventually(any) => Self::holds(any, at),
            Goal::Deadlock | Goal::Always(_) => false,
        }
    }

    fn deadlocked(&self, at: &[usize]) -> bool {
        let done = self
            .parts
            .iter()
            .zip(at)
            .all(|(part, state)| part.terminal.get(*state).copied().unwrap_or(false));
        !done && (0..self.events.len()).all(|event| !self.enabled(at, event))
    }

    /// `(a.idle, b.busy)`.
    fn show(&self, at: &[usize]) -> String {
        let names: Vec<String> = self
            .parts
            .iter()
            .zip(at)
            .map(|(part, state)| {
                let state = part.states.get(*state).map_or("?", String::as_str);
                format!("{}.{state}", part.name)
            })
            .collect();
        format!("({})", names.join(", "))
    }
}

impl Model for Composed {
    type State = Node;
    type Action = usize;

    fn init_states(&self) -> Vec<Node> {
        let at: Vec<usize> = self.parts.iter().map(|p| p.initial).collect();
        let met = self.meets(&at);
        vec![Node { at, met }]
    }

    fn actions(&self, state: &Node, actions: &mut Vec<usize>) {
        actions.extend((0..self.events.len()).filter(|e| self.enabled(&state.at, *e)));
    }

    fn next_state(&self, state: &Node, event: usize) -> Option<Node> {
        let at = self.step(&state.at, event);
        let met = state.met || self.meets(&at);
        Some(Node { at, met })
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![match self.goal {
            Goal::Deadlock => Property::always(GOAL, |m: &Self, s: &Node| !m.deadlocked(&s.at)),
            Goal::Always(_) => Property::always(GOAL, |m: &Self, s: &Node| match &m.goal {
                Goal::Always(any) => Self::holds(any, &s.at),
                _ => true,
            }),
            Goal::Eventually(_) => Property::eventually(GOAL, |_: &Self, s: &Node| s.met),
        }]
    }
}

/// One finding of a composition, at a spec line.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ComposeProblem {
    pub(super) line: usize,
    pub(super) message: String,
}

/// What one search found.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// Every state was seen and the goal holds.
    Holds,
    /// The goal broke; the shortest trace of composed states and events.
    Broken(String),
    /// The search stopped at the bound before it saw every state.
    Bounded,
}

/// The inputs of [`ComposeHelpers::check`].
pub(super) struct ComposeCheck<'a> {
    pub(super) components: &'a [Component],
    /// The folder of the component whose spec has the composition.
    pub(super) folder: &'a str,
    pub(super) composition: &'a Composition,
}

pub(super) struct ComposeHelpers;

impl ComposeHelpers {
    /// Resolves the composed machines, then searches for a deadlock (two or more machines)
    /// and for a break of each property.
    pub(super) fn check(input: &ComposeCheck<'_>) -> Vec<ComposeProblem> {
        let ComposeCheck {
            components,
            folder,
            composition,
        } = input;
        let machines = match Self::resolve(components, folder, composition) {
            Ok(machines) => machines,
            Err(problems) => return problems,
        };
        let (parts, events) = Self::parts(&machines);
        let mut problems = Vec::new();
        let mut goals = Vec::new();
        if parts.len() > 1 {
            goals.push((composition.line, None, Goal::Deadlock));
        }
        for property in &composition.properties {
            match Self::atoms(&parts, property) {
                Ok(any) => {
                    let goal = match property.kind {
                        PropertyKind::Always => Goal::Always(any),
                        PropertyKind::Eventually => Goal::Eventually(any),
                    };
                    goals.push((property.line, Some(property), goal));
                }
                Err(message) => problems.push(ComposeProblem {
                    line: property.line,
                    message,
                }),
            }
        }
        let bound = composition.bound();
        for (line, property, goal) in goals {
            let model = Composed {
                parts: parts.clone(),
                events: events.clone(),
                goal,
            };
            let outcome = Self::search(model, bound);
            let message = match (outcome, property) {
                (Outcome::Holds, _) => continue,
                (Outcome::Broken(trace), None) => format!(
                    "deadlock: no event can happen and not every machine is terminal: {trace}"
                ),
                (Outcome::Broken(trace), Some(p)) if p.kind == PropertyKind::Eventually => {
                    format!(
                        "`{}` is broken: a run stops before it is true: {trace}",
                        p.statement()
                    )
                }
                (Outcome::Broken(trace), Some(p)) => {
                    format!("`{}` is broken: {trace}", p.statement())
                }
                (Outcome::Bounded, None) => format!(
                    "the search for a deadlock is bounded at {bound} states and did not see every state; it found none in those"
                ),
                (Outcome::Bounded, Some(p)) => format!(
                    "the search for a break of `{}` is bounded at {bound} states and did not see every state; it found none in those",
                    p.statement()
                ),
            };
            problems.push(ComposeProblem { line, message });
        }
        problems
    }

    /// The composed machines, from this component's spec or `<folder>.<name>`'s.
    fn resolve<'a>(
        components: &'a [Component],
        folder: &str,
        composition: &Composition,
    ) -> Result<Vec<&'a Machine>, Vec<ComposeProblem>> {
        let mut found = Vec::new();
        let mut problems = Vec::new();
        for reference in &composition.machines {
            let owner = reference.folder.as_deref().unwrap_or(folder);
            let machine = components
                .iter()
                .filter(|c| c.folder == owner)
                .filter_map(|c| c.spec.as_ref())
                .flat_map(|s| &s.machines)
                .find(|m| m.name == reference.name);
            match machine {
                Some(machine) => found.push(machine),
                None => problems.push(ComposeProblem {
                    line: composition.line,
                    message: format!(
                        "composes `{}`, which is not a `machine` of `{owner}`",
                        reference.text()
                    ),
                }),
            }
        }
        if problems.is_empty() {
            Ok(found)
        } else {
            Err(problems)
        }
    }

    /// The machines as indexes, and every event name.
    fn parts(machines: &[&Machine]) -> (Vec<Part>, Vec<String>) {
        let events: Vec<String> = machines
            .iter()
            .flat_map(|m| m.transitions.iter().map(|t| t.event.clone()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let event_index: BTreeMap<&str, usize> = events
            .iter()
            .enumerate()
            .map(|(i, e)| (e.as_str(), i))
            .collect();
        let parts = machines
            .iter()
            .map(|machine| {
                let states: Vec<String> = machine.states().into_iter().map(String::from).collect();
                let index = |name: &str| states.iter().position(|s| s == name).unwrap_or(0);
                let mut next = HashMap::new();
                let mut knows = BTreeSet::new();
                for t in &machine.transitions {
                    let event = event_index.get(t.event.as_str()).copied().unwrap_or(0);
                    knows.insert(event);
                    next.insert((index(&t.from), event), index(&t.to));
                }
                Part {
                    name: machine.name.clone(),
                    initial: index(&machine.initial),
                    terminal: states
                        .iter()
                        .map(|s| machine.terminal.contains(s))
                        .collect(),
                    next,
                    knows,
                    states,
                }
            })
            .collect();
        (parts, events)
    }

    /// The property's atoms as indexes; a state the machine does not have is a problem.
    fn atoms(parts: &[Part], property: &StateProperty) -> Result<Vec<Vec<Atom>>, String> {
        let atom = |atom: &StateAtom| -> Result<Atom, String> {
            let part = parts
                .iter()
                .position(|p| p.name == atom.machine)
                .ok_or_else(|| {
                    format!(
                        "`{}` names `{}`, which is not composed",
                        property.statement(),
                        atom.machine
                    )
                })?;
            let state = parts
                .get(part)
                .and_then(|p| p.states.iter().position(|s| *s == atom.state))
                .ok_or_else(|| {
                    format!(
                        "`{}` names state `{}`, which machine `{}` does not have",
                        property.statement(),
                        atom.state,
                        atom.machine
                    )
                })?;
            Ok(Atom {
                part,
                state,
                negated: atom.negated,
            })
        };
        property
            .any
            .iter()
            .map(|all| all.iter().map(atom).collect())
            .collect()
    }

    /// True when the model has at most `bound` states.
    fn fits(model: &Composed, bound: usize) -> bool {
        let mut seen: HashSet<Node> = model.init_states().into_iter().collect();
        let mut queue: VecDeque<Node> = seen.iter().cloned().collect();
        while let Some(node) = queue.pop_front() {
            for next in model.next_states(&node) {
                if seen.len() > bound {
                    return false;
                }
                if seen.insert(next.clone()) {
                    queue.push_back(next);
                }
            }
        }
        seen.len() <= bound
    }

    /// The trace; a long one keeps its first and last [`SHOWN`] states.
    fn shorten(steps: &[String]) -> String {
        if steps.len() <= 3 * SHOWN {
            return steps.join(" ");
        }
        let hidden = steps.len() - 2 * SHOWN;
        let head = steps.get(..SHOWN).unwrap_or_default().join(" ");
        let tail = steps
            .get(steps.len() - SHOWN..)
            .unwrap_or_default()
            .join(" ");
        format!("{head} … {hidden} more states … {tail}")
    }

    /// One breadth-first search (one thread, so the first break found is a shortest one).
    fn search(model: Composed, bound: usize) -> Outcome {
        let complete = Self::fits(&model, bound);
        let builder = model.checker();
        // stateright's own count includes states seen twice, and its checker does not say
        // whether it stopped at the bound: so count the states first.
        let builder = if complete {
            builder
        } else {
            builder.target_state_count(bound)
        };
        let checker = builder.spawn_bfs().join();
        match checker.discovery(GOAL) {
            Some(path) => {
                let model = checker.model();
                let steps: Vec<String> = path
                    .into_vec()
                    .into_iter()
                    .map(|(state, event)| match event {
                        Some(event) => {
                            let name = model.events.get(event).map_or("?", String::as_str);
                            format!("{} -{name}->", model.show(&state.at))
                        }
                        None => model.show(&state.at),
                    })
                    .collect();
                Outcome::Broken(Self::shorten(&steps))
            }
            None if !complete => Outcome::Bounded,
            None => Outcome::Holds,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    const M: &str = "machine m\n  enum a.P\n  table a.T\n  initial a\n  terminal done\n  a -> b on start\n  b -> done on go\n";
    const N: &str = "machine n\n  enum a.Q\n  table a.U\n  initial x\n  terminal done\n  x -> done on go\n  x -> y on stop\n  y -> done on finish\n";

    /// Problems of the composition `s` in a spec with the given machines.
    fn run(machines: &str, composition: &str) -> Vec<String> {
        let text = format!("component a\n{machines}machine s\n{composition}");
        let spec = SpecParser::parse_dsl(&text, "a").unwrap();
        let composition = spec.compositions[0].clone();
        let components = [Component {
            folder: "a".to_string(),
            meta: None,
            spec: Some(spec),
        }];
        let input = ComposeCheck {
            components: &components,
            folder: "a",
            composition: &composition,
        };
        ComposeHelpers::check(&input)
            .into_iter()
            .map(|p| p.message)
            .collect()
    }

    #[test]
    fn shared_events_happen_together_and_a_deadlock_has_a_shortest_trace() {
        let both = format!("{M}{N}");
        assert_eq!(
            run(
                &both,
                "  compose m, n\n  always not m.b or n.x\n  eventually n.y\n"
            ),
            [
                "deadlock: no event can happen and not every machine is terminal: (m.a, n.x) -start-> (m.b, n.x) -stop-> (m.b, n.y) -finish-> (m.b, n.done)",
                "`always not m.b or n.x` is broken: (m.a, n.x) -start-> (m.b, n.x) -stop-> (m.b, n.y)",
                "`eventually n.y` is broken: a run stops before it is true: (m.a, n.x) -start-> (m.b, n.x) -go-> (m.done, n.done)",
            ]
        );
    }

    #[test]
    fn properties_that_hold_give_nothing() {
        let both = format!("{M}{N}");
        let found = run(&both, "  compose m, n\n  always not m.done or n.done\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("deadlock"), "{found:?}");
        assert!(
            run(
                M,
                "  compose m\n  eventually m.done\n  always not m.b or not m.a\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn eventually_is_checked_on_each_run_also_where_runs_join() {
        let diamond = "machine m\n  enum a.P\n  table a.T\n  initial a\n  terminal d\n  a -> b on p\n  a -> c on q\n  b -> d on r\n  c -> d on s\n";
        assert_eq!(
            run(diamond, "  compose m\n  eventually m.b\n"),
            [
                "`eventually m.b` is broken: a run stops before it is true: (m.a) -q-> (m.c) -s-> (m.d)"
            ]
        );
    }

    #[test]
    fn a_bounded_search_says_so() {
        // Two chains of 60 steps with their own events: 61 * 61 composed states.
        let chain = |name: &str| {
            let steps: Vec<String> = (0..60)
                .map(|i| format!("  s{i} -> s{} on {name}{i}\n", i + 1))
                .collect();
            let steps = steps.concat();
            format!(
                "machine {name}\n  enum a.P\n  table a.T\n  initial s0\n  terminal s60\n{steps}"
            )
        };
        let machines = format!("{}{}", chain("p"), chain("q"));
        let holds = "  compose p, q\n  always p.s0 or not p.s0\n";
        assert_eq!(run(&machines, holds), Vec::<String>::new());
        let long = run(&machines, "  compose p, q\n  always not q.s60\n");
        assert_eq!(
            long,
            [
                "`always not q.s60` is broken: (p.s0, q.s0) -q0-> (p.s0, q.s1) -q1-> (p.s0, q.s2) -q2-> (p.s0, q.s3) -q3-> … 53 more states … (p.s0, q.s57) -q57-> (p.s0, q.s58) -q58-> (p.s0, q.s59) -q59-> (p.s0, q.s60)"
            ]
        );
        assert_eq!(
            run(&machines, &format!("{holds}  bound 100\n")),
            [
                "the search for a deadlock is bounded at 100 states and did not see every state; it found none in those",
                "the search for a break of `always p.s0 or not p.s0` is bounded at 100 states and did not see every state; it found none in those",
            ]
        );
    }

    #[test]
    fn unknown_machines_and_states_are_reported() {
        assert_eq!(
            run(M, "  compose m, apps/x.k\n"),
            ["composes `apps/x.k`, which is not a `machine` of `apps/x`"]
        );
        assert_eq!(
            run(M, "  compose m\n  always not m.zz\n"),
            ["`always not m.zz` names state `zz`, which machine `m` does not have"]
        );
    }
}
