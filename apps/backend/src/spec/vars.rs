//! Bounded variables of a `machine` block (#692): `var <name> <min>..<max> [= <initial>]`,
//! guards `[<var> <op> <n> and …]` and updates `/ <var> = | += | -= <n>, …` on
//! transitions. Every variable has a finite range, so the composed states stay finite.

use std::collections::BTreeMap;

use super::parser::SpecParser;
use super::{CompareOp, MachineVar, Transition, UpdateOp, VarTest, VarUpdate};

impl MachineVar {
    /// The most values the variables of one machine may give together.
    pub const MAX_VALUES: u64 = 1_000_000;

    /// `<name> <min>..<max> [= <initial>]` after `var`; `initial` defaults to `min`.
    pub(super) fn parse(text: &str, line: usize) -> Result<Self, String> {
        const USAGE: &str = "expected `var <name> <min>..<max>` or `var <name> <min>..<max> = <initial>`, with integers";
        let usage = || USAGE.to_string();
        let (head, initial) = match text.split_once('=') {
            Some((head, initial)) => (head, Some(int(initial).ok_or_else(usage)?)),
            None => (text, None),
        };
        let (name, range) = head
            .trim()
            .split_once(char::is_whitespace)
            .ok_or_else(usage)?;
        let (min, max) = range.trim().split_once("..").ok_or_else(usage)?;
        let (min, max) = (int(min).ok_or_else(usage)?, int(max).ok_or_else(usage)?);
        if !SpecParser::is_name(name) {
            return Err(usage());
        }
        if min > max {
            return Err(format!("`var {name}`: {min} is above {max}"));
        }
        let initial = initial.unwrap_or(min);
        if !(min..=max).contains(&initial) {
            return Err(format!(
                "`var {name}`: the initial value {initial} is not in {min}..{max}"
            ));
        }
        Ok(Self {
            name: name.to_string(),
            min,
            max,
            initial,
            line,
        })
    }

    /// How many values the range has.
    pub fn size(&self) -> u64 {
        u64::try_from(i64::from(self.max) - i64::from(self.min) + 1).unwrap_or(0)
    }

    /// `<min>..<max>`.
    pub fn range(&self) -> String {
        format!("{}..{}", self.min, self.max)
    }
}

impl CompareOp {
    const ALL: [(&'static str, Self); 6] = [
        ("==", Self::Eq),
        ("!=", Self::Ne),
        ("<=", Self::Le),
        (">=", Self::Ge),
        ("<", Self::Lt),
        (">", Self::Gt),
    ];

    pub fn symbol(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(_, op)| *op == self)
            .map_or("?", |(s, _)| s)
    }

    pub fn holds(self, left: i64, right: i64) -> bool {
        match self {
            Self::Eq => left == right,
            Self::Ne => left != right,
            Self::Lt => left < right,
            Self::Le => left <= right,
            Self::Gt => left > right,
            Self::Ge => left >= right,
        }
    }
}

impl VarTest {
    /// `<var> <op> <n>`; spaces around the operator are optional.
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        const USAGE: &str = "expected `<var> <op> <n>` with op `==`, `!=`, `<`, `<=`, `>` or `>=`";
        let at = text
            .find(['=', '!', '<', '>'])
            .ok_or_else(|| USAGE.to_string())?;
        let (var, rest) = text.split_at(at);
        let (symbol, op) = CompareOp::ALL
            .iter()
            .find(|(s, _)| rest.starts_with(s))
            .ok_or_else(|| USAGE.to_string())?;
        let var = var.trim();
        let value = int(&rest[symbol.len()..]).ok_or_else(|| USAGE.to_string())?;
        if !SpecParser::is_name(var) {
            return Err(USAGE.to_string());
        }
        Ok(Self {
            var: var.to_string(),
            op: *op,
            value,
        })
    }

    /// True for this value of the variable.
    pub fn holds(&self, value: i64) -> bool {
        self.op.holds(value, i64::from(self.value))
    }

    /// `<var> <op> <n>`.
    pub fn text(&self) -> String {
        format!("{} {} {}", self.var, self.op.symbol(), self.value)
    }
}

impl UpdateOp {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Set => "=",
            Self::Add => "+=",
            Self::Sub => "-=",
        }
    }
}

impl VarUpdate {
    /// `<var> = <n>`, `<var> += <n>` or `<var> -= <n>`.
    fn parse(text: &str) -> Result<Self, String> {
        const USAGE: &str = "expected `<var> = <n>`, `<var> += <n>` or `<var> -= <n>`";
        let at = text.find('=').ok_or_else(|| USAGE.to_string())?;
        let (head, value) = text.split_at(at);
        let (var, op) = match head.trim_end() {
            h if h.ends_with('+') => (&h[..h.len() - 1], UpdateOp::Add),
            h if h.ends_with('-') => (&h[..h.len() - 1], UpdateOp::Sub),
            h => (h, UpdateOp::Set),
        };
        let var = var.trim();
        let value = int(&value[1..]).ok_or_else(|| USAGE.to_string())?;
        if !SpecParser::is_name(var) {
            return Err(USAGE.to_string());
        }
        Ok(Self {
            var: var.to_string(),
            op,
            value,
        })
    }

    /// The value after the update (may be out of the variable's range).
    pub fn apply(&self, value: i64) -> i64 {
        let n = i64::from(self.value);
        match self.op {
            UpdateOp::Set => n,
            UpdateOp::Add => value + n,
            UpdateOp::Sub => value - n,
        }
    }

    /// `<var> <op> <n>`.
    pub fn text(&self) -> String {
        format!("{} {} {}", self.var, self.op.symbol(), self.value)
    }
}

impl Transition {
    /// ` [<guard>] / <updates>` as written; empty without either.
    pub fn effects(&self) -> String {
        let mut out = String::new();
        if !self.guard.is_empty() {
            let tests: Vec<String> = self.guard.iter().map(VarTest::text).collect();
            out.push_str(&format!(" [{}]", tests.join(" and ")));
        }
        if !self.updates.is_empty() {
            let updates: Vec<String> = self.updates.iter().map(VarUpdate::text).collect();
            out.push_str(&format!(" / {}", updates.join(", ")));
        }
        out
    }
}

/// The parts of `<event> [<guard>] / <updates>` after ` on `.
pub(super) struct EventText {
    pub(super) event: String,
    pub(super) guard: Vec<VarTest>,
    pub(super) updates: Vec<VarUpdate>,
}

impl EventText {
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let (head, updates) = match text.split_once('/') {
            Some((head, updates)) => {
                let updates = updates
                    .split(',')
                    .map(|u| VarUpdate::parse(u.trim()))
                    .collect::<Result<Vec<_>, _>>()?;
                (head, updates)
            }
            None => (text, Vec::new()),
        };
        let (event, guard) = match head.split_once('[') {
            Some((event, guard)) => {
                let guard = guard
                    .trim_end()
                    .strip_suffix(']')
                    .ok_or_else(|| "a guard is `[<var> <op> <n> and …]`".to_string())?;
                let tests = guard
                    .split(" and ")
                    .map(|t| VarTest::parse(t.trim()))
                    .collect::<Result<Vec<_>, _>>()?;
                (event, tests)
            }
            None => (head, Vec::new()),
        };
        Ok(Self {
            event: event.trim().to_string(),
            guard,
            updates,
        })
    }
}

/// An integer that fits `i32`.
fn int(text: &str) -> Option<i32> {
    text.trim().parse().ok()
}

/// True when every test holds for `values`; a variable that is not there fails.
pub fn guard_holds(guard: &[VarTest], values: &BTreeMap<&str, i64>) -> bool {
    guard
        .iter()
        .all(|t| values.get(t.var.as_str()).is_some_and(|v| t.holds(*v)))
}

/// Every combination of values of `ranges` (`name`, `min`, `max`), or `None` when there
/// are more than `cap`.
pub fn valuations<'a>(
    ranges: &[(&'a str, i32, i32)],
    cap: u64,
) -> Option<Vec<BTreeMap<&'a str, i64>>> {
    let count = ranges.iter().try_fold(1u64, |n, (_, min, max)| {
        let size = u64::try_from(i64::from(*max) - i64::from(*min) + 1).ok()?;
        n.checked_mul(size).filter(|n| *n <= cap)
    })?;
    let mut out = Vec::with_capacity(usize::try_from(count).ok()?);
    let mut current: BTreeMap<&str, i64> = ranges
        .iter()
        .map(|(name, min, _)| (*name, i64::from(*min)))
        .collect();
    'outer: loop {
        out.push(current.clone());
        for (name, min, max) in ranges {
            let slot = current.entry(name).or_insert(i64::from(*min));
            if *slot < i64::from(*max) {
                *slot += 1;
                continue 'outer;
            }
            *slot = i64::from(*min);
        }
        break;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vars_tests_and_updates() {
        let v = MachineVar::parse("retries 0..3 = 1", 4).unwrap();
        assert_eq!((v.min, v.max, v.initial, v.size()), (0, 3, 1, 4));
        assert_eq!(MachineVar::parse("n -2..2", 1).unwrap().initial, -2);
        assert!(MachineVar::parse("n 3..1", 1).is_err());
        assert!(MachineVar::parse("n 0..3 = 9", 1).is_err());
        assert!(MachineVar::parse("n 0..x", 1).is_err());
        let t = VarTest::parse("retries<3").unwrap();
        assert_eq!(
            (t.op, t.value, t.text()),
            (CompareOp::Lt, 3, "retries < 3".to_string())
        );
        assert_eq!(VarTest::parse("a >= -1").unwrap().op, CompareOp::Ge);
        assert!(VarTest::parse("a = 1").is_err());
        let u = VarUpdate::parse("retries += 2").unwrap();
        assert_eq!((u.op, u.apply(1)), (UpdateOp::Add, 3));
        assert_eq!(VarUpdate::parse("n -= 1").unwrap().apply(0), -1);
        assert_eq!(VarUpdate::parse("n = 0").unwrap().op, UpdateOp::Set);
        let e = EventText::parse("fail [retries < 3 and n == 0] / retries += 1, n = 2").unwrap();
        assert_eq!(e.event, "fail");
        assert_eq!((e.guard.len(), e.updates.len()), (2, 2));
        assert!(EventText::parse("fail [retries < 3").is_err());
    }

    fn machine(lines: &str) -> Result<crate::spec::Machine, Vec<String>> {
        let text = format!(
            "component a\nmachine m\n  enum a.P\n  table a.T\n  initial a\n  terminal d\n{lines}"
        );
        SpecParser::parse_dsl(&text, "a")
            .map(|mut s| s.machines.remove(0))
            .map_err(|e| e.into_iter().map(|e| e.message).collect())
    }

    #[test]
    fn a_machine_block_parses_vars_guards_and_updates() {
        let m = machine(
            "  var retries 0..3\n  a -> b on fail [retries < 3] / retries += 1\n  a -> d on fail [retries >= 3]\n  b -> a on retry\n",
        )
        .unwrap();
        assert_eq!(m.vars[0].name, "retries");
        let fail = &m.transitions[0];
        assert_eq!((fail.event.as_str(), fail.to.as_str()), ("fail", "b"));
        assert_eq!(fail.effects(), " [retries < 3] / retries += 1");
        assert!(m.transitions[2].guard.is_empty());
    }

    #[test]
    fn guards_must_be_disjoint_and_name_declared_vars() {
        assert_eq!(
            machine("  var n 0..3\n  a -> b on e [n < 2]\n  a -> d on e [n > 0]\n  b -> d on f\n")
                .unwrap_err(),
            [
                "`a` already has event `e`: a machine must be deterministic; the guards of lines 8 and 9 are both true for n = 1"
            ]
        );
        assert_eq!(
            machine("  var n 0..3\n  a -> b on e [n < 2]\n  a -> d on e\n  b -> d on f\n")
                .unwrap_err(),
            [
                "`a` already has event `e`: a machine must be deterministic; give each such transition a guard"
            ]
        );
        assert_eq!(
            machine("  a -> d on e [k == 1] / j = 2\n").unwrap_err(),
            [
                "`k` is not a `var` of the machine",
                "`j` is not a `var` of the machine"
            ]
        );
        assert_eq!(
            machine("  var n 0..3\n  var n 0..1\n  a -> d on e\n").unwrap_err(),
            ["`var n` is declared twice"]
        );
        assert_eq!(
            machine("  var x 0..999\n  var y 0..9999\n  a -> d on e\n").unwrap_err(),
            ["the `var` ranges give 10000000 combinations; at most 1000000 are allowed"]
        );
        assert!(
            machine("  var n 0..3\n  a -> b on e [n < 2]\n  a -> d on e [n >= 2]\n  b -> d on f\n")
                .is_ok()
        );
    }

    #[test]
    fn valuations_enumerate_every_combination_up_to_a_cap() {
        let all = valuations(&[("a", 0, 1), ("b", 5, 7)], 100).unwrap();
        assert_eq!(all.len(), 6);
        assert!(valuations(&[("a", 0, 99), ("b", 0, 99)], 1000).is_none());
        assert_eq!(valuations(&[], 1).unwrap().len(), 1);
    }
}
