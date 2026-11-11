//! The lines of a `machine` block that composes machines (#692): `compose <m1>, <m2>`,
//! `always <expr>`, `eventually <expr>` and `bound <n>`.

use super::parser::SpecParser;
use super::{Composition, MachineRef, PropertyKind, StateAtom, StateProperty, VarTest};

impl Composition {
    /// The most states a check visits when the block has no `bound`.
    pub const DEFAULT_BOUND: usize = 100_000;
    /// The highest `bound` a block may set.
    pub const MAX_BOUND: usize = 1_000_000;

    /// The bound of this block.
    pub fn bound(&self) -> usize {
        self.bound.unwrap_or(Self::DEFAULT_BOUND)
    }
}

impl MachineRef {
    /// `<name>` or `<folder>.<name>` (root: `.<name>`).
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let last_slash = text.rfind('/').map_or(0, |i| i + 1);
        let (folder, name) = match text[last_slash..].rfind('.') {
            Some(dot) => {
                let dot = last_slash + dot;
                let folder = if dot == 0 { "." } else { &text[..dot] };
                (Some(folder.to_string()), &text[dot + 1..])
            }
            None if last_slash == 0 => (None, text),
            None => return None,
        };
        SpecParser::is_name(name).then(|| Self {
            folder,
            name: name.to_string(),
        })
    }

    /// As written in a spec.
    pub fn text(&self) -> String {
        match self.folder.as_deref() {
            Some(".") => format!(".{}", self.name),
            Some(folder) => format!("{folder}.{}", self.name),
            None => self.name.clone(),
        }
    }
}

impl StateProperty {
    /// `<expr>` after `always` or `eventually`.
    pub(super) fn parse(kind: PropertyKind, text: &str, line: usize) -> Result<Self, String> {
        const USAGE: &str = "expected `<machine>.<state>` or `<machine>.<var> <op> <n>` atoms joined by `and` / `or`, each with an optional `not`";
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut any = Vec::new();
        for group in text.split(" or ") {
            let mut all = Vec::new();
            for atom in group.split(" and ") {
                let (negated, atom) = match atom.strip_prefix("not ") {
                    Some(rest) => (true, rest),
                    None => (false, atom),
                };
                let (machine, state) = atom.split_once('.').ok_or_else(|| USAGE.to_string())?;
                let test = if state.contains(['=', '!', '<', '>']) {
                    Some(VarTest::parse(state).map_err(|_| USAGE.to_string())?)
                } else {
                    None
                };
                let state = test.as_ref().map_or(state, |t| t.var.as_str());
                if !SpecParser::is_name(machine) || !SpecParser::is_name(state) {
                    return Err(USAGE.to_string());
                }
                all.push(StateAtom {
                    machine: machine.to_string(),
                    state: state.to_string(),
                    negated,
                    test,
                });
            }
            any.push(all);
        }
        Ok(Self {
            kind,
            text,
            any,
            line,
        })
    }

    /// `always <expr>` or `eventually <expr>`.
    pub fn statement(&self) -> String {
        let keyword = match self.kind {
            PropertyKind::Always => "always",
            PropertyKind::Eventually => "eventually",
        };
        format!("{keyword} {}", self.text)
    }
}

/// `bound <n>`: 1 to [`Composition::MAX_BOUND`].
pub(super) fn parse_bound(text: &str) -> Result<usize, String> {
    match text.replace('_', "").parse::<usize>() {
        Ok(n) if (1..=Composition::MAX_BOUND).contains(&n) => Ok(n),
        _ => Err(format!(
            "expected `bound <n>` with n from 1 to {}",
            Composition::MAX_BOUND
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    fn errors(text: &str) -> Vec<String> {
        SpecParser::parse_dsl(&format!("component a\n{text}"), "a")
            .unwrap_err()
            .into_iter()
            .map(|e| e.message)
            .collect()
    }

    #[test]
    fn a_compose_block_is_a_composition_not_a_machine() {
        let text = "component a\nmachine s\n  compose run, apps/cli.cli\n  always not run.done or cli.idle\n  eventually run.done\n  bound 5000\n";
        let spec = SpecParser::parse_dsl(text, "a").unwrap();
        assert!(spec.machines.is_empty());
        let c = &spec.compositions[0];
        assert_eq!((c.name.as_str(), c.line, c.bound()), ("s", 2, 5000));
        assert_eq!(c.machines[1].text(), "apps/cli.cli");
        assert_eq!(c.properties[1].kind, PropertyKind::Eventually);
        assert_eq!(c.properties[0].line, 4);
    }

    #[test]
    fn composition_errors() {
        assert_eq!(
            errors("machine s\n  compose m\n  initial i\n"),
            [
                "machine `s` has `compose`: it cannot have `enum`, `table`, `initial`, `terminal`, transitions, `invariant` or `var`"
            ]
        );
        assert_eq!(
            errors("machine s\n  compose m\n  always n.x\n"),
            ["`always n.x` names `n`, which machine `s` does not compose"]
        );
        assert_eq!(
            errors("machine s\n  compose m, m\n"),
            ["machine `s` composes `m` twice"]
        );
        let flat = errors(
            "machine m\n  enum a.E\n  table a.T\n  initial i\n  terminal d\n  i -> d on go\n  always m.i\n",
        );
        assert_eq!(
            flat,
            ["`always`, `eventually` and `bound` need `compose`: machine `m` composes nothing"]
        );
    }

    #[test]
    fn parses_machine_refs() {
        let local = MachineRef::parse("run").unwrap();
        assert_eq!((local.folder, local.name.as_str()), (None, "run"));
        let other = MachineRef::parse("apps/cli.cli_run").unwrap();
        assert_eq!(other.folder.as_deref(), Some("apps/cli"));
        assert_eq!(other.text(), "apps/cli.cli_run");
        assert_eq!(MachineRef::parse(".root_m").unwrap().text(), ".root_m");
        assert!(MachineRef::parse("apps/cli").is_none());
        assert!(MachineRef::parse("a b").is_none());
    }

    #[test]
    fn parses_an_expression_as_or_of_and() {
        let p = StateProperty::parse(PropertyKind::Always, "not a.done  and b.busy or a.idle", 3)
            .unwrap();
        assert_eq!(p.text, "not a.done and b.busy or a.idle");
        assert_eq!(p.any.len(), 2);
        assert!(p.any[0][0].negated);
        assert_eq!(p.any[0][1].state, "busy");
        assert_eq!(p.statement(), "always not a.done and b.busy or a.idle");
        assert!(StateProperty::parse(PropertyKind::Always, "done", 1).is_err());
        let v =
            StateProperty::parse(PropertyKind::Always, "not m.retries >= 3 or m.done", 1).unwrap();
        let test = v.any[0][0].test.as_ref().unwrap();
        assert_eq!(
            (v.any[0][0].state.as_str(), test.text()),
            ("retries", "retries >= 3".to_string())
        );
        assert!(v.any[1][0].test.is_none());
        assert!(StateProperty::parse(PropertyKind::Always, "m.x = 3", 1).is_err());
        assert!(StateProperty::parse(PropertyKind::Always, "a.x and", 1).is_err());
        assert_eq!(parse_bound("10_000"), Ok(10_000));
        assert!(parse_bound("0").is_err());
    }
}
