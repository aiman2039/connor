//! `machine` blocks with `compose` (#692): the composed machines run side by side, and an
//! event that more than one of them knows happens in all of them at once. stateright
//! searches the composed states breadth first, so a broken property comes with a shortest
//! trace. Findings are C0017. A machine's bounded `var`s are part of the composed state:
//! a guard decides whether a transition can happen, and an update that leaves the range is
//! a finding of its own.

mod trace;

pub use trace::{
    TraceBreak, TraceFields, TraceStream, TraceVerifier, TraceVerifyInput, TraceVerifyReport,
};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use stateright::{Checker, Model, Property};

use super::components::Component;
use crate::spec::{
    Composition, Machine, MachineVar, PropertyKind, StateAtom, StateProperty, VarTest, VarUpdate,
};

/// A trace longer than three times this shows this many states at each end.
const SHOWN: usize = 4;

/// The name of the one property each search checks.
const GOAL: &str = "goal";

/// One transition of a part, with its variables as slots of [`At::values`].
#[derive(Clone, Debug)]
struct Edge {
    to: usize,
    guard: Vec<(usize, VarTest)>,
    updates: Vec<(usize, VarUpdate)>,
}

/// One composed machine, with states and events as indexes.
#[derive(Clone, Debug)]
struct Part {
    name: String,
    states: Vec<String>,
    initial: usize,
    terminal: Vec<bool>,
    /// `(state, event) -> transitions`; with guards, at most one can happen at a time.
    next: HashMap<(usize, usize), Vec<Edge>>,
    /// The events this machine knows, by index.
    knows: BTreeSet<usize>,
    /// The machine's variables, at slots `base..base + vars.len()` of [`At::values`].
    vars: Vec<MachineVar>,
    base: usize,
}

/// A composed state: the state of each machine and the value of each variable.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct At {
    states: Vec<usize>,
    values: Vec<i32>,
}

/// One atom of a property as indexes: a state, or a test of a variable's slot.
#[derive(Clone, Debug)]
enum AtomKind {
    State(usize),
    Var(usize, VarTest),
}

/// One `[not] <machine>.<state>` or `[not] <machine>.<var> <op> <n>` atom.
#[derive(Clone, Debug)]
struct Atom {
    part: usize,
    kind: AtomKind,
    negated: bool,
}

/// What one search looks for.
#[derive(Clone, Debug)]
enum Goal {
    /// A state where no event can happen and not every machine is terminal.
    Deadlock,
    /// An update that takes a variable out of its range.
    Range,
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

/// A node of the search: the composed state; for `eventually`, whether the run passed a
/// state where the property was true (with that flag in the state, two runs that join in
/// one state are not mixed up, which stateright does not track itself); and whether the
/// step here took a variable out of its range (such a node has no next step, and only
/// [`Goal::Range`] counts it).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Node {
    at: At,
    met: bool,
    overflow: bool,
}

impl Composed {
    /// The initial composed state.
    fn initial(&self) -> At {
        At {
            states: self.parts.iter().map(|p| p.initial).collect(),
            values: self
                .parts
                .iter()
                .flat_map(|p| p.vars.iter().map(|v| v.initial))
                .collect(),
        }
    }

    /// The transition `part` (in `state`) takes on `event` in `at`, if one can happen.
    fn edge<'a>(part: &'a Part, at: &At, state: usize, event: usize) -> Option<&'a Edge> {
        part.next.get(&(state, event))?.iter().find(|edge| {
            edge.guard.iter().all(|(slot, test)| {
                at.values
                    .get(*slot)
                    .is_some_and(|v| test.holds(i64::from(*v)))
            })
        })
    }

    fn enabled(&self, at: &At, event: usize) -> bool {
        self.parts
            .iter()
            .zip(&at.states)
            .filter(|(part, _)| part.knows.contains(&event))
            .all(|(part, state)| Self::edge(part, at, *state, event).is_some())
    }

    /// The state after `event`; `Err` names the update that leaves a variable's range.
    /// Guards read the values before the step.
    fn step(&self, at: &At, event: usize) -> Result<At, String> {
        let mut next = at.clone();
        for (i, (part, state)) in self.parts.iter().zip(&at.states).enumerate() {
            let Some(edge) = Self::edge(part, at, *state, event) else {
                continue;
            };
            if let Some(slot) = next.states.get_mut(i) {
                *slot = edge.to;
            }
            for (slot, update) in &edge.updates {
                let var = part.vars.get(slot.saturating_sub(part.base));
                let Some((value, var)) = next.values.get_mut(*slot).zip(var) else {
                    continue;
                };
                let after = update.apply(i64::from(*value));
                match i32::try_from(after) {
                    Ok(v) if (var.min..=var.max).contains(&v) => *value = v,
                    _ => {
                        return Err(format!(
                            "`{}` on `{}` takes `{}.{}` to {after}, out of {}",
                            update.text(),
                            self.events.get(event).map_or("?", String::as_str),
                            part.name,
                            var.name,
                            var.range()
                        ));
                    }
                }
            }
        }
        Ok(next)
    }

    fn holds(any: &[Vec<Atom>], at: &At) -> bool {
        any.iter().any(|all| {
            all.iter().all(|atom| {
                let true_here = match &atom.kind {
                    AtomKind::State(state) => at.states.get(atom.part) == Some(state),
                    AtomKind::Var(slot, test) => at
                        .values
                        .get(*slot)
                        .is_some_and(|v| test.holds(i64::from(*v))),
                };
                true_here != atom.negated
            })
        })
    }

    /// True in the states that count for an `eventually` goal.
    fn meets(&self, at: &At) -> bool {
        match &self.goal {
            Goal::Eventually(any) => Self::holds(any, at),
            Goal::Deadlock | Goal::Range | Goal::Always(_) => false,
        }
    }

    /// True when every machine is in a terminal state.
    fn terminal(&self, at: &At) -> bool {
        self.parts
            .iter()
            .zip(&at.states)
            .all(|(part, state)| part.terminal.get(*state).copied().unwrap_or(false))
    }

    fn deadlocked(&self, at: &At) -> bool {
        !self.terminal(at) && (0..self.events.len()).all(|event| !self.enabled(at, event))
    }

    /// `(a.idle, a.retries=1, b.busy)`: each machine's state, then its variables.
    fn show(&self, at: &At) -> String {
        let mut names: Vec<String> = Vec::new();
        for (part, state) in self.parts.iter().zip(&at.states) {
            let state = part.states.get(*state).map_or("?", String::as_str);
            names.push(format!("{}.{state}", part.name));
            for (i, var) in part.vars.iter().enumerate() {
                let value = at.values.get(part.base + i).copied().unwrap_or_default();
                names.push(format!("{}.{}={value}", part.name, var.name));
            }
        }
        format!("({})", names.join(", "))
    }
}

impl Model for Composed {
    type State = Node;
    type Action = usize;

    fn init_states(&self) -> Vec<Node> {
        let at = self.initial();
        let met = self.meets(&at);
        vec![Node {
            at,
            met,
            overflow: false,
        }]
    }

    fn actions(&self, state: &Node, actions: &mut Vec<usize>) {
        if !state.overflow {
            actions.extend((0..self.events.len()).filter(|e| self.enabled(&state.at, *e)));
        }
    }

    fn next_state(&self, state: &Node, event: usize) -> Option<Node> {
        Some(match self.step(&state.at, event) {
            Ok(at) => {
                let met = state.met || self.meets(&at);
                Node {
                    at,
                    met,
                    overflow: false,
                }
            }
            // Out of the model: only `Range` counts it; the other goals take it as met.
            Err(_) => Node {
                at: state.at.clone(),
                met: true,
                overflow: true,
            },
        })
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![match self.goal {
            Goal::Deadlock => Property::always(GOAL, |m: &Self, s: &Node| {
                s.overflow || !m.deadlocked(&s.at)
            }),
            Goal::Range => Property::always(GOAL, |_: &Self, s: &Node| !s.overflow),
            Goal::Always(_) => Property::always(GOAL, |m: &Self, s: &Node| match &m.goal {
                Goal::Always(any) => s.overflow || Self::holds(any, &s.at),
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
        // One machine alone has no deadlock that the flat search does not see, unless a
        // guard can block it.
        let guarded = parts
            .iter()
            .flat_map(|p| p.next.values().flatten())
            .any(|edge| !edge.guard.is_empty());
        if parts.len() > 1 || guarded {
            goals.push((composition.line, None, Goal::Deadlock));
        }
        let updates = parts
            .iter()
            .flat_map(|p| p.next.values().flatten())
            .any(|edge| !edge.updates.is_empty());
        if updates {
            goals.push((composition.line, None, Goal::Range));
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
            let range = matches!(goal, Goal::Range);
            let model = Composed {
                parts: parts.clone(),
                events: events.clone(),
                goal,
            };
            let outcome = Self::search(model, bound);
            let message = match (outcome, property) {
                (Outcome::Holds, _) => continue,
                (Outcome::Broken(trace), None) if range => {
                    format!("a variable leaves its range: {trace}")
                }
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
                (Outcome::Bounded, None) if range => format!(
                    "the search for a variable out of its range is bounded at {bound} states and did not see every state; it found none in those"
                ),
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
        let mut base = 0;
        let parts = machines
            .iter()
            .map(|machine| {
                let states: Vec<String> = machine.states().into_iter().map(String::from).collect();
                let index = |name: &str| states.iter().position(|s| s == name).unwrap_or(0);
                let slot = |var: &str| {
                    machine
                        .vars
                        .iter()
                        .position(|v| v.name == var)
                        .map_or(usize::MAX, |i| base + i)
                };
                let mut next: HashMap<(usize, usize), Vec<Edge>> = HashMap::new();
                let mut knows = BTreeSet::new();
                for t in &machine.transitions {
                    let event = event_index.get(t.event.as_str()).copied().unwrap_or(0);
                    knows.insert(event);
                    next.entry((index(&t.from), event)).or_default().push(Edge {
                        to: index(&t.to),
                        guard: t.guard.iter().map(|g| (slot(&g.var), g.clone())).collect(),
                        updates: t
                            .updates
                            .iter()
                            .map(|u| (slot(&u.var), u.clone()))
                            .collect(),
                    });
                }
                let part_base = base;
                base += machine.vars.len();
                Part {
                    vars: machine.vars.clone(),
                    base: part_base,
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
            let owner = parts.get(part);
            let kind = match &atom.test {
                Some(test) => owner
                    .and_then(|p| {
                        let i = p.vars.iter().position(|v| v.name == atom.state)?;
                        Some(AtomKind::Var(p.base + i, test.clone()))
                    })
                    .ok_or_else(|| {
                        format!(
                            "`{}` names variable `{}`, which machine `{}` does not have",
                            property.statement(),
                            atom.state,
                            atom.machine
                        )
                    })?,
                None => owner
                    .and_then(|p| p.states.iter().position(|s| *s == atom.state))
                    .map(AtomKind::State)
                    .ok_or_else(|| {
                        format!(
                            "`{}` names state `{}`, which machine `{}` does not have",
                            property.statement(),
                            atom.state,
                            atom.machine
                        )
                    })?,
            };
            Ok(Atom {
                part,
                kind,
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
                let path = path.into_vec();
                // A node out of range repeats the state before it: say which update it was.
                let overflow = path
                    .iter()
                    .rev()
                    .nth(1)
                    .and_then(|(state, event)| model.step(&state.at, (*event)?).err());
                let shown = path.len() - usize::from(overflow.is_some());
                let steps: Vec<String> = path
                    .into_iter()
                    .take(shown)
                    .map(|(state, event)| match event {
                        Some(event) => {
                            let name = model.events.get(event).map_or("?", String::as_str);
                            format!("{} -{name}->", model.show(&state.at))
                        }
                        None => model.show(&state.at),
                    })
                    .collect();
                let trace = Self::shorten(&steps);
                Outcome::Broken(match overflow {
                    Some(why) => format!("{why}: {trace}"),
                    None => trace,
                })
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

    /// A machine with a counter `n` that `start` raises while its guard lets it.
    fn counter(start_guard: &str) -> String {
        format!(
            "machine m\n  enum a.P\n  table a.T\n  var n 0..2\n  initial idle\n  terminal done\n  idle -> busy on start [{start_guard}] / n += 1\n  busy -> idle on stop\n  idle -> done on finish [n == 2]\n"
        )
    }

    #[test]
    fn a_guard_that_lets_the_counter_reach_its_end_prevents_a_deadlock() {
        assert_eq!(
            run(&counter("n < 1"), "  compose m\n"),
            [
                "deadlock: no event can happen and not every machine is terminal: (m.idle, m.n=0) -start-> (m.busy, m.n=1) -stop-> (m.idle, m.n=1)"
            ]
        );
        assert_eq!(
            run(&counter("n < 2"), "  compose m\n  eventually m.done\n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_counter_breaks_always_past_a_bound_and_an_update_may_leave_its_range() {
        let ticks = "machine m\n  enum a.P\n  table a.T\n  var n 0..5\n  initial idle\n  terminal done\n  idle -> idle on tick [n < 5] / n += 1\n  idle -> done on finish\n";
        assert_eq!(
            run(
                ticks,
                "  compose m\n  always m.n <= 3\n  always not m.done or m.n >= 0\n"
            ),
            [
                "`always m.n <= 3` is broken: (m.idle, m.n=0) -tick-> (m.idle, m.n=1) -tick-> (m.idle, m.n=2) -tick-> (m.idle, m.n=3) -tick-> (m.idle, m.n=4)"
            ]
        );
        let unguarded = ticks.replace(" [n < 5]", "").replace("0..5", "0..2");
        assert_eq!(
            run(&unguarded, "  compose m\n"),
            [
                "a variable leaves its range: `n += 1` on `tick` takes `m.n` to 3, out of 0..2: (m.idle, m.n=0) -tick-> (m.idle, m.n=1) -tick-> (m.idle, m.n=2) -tick->"
            ]
        );
        assert_eq!(
            run(ticks, "  compose m\n  always m.k < 1\n"),
            ["`always m.k < 1` names variable `k`, which machine `m` does not have"]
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
