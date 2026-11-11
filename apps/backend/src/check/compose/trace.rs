//! `connor trace verify` (#692): replays a `tracing` JSON-lines log against a `machine`
//! block, flat or composed. The rules are those of `connor spec replay` for the run phase:
//! each step goes on from the state before it, the table must allow it, and after a state
//! where every machine is terminal the next run starts from `initial`. A composition also
//! checks its `always` properties after each step and its `eventually` properties when a
//! run ends. The first break of each stream is reported with its line number.

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read};

use serde::Serialize;
use serde_json::Value;

use super::super::machines::MachineHelpers;
use super::{At, Atom, ComposeHelpers, Composed, Goal, Part};
use crate::spec::{Machine, MachineRef, PropertyKind, Spec};

/// The JSON field names of a log record. A name is looked up in the record's `fields`,
/// then at the top level, then in its `span`; a dotted name (`fields.kind`) is a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceFields {
    /// The machine the record is about: its name, `<folder>.<name>`, or its `enum`
    /// endpoint (`<folder>.<Enum>` or `<Enum>`). Optional with `--machine`.
    pub machine: String,
    /// The event (required): a record without it is skipped.
    pub event: String,
    /// The state before the event (optional; checked when present).
    pub from: String,
    /// The state after the event (optional; checked when present).
    pub to: String,
    /// What tells runs apart that are logged in between each other, such as a thread
    /// id (optional): each value is its own stream.
    pub instance: String,
    /// An object with the values of the machine's `var`s before the event, such as
    /// `{"retries": 1}` (optional). A key is `<var>` or `<machine>.<var>`. The first record
    /// of a stream sets the values; later ones must match the values the spec's updates
    /// give.
    pub vars: String,
}

impl Default for TraceFields {
    fn default() -> Self {
        Self {
            machine: "machine".to_string(),
            event: "event".to_string(),
            from: "from".to_string(),
            to: "to".to_string(),
            instance: "instance".to_string(),
            vars: "vars".to_string(),
        }
    }
}

impl TraceFields {
    /// Applies one `<key>=<log field>` mapping, such as `event=kind`.
    pub fn map(&mut self, mapping: &str) -> Result<(), String> {
        let (key, name) = mapping
            .split_once('=')
            .map(|(k, n)| (k.trim(), n.trim()))
            .filter(|(_, n)| !n.is_empty())
            .ok_or_else(|| format!("expected `<key>=<field>`, got `{mapping}`"))?;
        let slot = match key {
            "machine" => &mut self.machine,
            "event" => &mut self.event,
            "from" => &mut self.from,
            "to" => &mut self.to,
            "instance" => &mut self.instance,
            "vars" => &mut self.vars,
            _ => {
                return Err(format!(
                    "unknown key `{key}`: use machine, event, from, to, instance or vars"
                ));
            }
        };
        *slot = name.to_string();
        Ok(())
    }
}

/// The inputs of [`TraceVerifier::verify`].
pub struct TraceVerifyInput<'a, R: Read> {
    pub specs: &'a [Spec],
    pub reader: R,
    /// Byte cap; more data gives an error.
    pub max_bytes: u64,
    /// `<name>` or `<folder>.<name>` of a machine or a composition. `None`: each record
    /// names its machine in the `machine` field.
    pub machine: Option<&'a str>,
    pub fields: &'a TraceFields,
}

/// The first step of a stream that the spec does not allow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TraceBreak {
    /// 1-based line in the log.
    pub line: usize,
    pub message: String,
}

/// The records of one machine (and one instance), replayed in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TraceStream {
    /// `<folder>.<name>` of the machine or composition.
    pub machine: String,
    pub instance: Option<String>,
    /// Steps replayed (up to the break).
    pub steps: usize,
    /// Runs started (a run ends where every machine is terminal).
    pub runs: usize,
    pub broken: Option<TraceBreak>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TraceVerifyReport {
    pub streams: Vec<TraceStream>,
    /// Lines read.
    pub lines: usize,
    /// Lines that are not a JSON object, have no event, or are about another machine.
    pub skipped: usize,
    /// `machine` values that name no machine in the specs (their records are skipped).
    pub unknown: Vec<String>,
}

impl TraceVerifyReport {
    /// True when a stream has a break.
    pub fn failed(&self) -> bool {
        self.streams.iter().any(|s| s.broken.is_some())
    }
}

/// A machine or composition as a composed model, with the names a log may call its parts.
struct Target {
    name: String,
    model: Composed,
    /// Per part: the names a record's `machine` field may use for it.
    aliases: Vec<BTreeSet<String>>,
    always: Vec<(String, Vec<Vec<Atom>>)>,
    eventually: Vec<(String, Vec<Vec<Atom>>)>,
}

/// A stream being replayed.
struct Stream {
    target: usize,
    instance: Option<String>,
    at: At,
    met: Vec<bool>,
    steps: usize,
    runs: usize,
    broken: Option<TraceBreak>,
}

/// One record's fields, as snake_case names where they are states or events.
struct Record {
    machine: Option<String>,
    event: String,
    from: Option<String>,
    to: Option<String>,
    instance: Option<String>,
    /// `(key, value)` from the `vars` object.
    vars: Vec<(String, i64)>,
}

pub struct TraceVerifier;

impl TraceVerifier {
    /// Reads JSON lines one at a time and replays each stream.
    pub fn verify<R: Read>(input: TraceVerifyInput<'_, R>) -> Result<TraceVerifyReport, String> {
        let TraceVerifyInput {
            specs,
            reader,
            max_bytes,
            machine,
            fields,
        } = input;
        let all = Self::targets(specs)?;
        let only = machine.map(|name| Self::find(&all, name)).transpose()?;
        let mut report = TraceVerifyReport::default();
        let mut streams: Vec<Stream> = Vec::new();
        let mut index: HashMap<(usize, Option<String>), usize> = HashMap::new();
        let mut unknown = BTreeSet::new();
        let mut limited = BufReader::new(reader.take(max_bytes.saturating_add(1)));
        let mut read: u64 = 0;
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            let n = limited
                .read_until(b'\n', &mut bytes)
                .map_err(|err| format!("cannot read the log: {err}"))?;
            if n == 0 {
                break;
            }
            read += n as u64;
            if read > max_bytes {
                return Err(format!(
                    "the log is larger than {} MB",
                    max_bytes.div_ceil(1024 * 1024)
                ));
            }
            report.lines += 1;
            let line = report.lines;
            let Some(record) = Self::record(&bytes, fields) else {
                report.skipped += 1;
                continue;
            };
            let Some((target, part)) = Self::route(&all, only, &record, &mut unknown) else {
                report.skipped += 1;
                continue;
            };
            let key = (target, record.instance.clone());
            let slot = *index.entry(key).or_insert_with(|| {
                streams.push(Self::start(&all, target, record.instance.clone()));
                streams.len() - 1
            });
            if let (Some(stream), Some(t)) = (streams.get_mut(slot), all.get(target))
                && stream.broken.is_none()
            {
                stream.broken = Self::step(t, stream, &record, part)
                    .err()
                    .map(|message| TraceBreak { line, message });
            }
        }
        report.unknown = unknown.into_iter().collect();
        report.streams = streams
            .into_iter()
            .map(|s| TraceStream {
                machine: all
                    .get(s.target)
                    .map(|t| t.name.clone())
                    .unwrap_or_default(),
                instance: s.instance,
                steps: s.steps,
                runs: s.runs,
                broken: s.broken,
            })
            .collect();
        Ok(report)
    }

    /// Every flat machine and every composition of the specs.
    fn targets(specs: &[Spec]) -> Result<Vec<Target>, String> {
        let mut targets = Vec::new();
        for spec in specs {
            for machine in &spec.machines {
                targets.push(Self::target(
                    spec,
                    &machine.name,
                    &[(&spec.component, machine)],
                    &[],
                )?);
            }
            for composition in &spec.compositions {
                let mut machines = Vec::new();
                for reference in &composition.machines {
                    let owner = reference.folder.as_deref().unwrap_or(&spec.component);
                    let machine =
                        Self::machine(specs, owner, &reference.name).ok_or_else(|| {
                            format!(
                                "`{}.{}` composes `{}`, which is not a `machine` of `{owner}`",
                                spec.component,
                                composition.name,
                                reference.text()
                            )
                        })?;
                    machines.push((owner, machine));
                }
                let properties: Vec<_> = composition.properties.iter().collect();
                targets.push(Self::target(
                    spec,
                    &composition.name,
                    &machines,
                    &properties,
                )?);
            }
        }
        Ok(targets)
    }

    fn machine<'a>(specs: &'a [Spec], folder: &str, name: &str) -> Option<&'a Machine> {
        specs
            .iter()
            .filter(|s| s.component == folder)
            .flat_map(|s| &s.machines)
            .find(|m| m.name == name)
    }

    fn target(
        spec: &Spec,
        name: &str,
        machines: &[(&str, &Machine)],
        properties: &[&crate::spec::StateProperty],
    ) -> Result<Target, String> {
        let flat: Vec<&Machine> = machines.iter().map(|(_, m)| *m).collect();
        let (parts, events) = ComposeHelpers::parts(&flat);
        let mut always = Vec::new();
        let mut eventually = Vec::new();
        for property in properties {
            let atoms = ComposeHelpers::atoms(&parts, property)?;
            let entry = (property.statement(), atoms);
            match property.kind {
                PropertyKind::Always => always.push(entry),
                PropertyKind::Eventually => eventually.push(entry),
            }
        }
        let aliases = machines
            .iter()
            .map(|(folder, m)| {
                let mut names = BTreeSet::from([m.name.clone(), Self::key(folder, &m.name)]);
                names.insert(m.states_enum.text());
                if let Some(symbol) = &m.states_enum.symbol {
                    names.insert(symbol.clone());
                }
                names
            })
            .collect();
        Ok(Target {
            name: Self::key(&spec.component, name),
            model: Composed {
                parts,
                events,
                goal: Goal::Deadlock,
            },
            aliases,
            always,
            eventually,
        })
    }

    /// `<folder>.<name>` (root: `.<name>`).
    fn key(folder: &str, name: &str) -> String {
        if folder == "." {
            format!(".{name}")
        } else {
            format!("{folder}.{name}")
        }
    }

    /// The target `--machine` names.
    fn find(all: &[Target], text: &str) -> Result<usize, String> {
        let reference =
            MachineRef::parse(text).ok_or_else(|| format!("`{text}` is not a machine name"))?;
        let found: Vec<usize> = all
            .iter()
            .enumerate()
            .filter(|(_, t)| match &reference.folder {
                Some(_) => t.name == reference.text(),
                None => t.name.rsplit('.').next() == Some(reference.name.as_str()),
            })
            .map(|(i, _)| i)
            .collect();
        match found.as_slice() {
            [one] => Ok(*one),
            [] => Err(format!("no `machine` block is named `{text}`")),
            _ => Err(format!(
                "`{text}` names more than one machine; write `<folder>.{}`",
                reference.name
            )),
        }
    }

    /// The target and the part of it a record is about, or `None` to skip the record.
    fn route(
        all: &[Target],
        only: Option<usize>,
        record: &Record,
        unknown: &mut BTreeSet<String>,
    ) -> Option<(usize, Option<usize>)> {
        let single = |t: &Target| (t.aliases.len() == 1).then_some(0);
        match (only, &record.machine) {
            (Some(target), None) => Some((target, all.get(target).and_then(single))),
            (Some(target), Some(name)) => {
                let t = all.get(target)?;
                if Self::names(t, name) {
                    return Some((target, single(t)));
                }
                t.aliases
                    .iter()
                    .position(|a| a.contains(name))
                    .map(|part| (target, Some(part)))
            }
            (None, Some(name)) => {
                let flat = all.iter().position(|t| {
                    t.aliases.len() == 1 && t.aliases.iter().any(|a| a.contains(name))
                });
                let found = flat.or_else(|| all.iter().position(|t| Self::names(t, name)));
                if found.is_none() {
                    unknown.insert(name.clone());
                }
                found.map(|target| (target, all.get(target).and_then(single)))
            }
            (None, None) => None,
        }
    }

    /// True when `name` is the target's `<folder>.<name>` or its bare name.
    fn names(target: &Target, name: &str) -> bool {
        target.name == name || target.name.rsplit('.').next() == Some(name)
    }

    fn start(all: &[Target], target: usize, instance: Option<String>) -> Stream {
        let (at, met) = all.get(target).map_or_else(
            || {
                let none = At {
                    states: Vec::new(),
                    values: Vec::new(),
                };
                (none, Vec::new())
            },
            Self::initial,
        );
        Stream {
            target,
            instance,
            at,
            met,
            steps: 0,
            runs: 1,
            broken: None,
        }
    }

    fn initial(target: &Target) -> (At, Vec<bool>) {
        let at = target.model.initial();
        let met = target
            .eventually
            .iter()
            .map(|(_, any)| Composed::holds(any, &at))
            .collect();
        (at, met)
    }

    fn ended(target: &Target, at: &At) -> bool {
        target.model.terminal(at)
    }

    /// Sets (first step) or checks the values a record logs before its event.
    fn values(
        target: &Target,
        stream: &mut Stream,
        record: &Record,
        part: Option<usize>,
    ) -> Result<(), String> {
        let model = &target.model;
        for (key, value) in &record.vars {
            let unknown = || format!("`{key}` in the log is not a `var` of the machine");
            let slot = Self::slot(model, key, part).ok_or_else(unknown)?;
            let (owner, var) = model
                .parts
                .iter()
                .find_map(|p| Some((p, p.vars.get(slot.checked_sub(p.base)?)?)))
                .ok_or_else(unknown)?;
            let name = format!("{}.{}", owner.name, var.name);
            let shown = model.show(&stream.at);
            match (stream.steps, stream.at.values.get_mut(slot)) {
                (0, Some(current)) => {
                    *current = i32::try_from(*value)
                        .ok()
                        .filter(|v| (var.min..=var.max).contains(v))
                        .ok_or_else(|| {
                            format!("the log says `{name}` is {value}, out of {}", var.range())
                        })?;
                }
                (_, Some(current)) if i64::from(*current) == *value => {}
                _ => {
                    return Err(format!(
                        "the log says `{name}` was {value} before `{}`; the spec gives {shown}",
                        record.event
                    ));
                }
            }
        }
        Ok(())
    }

    /// The slot of `<machine>.<var>`, or of `<var>` in the named part (or in the one part
    /// that has it).
    fn slot(model: &Composed, key: &str, part: Option<usize>) -> Option<usize> {
        let (machine, var) = match key.split_once('.') {
            Some((machine, var)) => (Some(machine), var),
            None => (None, key),
        };
        let found: Vec<usize> = model
            .parts
            .iter()
            .enumerate()
            .filter(|(i, p)| match machine {
                Some(name) => p.name == name,
                None => part.is_none_or(|named| named == *i),
            })
            .filter_map(|(_, p)| {
                p.vars
                    .iter()
                    .position(|v| v.name == var)
                    .map(|i| p.base + i)
            })
            .collect();
        match found.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    }

    /// Replays one record; `Err` is the break.
    fn step(
        target: &Target,
        stream: &mut Stream,
        record: &Record,
        part: Option<usize>,
    ) -> Result<(), String> {
        let model = &target.model;
        let event = model
            .events
            .iter()
            .position(|e| *e == record.event)
            .ok_or_else(|| format!("event `{}` is not in the machine", record.event))?;
        let named = part.and_then(|p| model.parts.get(p).map(|q| (p, q)));
        if let (Some((p, owner)), Some(from)) = (named, &record.from) {
            let state = Self::state(owner, from)?;
            if stream.steps == 0 {
                // The log may start in the middle of a run, as in `connor spec replay`.
                if let Some(slot) = stream.at.states.get_mut(p) {
                    *slot = state;
                }
            } else if stream.at.states.get(p) != Some(&state) {
                let restarts = Self::ended(target, &stream.at)
                    && owner.initial == state
                    && !model.enabled(&stream.at, event);
                if !restarts {
                    return Err(format!(
                        "`{}` follows `{}`: the log says `{}` was in `{from}`",
                        record.event,
                        model.show(&stream.at),
                        owner.name
                    ));
                }
            }
        }
        if Self::ended(target, &stream.at) && stream.steps > 0 && !model.enabled(&stream.at, event)
        {
            let (at, met) = Self::initial(target);
            stream.at = at;
            stream.met = met;
            stream.runs += 1;
        }
        Self::values(target, stream, record, part)?;
        if !model.enabled(&stream.at, event) {
            return Err(format!(
                "`{}` cannot happen in {}",
                record.event,
                model.show(&stream.at)
            ));
        }
        stream.at = model.step(&stream.at, event)?;
        stream.steps += 1;
        if let (Some((p, owner)), Some(to)) = (named, &record.to) {
            let state = Self::state(owner, to)?;
            if stream.at.states.get(p) != Some(&state) {
                return Err(format!(
                    "`{}` leads to {}, but the log says `{}` went to `{to}`",
                    record.event,
                    model.show(&stream.at),
                    owner.name
                ));
            }
        }
        for (statement, any) in &target.always {
            if !Composed::holds(any, &stream.at) {
                return Err(format!(
                    "`{statement}` is broken after `{}`: {}",
                    record.event,
                    model.show(&stream.at)
                ));
            }
        }
        for ((statement, any), met) in target.eventually.iter().zip(&mut stream.met) {
            *met = *met || Composed::holds(any, &stream.at);
            if !*met && Self::ended(target, &stream.at) {
                return Err(format!(
                    "`{statement}` is broken: the run ended in {} without it",
                    model.show(&stream.at)
                ));
            }
        }
        Ok(())
    }

    fn state(part: &Part, name: &str) -> Result<usize, String> {
        part.states
            .iter()
            .position(|s| s == name)
            .ok_or_else(|| format!("machine `{}` has no state `{name}`", part.name))
    }

    /// The record's fields, or `None` when it is not a JSON object or has no event.
    fn record(bytes: &[u8], fields: &TraceFields) -> Option<Record> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        if !value.is_object() {
            return None;
        }
        let text = |name: &str| Self::field(&value, name);
        let name = |name: &str| text(name).map(|v| MachineHelpers::snake(&v));
        Some(Record {
            machine: text(&fields.machine),
            event: name(&fields.event)?,
            from: name(&fields.from),
            to: name(&fields.to),
            instance: text(&fields.instance),
            vars: Self::lookup(&value, &fields.vars)
                .and_then(Value::as_object)
                .map(|vars| {
                    vars.iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_i64()?)))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    /// A field as text: from `fields`, the top level, then `span`; or a dotted path.
    fn field(value: &Value, name: &str) -> Option<String> {
        let text = match Self::lookup(value, name)? {
            Value::String(s) => s.trim_matches('"').to_string(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => return None,
        };
        (!text.is_empty()).then_some(text)
    }

    /// A field from `fields`, the top level, then `span`; or a dotted path.
    fn lookup<'v>(value: &'v Value, name: &str) -> Option<&'v Value> {
        if name.contains('.') {
            name.split('.').try_fold(value, |v, key| v.get(key))
        } else {
            ["fields", "", "span"].iter().find_map(|scope| {
                let scope = if scope.is_empty() {
                    Some(value)
                } else {
                    value.get(scope)
                };
                scope.and_then(|s| s.get(name))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    const SPEC: &str = "component a\nmachine run\n  enum a.Phase\n  table a.T\n  initial idle\n  terminal ended\n  idle -> busy on send\n  busy -> ended on done\n  busy -> busy on retry\nmachine lock\n  enum a.Lock\n  table a.L\n  initial free\n  terminal free\n  free -> held on send\n  held -> free on done\nmachine both\n  compose run, lock\n  always not run.busy or lock.held\n  eventually run.ended\n";

    fn verify(log: &str, machine: Option<&str>, fields: &TraceFields) -> TraceVerifyReport {
        let specs = [SpecParser::parse_dsl(SPEC, "a").unwrap()];
        TraceVerifier::verify(TraceVerifyInput {
            specs: &specs,
            reader: log.as_bytes(),
            max_bytes: 1 << 20,
            machine,
            fields,
        })
        .unwrap()
    }

    fn breaks(report: &TraceVerifyReport) -> Vec<(usize, String)> {
        report
            .streams
            .iter()
            .filter_map(|s| s.broken.as_ref().map(|b| (b.line, b.message.clone())))
            .collect()
    }

    #[test]
    fn a_log_the_machine_allows_passes_and_a_new_run_starts_after_a_terminal_state() {
        let log = "{\"fields\":{\"machine\":\"run\",\"event\":\"Send\",\"from\":\"Idle\",\"to\":\"Busy\"}}\nnot json\n{\"fields\":{\"machine\":\"a.Phase\",\"event\":\"done\"}}\n{\"fields\":{\"machine\":\"run\",\"event\":\"send\",\"from\":\"idle\"}}\n{\"fields\":{\"message\":\"no event\"}}\n";
        let report = verify(log, None, &TraceFields::default());
        assert_eq!(report.lines, 5);
        assert_eq!(report.skipped, 2);
        assert_eq!(report.streams.len(), 1);
        let stream = &report.streams[0];
        assert_eq!(
            (stream.machine.as_str(), stream.steps, stream.runs),
            ("a.run", 3, 2)
        );
        assert!(!report.failed());
    }

    #[test]
    fn the_first_step_the_machine_does_not_allow_is_reported_with_its_line() {
        let log = "{\"machine\":\"run\",\"event\":\"send\"}\n{\"machine\":\"run\",\"event\":\"send\"}\n{\"machine\":\"run\",\"event\":\"done\"}\n";
        assert_eq!(
            breaks(&verify(log, None, &TraceFields::default())),
            [(2, "`send` cannot happen in (run.busy)".to_string())]
        );
        let jump = "{\"machine\":\"run\",\"event\":\"send\"}\n{\"machine\":\"run\",\"event\":\"retry\",\"from\":\"idle\"}\n";
        assert_eq!(
            breaks(&verify(jump, None, &TraceFields::default())),
            [(
                2,
                "`retry` follows `(run.busy)`: the log says `run` was in `idle`".to_string()
            )]
        );
        let wrong_to = "{\"machine\":\"run\",\"event\":\"send\",\"to\":\"ended\"}\n";
        assert_eq!(
            breaks(&verify(wrong_to, None, &TraceFields::default())),
            [(
                1,
                "`send` leads to (run.busy), but the log says `run` went to `ended`".to_string()
            )]
        );
        let report = verify(
            "{\"machine\":\"other\",\"event\":\"x\"}\n",
            None,
            &TraceFields::default(),
        );
        assert_eq!(report.unknown, ["other"]);
    }

    #[test]
    fn instances_are_separate_streams_and_fields_can_be_mapped() {
        let mut fields = TraceFields::default();
        fields.map("event=kind").unwrap();
        fields.map("instance=span.thread").unwrap();
        assert!(fields.map("colour=x").is_err());
        let log = "{\"kind\":\"send\",\"span\":{\"thread\":\"t1\"}}\n{\"kind\":\"send\",\"span\":{\"thread\":\"t2\"}}\n{\"kind\":\"done\",\"span\":{\"thread\":\"t1\"}}\n{\"kind\":\"done\",\"span\":{\"thread\":\"t1\"}}\n";
        let report = verify(log, Some("run"), &fields);
        assert_eq!(report.streams.len(), 2);
        assert_eq!(
            breaks(&report),
            [(4, "`done` cannot happen in (run.idle)".to_string())]
        );
    }

    #[test]
    fn a_composition_takes_shared_events_together_and_checks_its_properties() {
        let ok = "{\"event\":\"send\"}\n{\"event\":\"retry\"}\n{\"event\":\"done\"}\n";
        let report = verify(ok, Some("a.both"), &TraceFields::default());
        assert!(!report.failed(), "{report:?}");
        assert_eq!(report.streams[0].steps, 3);
        // `lock` only knows `send` and `done`: it stays `free` when the log says it held.
        let wrong =
            "{\"event\":\"send\"}\n{\"machine\":\"lock\",\"event\":\"done\",\"from\":\"free\"}\n";
        assert_eq!(
            breaks(&verify(wrong, Some("both"), &TraceFields::default())),
            [(
                2,
                "`done` follows `(run.busy, lock.held)`: the log says `lock` was in `free`"
                    .to_string()
            )]
        );
        assert!(
            TraceVerifier::verify(TraceVerifyInput {
                specs: &[SpecParser::parse_dsl(SPEC, "a").unwrap()],
                reader: "".as_bytes(),
                max_bytes: 10,
                machine: Some("nope"),
                fields: &TraceFields::default(),
            })
            .is_err()
        );
    }

    #[test]
    fn always_and_eventually_are_checked_on_the_log() {
        let spec = "component a\nmachine m\n  enum a.P\n  table a.T\n  initial a\n  terminal d\n  a -> b on p\n  a -> c on q\n  b -> d on r\n  c -> d on s\nmachine s\n  compose m\n  always not m.c\n  eventually m.b\nmachine t\n  compose m\n  eventually m.b\n";
        let specs = [SpecParser::parse_dsl(spec, "a").unwrap()];
        let run = |machine: &str, log: &str| {
            let report = TraceVerifier::verify(TraceVerifyInput {
                specs: &specs,
                reader: log.as_bytes(),
                max_bytes: 1 << 20,
                machine: Some(machine),
                fields: &TraceFields::default(),
            })
            .unwrap();
            breaks(&report)
        };
        let q = "{\"event\":\"p\"}\n{\"event\":\"r\"}\n{\"event\":\"q\"}\n{\"event\":\"s\"}\n";
        assert_eq!(
            run("s", q),
            [(3, "`always not m.c` is broken after `q`: (m.c)".to_string())]
        );
        assert_eq!(
            run("t", q),
            [(
                4,
                "`eventually m.b` is broken: the run ended in (m.d) without it".to_string()
            )]
        );
    }

    #[test]
    fn guards_are_evaluated_on_the_replayed_values_and_logged_values_are_checked() {
        let spec = "component a\nmachine retry\n  enum a.P\n  table a.T\n  var tries 0..2\n  initial running\n  terminal done, failed\n  running -> retrying on fail [tries < 2] / tries += 1\n  running -> failed on fail [tries >= 2]\n  retrying -> running on retry\n  running -> done on finish\n";
        let specs = [SpecParser::parse_dsl(spec, "a").unwrap()];
        let run = |log: &str| {
            let report = TraceVerifier::verify(TraceVerifyInput {
                specs: &specs,
                reader: log.as_bytes(),
                max_bytes: 1 << 20,
                machine: Some("retry"),
                fields: &TraceFields::default(),
            })
            .unwrap();
            breaks(&report)
        };
        let twice = "{\"event\":\"fail\"}\n{\"event\":\"retry\"}\n{\"event\":\"fail\",\"vars\":{\"tries\":1}}\n{\"event\":\"retry\"}\n";
        assert!(run(twice).is_empty());
        let third = format!("{twice}{{\"event\":\"fail\",\"to\":\"retrying\"}}\n");
        assert_eq!(
            run(&third),
            [(
                5,
                "`fail` leads to (retry.failed, retry.tries=2), but the log says `retry` went to `retrying`"
                    .to_string()
            )]
        );
        let wrong = "{\"event\":\"fail\"}\n{\"event\":\"retry\",\"vars\":{\"retry.tries\":0}}\n";
        assert_eq!(
            run(wrong),
            [(
                2,
                "the log says `retry.tries` was 0 before `retry`; the spec gives (retry.retrying, retry.tries=1)"
                    .to_string()
            )]
        );
        // A log that starts in the middle of a run sets the values from its first record.
        let middle = "{\"event\":\"fail\",\"from\":\"running\",\"to\":\"retrying\",\"vars\":{\"tries\":2}}\n";
        assert_eq!(
            run(middle),
            [(
                1,
                "`fail` leads to (retry.failed, retry.tries=2), but the log says `retry` went to `retrying`"
                    .to_string()
            )]
        );
        assert_eq!(
            run("{\"event\":\"fail\",\"vars\":{\"tries\":7}}\n"),
            [(
                1,
                "the log says `retry.tries` is 7, out of 0..2".to_string()
            )]
        );
    }
}
