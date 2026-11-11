//! The spec diff of a machine's `var`s, guards and updates (#692). A smaller range or a
//! guard that lets fewer values through tightens; a wider range, a looser guard, a new
//! initial value or changed updates weaken (an update can move a value anywhere in range).

use std::collections::{BTreeMap, BTreeSet};

use super::vars::{guard_holds, valuations};
use super::{Machine, MachineVar, Spec, SpecDiff, Transition, VarUpdate};

impl SpecDiff {
    /// The `var`s, guards and updates of each machine that both versions have.
    pub(super) fn machine_vars(&mut self, old: &Spec, new: &Spec) {
        for machine in &new.machines {
            if let Some(before) = old.machines.iter().find(|m| m.name == machine.name) {
                self.vars(before, machine);
                self.guards_and_updates(before, machine);
            }
        }
    }

    fn vars(&mut self, old: &Machine, new: &Machine) {
        let name = &new.name;
        for var in &new.vars {
            let line = format!("machine {name}: var {} {}", var.name, var.range());
            let Some(before) = old.vars.iter().find(|v| v.name == var.name) else {
                self.tightens.push(format!("adds `{line}`"));
                continue;
            };
            if (var.min, var.max) != (before.min, before.max) {
                let line = format!("{line} (was {})", before.range());
                if before.min <= var.min && var.max <= before.max {
                    self.tightens.push(line);
                } else {
                    self.weakens.push(line);
                }
            }
            if var.initial != before.initial {
                self.weakens.push(format!(
                    "machine {name}: var {} = {} (was {})",
                    var.name, var.initial, before.initial
                ));
            }
        }
        for var in old
            .vars
            .iter()
            .filter(|v| !new.vars.iter().any(|n| n.name == v.name))
        {
            self.weakens.push(format!(
                "removes `machine {name}: var {} {}`",
                var.name,
                var.range()
            ));
        }
    }

    /// Per `<from> -> <to> on <event>` in both versions: the values its guards let through,
    /// and its updates.
    fn guards_and_updates(&mut self, old: &Machine, new: &Machine) {
        let shapes = |m: &'_ Machine| {
            let mut out: BTreeMap<(String, String, String), Vec<Transition>> = BTreeMap::new();
            for t in &m.transitions {
                let key = (t.from.clone(), t.event.clone(), t.to.clone());
                out.entry(key).or_default().push(t.clone());
            }
            out
        };
        let (before, after) = (shapes(old), shapes(new));
        for (key, now) in &after {
            let Some(was) = before.get(key) else {
                continue;
            };
            let (from, event, to) = key;
            let shape = format!("machine {}: {from} -> {to} on {event}", new.name);
            let line = format!(
                "{shape} {} (was {})",
                Self::guards_text(now),
                Self::guards_text(was)
            );
            match Self::guard_change(old, new, was, now) {
                Some(Change::Fewer) => self.tightens.push(line),
                Some(Change::More) => self.weakens.push(line),
                None => {}
            }
            let updates = |ts: &[Transition]| -> Vec<String> {
                let all: BTreeSet<String> = ts
                    .iter()
                    .flat_map(|t| t.updates.iter().map(VarUpdate::text))
                    .collect();
                all.into_iter().collect()
            };
            let (was, now) = (updates(was), updates(now));
            if was != now {
                let text = |u: &[String]| {
                    if u.is_empty() {
                        "no update".to_string()
                    } else {
                        format!("/ {}", u.join(", "))
                    }
                };
                self.weakens
                    .push(format!("{shape} {} (was {})", text(&now), text(&was)));
            }
        }
    }

    /// `[<guard>]` of each transition, joined by `or`; `no guard` when one has none.
    fn guards_text(ts: &[Transition]) -> String {
        if ts.iter().any(|t| t.guard.is_empty()) {
            return "no guard".to_string();
        }
        let all: Vec<String> = ts
            .iter()
            .map(|t| {
                let tests: Vec<String> = t.guard.iter().map(super::VarTest::text).collect();
                format!("[{}]", tests.join(" and "))
            })
            .collect();
        all.join(" or ")
    }

    /// Whether the new guards of one shape let more or fewer values through; `None` when
    /// they let the same through. Too many values to compare counts as more.
    fn guard_change(
        old: &Machine,
        new: &Machine,
        was: &[Transition],
        now: &[Transition],
    ) -> Option<Change> {
        let read: BTreeSet<&str> = was
            .iter()
            .chain(now)
            .flat_map(|t| t.guard.iter().map(|g| g.var.as_str()))
            .collect();
        let range = |name: &str| {
            let find = |m: &Machine| m.vars.iter().find(|v| v.name == name).cloned();
            match (find(old), find(new)) {
                (Some(a), Some(b)) => Some((a.min.min(b.min), a.max.max(b.max))),
                (Some(v), None) | (None, Some(v)) => Some((v.min, v.max)),
                (None, None) => None,
            }
        };
        let domain: Option<Vec<(&str, i32, i32)>> = read
            .iter()
            .map(|name| range(name).map(|(min, max)| (*name, min, max)))
            .collect();
        let lets = |ts: &[Transition], v: &BTreeMap<&str, i64>| {
            ts.iter().any(|t| guard_holds(&t.guard, v))
        };
        let Some(all) = domain.and_then(|d| valuations(&d, MachineVar::MAX_VALUES)) else {
            let text =
                |ts: &[Transition]| -> Vec<String> { ts.iter().map(Transition::effects).collect() };
            return (text(was) != text(now)).then_some(Change::More);
        };
        if all.iter().any(|v| lets(now, v) && !lets(was, v)) {
            Some(Change::More)
        } else if all.iter().any(|v| lets(was, v) && !lets(now, v)) {
            Some(Change::Fewer)
        } else {
            None
        }
    }
}

/// How a guard changed.
enum Change {
    Fewer,
    More,
}

#[cfg(test)]
mod tests {
    use crate::spec::{SpecDiff, SpecParser};

    fn machine(vars: &str, transitions: &str) -> crate::spec::Spec {
        let text = format!(
            "component a\nmachine m\n  enum a.P\n  table a.T\n{vars}  initial a\n  terminal d\n{transitions}"
        );
        SpecParser::parse_dsl(&text, "a").unwrap()
    }

    #[test]
    fn a_stricter_guard_or_a_smaller_range_tightens() {
        let old = machine(
            "  var n 0..3\n",
            "  a -> b on e [n < 3] / n += 1\n  b -> a on f\n  a -> d on g\n",
        );
        let new = machine(
            "  var n 0..2\n",
            "  a -> b on e [n < 2] / n += 1\n  b -> a on f\n  a -> d on g [n == 2]\n",
        );
        let diff = SpecDiff::between(Some(&old), &new);
        assert_eq!(
            diff.tightens,
            [
                "machine m: var n 0..2 (was 0..3)",
                "machine m: a -> b on e [n < 2] (was [n < 3])",
                "machine m: a -> d on g [n == 2] (was no guard)",
            ]
        );
        assert!(diff.weakens.is_empty(), "{:?}", diff.weakens);
        let back = SpecDiff::between(Some(&new), &old);
        assert_eq!(
            back.weakens,
            [
                "machine m: var n 0..3 (was 0..2)",
                "machine m: a -> b on e [n < 3] (was [n < 2])",
                "machine m: a -> d on g no guard (was [n == 2])",
            ]
        );
    }

    #[test]
    fn a_new_update_or_initial_value_weakens_and_the_same_guard_is_no_change() {
        let old = machine("  var n 0..3\n", "  a -> d on g [n <= 1]\n");
        let new = machine("  var n 0..3 = 1\n", "  a -> d on g [n < 2] / n = 0\n");
        let diff = SpecDiff::between(Some(&old), &new);
        assert!(diff.tightens.is_empty(), "{:?}", diff.tightens);
        assert_eq!(
            diff.weakens,
            [
                "machine m: var n = 1 (was 0)",
                "machine m: a -> d on g / n = 0 (was no update)",
            ]
        );
    }
}
