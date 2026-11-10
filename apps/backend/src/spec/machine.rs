//! Parses one `machine` block. The draft has optional fields while the lines arrive;
//! [`MachineDraft::finish`] turns it into a [`Machine`] with every field present, or into a
//! [`Composition`] when the block has `compose` lines.

use std::collections::BTreeSet;

use super::compose::parse_bound;
use super::parser::SpecParser;
use super::{
    Composition, Endpoint, Invariant, Machine, MachineRef, PropertyKind, SpecError, StateProperty,
    Transition,
};

impl Machine {
    /// Every state the block mentions.
    pub fn states(&self) -> BTreeSet<&str> {
        known_states(Some(&self.initial), &self.terminal, &self.transitions)
    }
}

fn known_states<'a>(
    initial: Option<&'a str>,
    terminal: &'a [String],
    transitions: &'a [Transition],
) -> BTreeSet<&'a str> {
    initial
        .into_iter()
        .chain(terminal.iter().map(String::as_str))
        .chain(
            transitions
                .iter()
                .flat_map(|t| [t.from.as_str(), t.to.as_str()]),
        )
        .collect()
}

/// A finished `machine` block.
pub(super) enum MachineBlock {
    Machine(Machine),
    Composition(Composition),
}

/// A `machine` block while its lines are read.
pub(super) struct MachineDraft {
    pub(super) name: String,
    pub(super) line: usize,
    states_enum: Option<Endpoint>,
    table: Option<Endpoint>,
    initial: Option<String>,
    terminal: Vec<String>,
    transitions: Vec<Transition>,
    invariants: Vec<Invariant>,
    compose: Vec<MachineRef>,
    properties: Vec<StateProperty>,
    bound: Option<usize>,
}

impl MachineDraft {
    pub(super) fn new(name: &str, line: usize) -> Self {
        Self {
            name: name.to_string(),
            line,
            states_enum: None,
            table: None,
            initial: None,
            terminal: Vec::new(),
            transitions: Vec::new(),
            invariants: Vec::new(),
            compose: Vec::new(),
            properties: Vec::new(),
            bound: None,
        }
    }

    /// One indented line of the block.
    pub(super) fn line(&mut self, line: usize, text: &str) -> Result<(), String> {
        let (keyword, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        match keyword {
            "enum" => self.states_enum = Some(Self::symbol(rest, "enum")?),
            "table" => self.table = Some(Self::symbol(rest, "table")?),
            "initial" => self.initial = Some(Self::state(rest)?),
            "terminal" => {
                for state in rest.split(',') {
                    self.terminal.push(Self::state(state.trim())?);
                }
            }
            "invariant" => self.invariants.push(Self::invariant(rest, line)?),
            "compose" => {
                for name in rest.split(',') {
                    let machine = MachineRef::parse(name).ok_or_else(|| {
                        "expected `compose <machine>, <folder>.<machine>`".to_string()
                    })?;
                    self.compose.push(machine);
                }
            }
            "always" | "eventually" => {
                let kind = if keyword == "always" {
                    PropertyKind::Always
                } else {
                    PropertyKind::Eventually
                };
                self.properties
                    .push(StateProperty::parse(kind, rest, line)?);
            }
            "bound" => self.bound = Some(parse_bound(rest)?),
            _ if text.contains("->") => self.transitions.push(Self::transition(text, line)?),
            _ => {
                return Err(
                    "expected `enum`, `table`, `initial`, `terminal`, `invariant`, `compose`, `always`, `eventually`, `bound`, or `<from> -> <to> on <event>`"
                        .to_string(),
                );
            }
        }
        Ok(())
    }

    /// Checks the block is complete and each state and event is consistent.
    pub(super) fn finish(self) -> Result<MachineBlock, Vec<SpecError>> {
        if self.compose.is_empty() {
            self.finish_machine().map(MachineBlock::Machine)
        } else {
            self.finish_composition().map(MachineBlock::Composition)
        }
    }

    /// A block with `compose`: no states of its own; properties name composed machines.
    fn finish_composition(self) -> Result<Composition, Vec<SpecError>> {
        let mut errors = Vec::new();
        let name = self.name;
        let mut error = |line: usize, message: String| {
            errors.push(SpecError {
                line,
                column: 1,
                message,
            });
        };
        let own = self.states_enum.is_some()
            || self.table.is_some()
            || self.initial.is_some()
            || !self.terminal.is_empty()
            || !self.transitions.is_empty()
            || !self.invariants.is_empty();
        if own {
            error(
                self.line,
                format!(
                    "machine `{name}` has `compose`: it cannot have `enum`, `table`, `initial`, `terminal`, transitions or `invariant`"
                ),
            );
        }
        let mut names = BTreeSet::new();
        for machine in &self.compose {
            if !names.insert(machine.name.as_str()) {
                error(
                    self.line,
                    format!("machine `{name}` composes `{}` twice", machine.name),
                );
            }
        }
        for property in &self.properties {
            for atom in property.any.iter().flatten() {
                if !names.contains(atom.machine.as_str()) {
                    error(
                        property.line,
                        format!(
                            "`{}` names `{}`, which machine `{name}` does not compose",
                            property.statement(),
                            atom.machine
                        ),
                    );
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Composition {
            name,
            line: self.line,
            machines: self.compose,
            properties: self.properties,
            bound: self.bound,
        })
    }

    fn finish_machine(self) -> Result<Machine, Vec<SpecError>> {
        let mut errors = Vec::new();
        let at = self.line;
        let mut error = |line: usize, message: String| {
            errors.push(SpecError {
                line,
                column: 1,
                message,
            });
        };
        let name = self.name;
        let (states_enum, table, initial) = (self.states_enum, self.table, self.initial);
        for (present, needed, hint) in [
            (states_enum.is_some(), "enum", "enum <folder>.<symbol>"),
            (table.is_some(), "table", "table <folder>.<symbol>"),
            (initial.is_some(), "initial", "initial <state>"),
            (!self.terminal.is_empty(), "terminal", "terminal <state>"),
            (
                !self.transitions.is_empty(),
                "transitions",
                "<from> -> <to> on <event>",
            ),
        ] {
            if !present {
                error(
                    at,
                    format!("machine `{name}` needs `{needed}`: add `{hint}`"),
                );
            }
        }
        let mut seen = BTreeSet::new();
        for transition in &self.transitions {
            if !seen.insert((transition.from.clone(), transition.event.clone())) {
                error(
                    transition.line,
                    format!(
                        "`{}` already has event `{}`: a machine must be deterministic",
                        transition.from, transition.event
                    ),
                );
            }
        }
        if let Some(property) = self.properties.first() {
            error(
                property.line,
                format!(
                    "`always`, `eventually` and `bound` need `compose`: machine `{name}` composes nothing"
                ),
            );
        } else if self.bound.is_some() {
            error(
                at,
                format!(
                    "`always`, `eventually` and `bound` need `compose`: machine `{name}` composes nothing"
                ),
            );
        }
        let known = known_states(initial.as_deref(), &self.terminal, &self.transitions);
        for invariant in &self.invariants {
            let names = [
                Some(&invariant.from),
                Some(&invariant.to),
                invariant.via.as_ref(),
            ];
            for state in names.into_iter().flatten() {
                if !known.contains(state.as_str()) {
                    error(
                        invariant.line,
                        format!("invariant names unknown state `{state}` of machine `{name}`"),
                    );
                }
            }
        }
        let (Some(states_enum), Some(table), Some(initial), true) =
            (states_enum, table, initial, errors.is_empty())
        else {
            return Err(errors);
        };
        Ok(Machine {
            name,
            line: at,
            states_enum,
            table,
            initial,
            terminal: self.terminal,
            transitions: self.transitions,
            invariants: self.invariants,
        })
    }

    /// `<folder>.<symbol>`; the symbol is required.
    fn symbol(text: &str, keyword: &str) -> Result<Endpoint, String> {
        match SpecParser::endpoint(text) {
            Some(endpoint) if endpoint.symbol.is_some() => Ok(endpoint),
            _ => Err(format!("expected `{keyword} <folder>.<symbol>`")),
        }
    }

    fn state(text: &str) -> Result<String, String> {
        if SpecParser::is_name(text) {
            Ok(text.to_string())
        } else {
            Err("expected a state name (letters, digits, `_`, `-`)".to_string())
        }
    }

    fn transition(text: &str, line: usize) -> Result<Transition, String> {
        const USAGE: &str = "expected `<from> -> <to> on <event>`";
        let (from, rest) = text.split_once("->").ok_or_else(|| USAGE.to_string())?;
        let (to, event) = rest.split_once(" on ").ok_or_else(|| USAGE.to_string())?;
        Ok(Transition {
            from: Self::state(from.trim()).map_err(|_| USAGE.to_string())?,
            to: Self::state(to.trim()).map_err(|_| USAGE.to_string())?,
            event: Self::state(event.trim()).map_err(|_| USAGE.to_string())?,
            line,
        })
    }

    /// `<from> -> <to> via <state>` or `never <from> -> <to>`.
    fn invariant(text: &str, line: usize) -> Result<Invariant, String> {
        const USAGE: &str =
            "expected `invariant <from> -> <to> via <state>` or `invariant never <from> -> <to>`";
        let usage = || USAGE.to_string();
        let (never, text) = match text.strip_prefix("never ") {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (from, rest) = text.split_once("->").ok_or_else(usage)?;
        let (to, via) = match rest.split_once(" via ") {
            Some((to, via)) if !never => (to, Some(Self::state(via.trim()).map_err(|_| usage())?)),
            Some(_) => return Err(usage()),
            None if never => (rest, None),
            None => return Err(usage()),
        };
        Ok(Invariant {
            from: Self::state(from.trim()).map_err(|_| usage())?,
            to: Self::state(to.trim()).map_err(|_| usage())?,
            via,
            line,
        })
    }
}
