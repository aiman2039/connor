//! Breaking and additive changes between two wire schemas.

use std::collections::{BTreeMap, BTreeSet};

use super::wire::{Direction, WireChange, WireObject, WireSnapshot, WireType};
use crate::api::Bump;

/// Which way a union or a nullable type changed.
#[derive(Clone, Copy)]
enum Turn {
    /// More values are allowed now: breaks old readers (replies).
    Widen,
    /// Fewer values are allowed now: breaks old writers (requests).
    Narrow,
}

pub(crate) struct WireDiff {
    out: Vec<WireChange>,
}

impl WireDiff {
    pub(crate) fn run(old: &WireSnapshot, new: &WireSnapshot) -> Vec<WireChange> {
        let mut diff = Self { out: Vec::new() };
        let names: BTreeSet<&String> = old.defs.keys().chain(new.defs.keys()).collect();
        for name in names {
            match (old.defs.get(name), new.defs.get(name)) {
                (Some(was), Some(now)) => {
                    let direction = was.direction.join(now.direction);
                    diff.compare(name, direction, &was.schema, &now.schema);
                }
                (Some(was), None) => {
                    diff.push(name, was.direction, Bump::Major, "type removed".into());
                }
                (None, Some(now)) => {
                    diff.push(name, now.direction, Bump::Minor, "type added".into());
                }
                (None, None) => {}
            }
        }
        diff.out
            .sort_by(|a, b| a.path.cmp(&b.path).then(a.change.cmp(&b.change)));
        diff.out
    }

    fn push(&mut self, path: &str, direction: Direction, bump: Bump, change: String) {
        self.out.push(WireChange {
            path: path.to_string(),
            direction,
            bump,
            change,
        });
    }

    /// A widened type breaks replies, a narrowed one breaks requests.
    fn turn(&mut self, path: &str, direction: Direction, turn: Turn, change: String) {
        let bump = match (turn, direction) {
            (_, Direction::Both)
            | (Turn::Widen, Direction::Reply)
            | (Turn::Narrow, Direction::Request) => Bump::Major,
            _ => Bump::Minor,
        };
        self.push(path, direction, bump, change);
    }

    fn compare(&mut self, path: &str, direction: Direction, old: &WireType, new: &WireType) {
        if old == new {
            return;
        }
        let was = Members::of(old);
        let now = Members::of(new);
        for value in was.values.difference(&now.values) {
            self.turn(
                path,
                direction,
                Turn::Narrow,
                format!("enum value {value:?} removed"),
            );
        }
        for value in now.values.difference(&was.values) {
            self.turn(
                path,
                direction,
                Turn::Widen,
                format!("enum value {value:?} added"),
            );
        }
        if was.null && !now.null {
            self.turn(path, direction, Turn::Narrow, "no longer nullable".into());
        }
        if now.null && !was.null {
            self.turn(path, direction, Turn::Widen, "now nullable".into());
        }
        for (tag, old_variant) in &was.tagged {
            match now.tagged.get(tag) {
                Some(new_variant) => {
                    self.compare(
                        &format!("{path}[{tag}]"),
                        direction,
                        old_variant,
                        new_variant,
                    );
                }
                None => {
                    self.turn(
                        path,
                        direction,
                        Turn::Narrow,
                        format!("variant {tag} removed"),
                    );
                }
            }
        }
        for tag in now.tagged.keys().filter(|t| !was.tagged.contains_key(*t)) {
            self.turn(path, direction, Turn::Widen, format!("variant {tag} added"));
        }
        match (was.rest.as_slice(), now.rest.as_slice()) {
            (a, b) if a == b => {}
            ([a], [b]) => self.single(path, direction, a, b),
            ([], [_, ..]) => {
                self.turn(path, direction, Turn::Widen, "union member added".into());
            }
            ([_, ..], []) => {
                self.turn(path, direction, Turn::Narrow, "union member removed".into());
            }
            _ => self.changed(path, direction, old, new),
        }
    }

    /// Two types that are not unions.
    fn single(&mut self, path: &str, direction: Direction, old: &WireType, new: &WireType) {
        match (old, new) {
            (WireType::Object(a), WireType::Object(b)) => self.object(path, direction, a, b),
            (WireType::Array(a), WireType::Array(b)) => {
                self.compare(&format!("{path}[]"), direction, a, b);
            }
            (WireType::Map(a), WireType::Map(b)) => {
                self.compare(&format!("{path}{{}}"), direction, a, b);
            }
            (WireType::Tuple(a), WireType::Tuple(b)) | (WireType::AllOf(a), WireType::AllOf(b))
                if a.len() == b.len() =>
            {
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    self.compare(&format!("{path}[{i}]"), direction, x, y);
                }
            }
            _ => self.changed(path, direction, old, new),
        }
    }

    fn changed(&mut self, path: &str, direction: Direction, old: &WireType, new: &WireType) {
        self.push(
            path,
            direction,
            Bump::Major,
            format!("type changed: {} -> {}", old.to_json(), new.to_json()),
        );
    }

    fn object(&mut self, path: &str, direction: Direction, old: &WireObject, new: &WireObject) {
        for (key, was) in &old.properties {
            let field = format!("{path}.{key}");
            let Some(now) = new.properties.get(key) else {
                // An old client still sends it; the server ignores unknown fields.
                self.turn(&field, direction, Turn::Widen, "field removed".into());
                continue;
            };
            match (old.required.contains(key), new.required.contains(key)) {
                (true, false) => {
                    self.turn(&field, direction, Turn::Widen, "field now optional".into());
                }
                (false, true) => {
                    self.turn(&field, direction, Turn::Narrow, "field now required".into());
                }
                _ => {}
            }
            self.compare(&field, direction, was, now);
        }
        for key in new
            .properties
            .keys()
            .filter(|k| !old.properties.contains_key(*k))
        {
            let field = format!("{path}.{key}");
            if new.required.contains(key) {
                self.turn(
                    &field,
                    direction,
                    Turn::Narrow,
                    "required field added".into(),
                );
            } else {
                self.push(
                    &field,
                    direction,
                    Bump::Minor,
                    "optional field added".into(),
                );
            }
        }
    }
}

/// A type split into its union members.
struct Members<'a> {
    /// String literal members (enum values).
    values: BTreeSet<&'a str>,
    null: bool,
    /// Tagged variants: an object (or an intersection with one) with a string literal
    /// field, keyed `field=value`.
    tagged: BTreeMap<String, &'a WireType>,
    rest: Vec<&'a WireType>,
}

impl<'a> Members<'a> {
    fn of(ty: &'a WireType) -> Self {
        let list = match ty {
            WireType::AnyOf(list) => list.iter().collect(),
            other => vec![other],
        };
        let mut members = Self {
            values: BTreeSet::new(),
            null: false,
            tagged: BTreeMap::new(),
            rest: Vec::new(),
        };
        let union = list.len() > 1;
        for member in list {
            match member {
                WireType::Const(value) => {
                    members.values.insert(value);
                }
                WireType::Null => members.null = true,
                other => match Self::tag(other).filter(|_| union) {
                    Some(tag) if !members.tagged.contains_key(&tag) => {
                        members.tagged.insert(tag, other);
                    }
                    _ => members.rest.push(other),
                },
            }
        }
        members
    }

    fn tag(ty: &WireType) -> Option<String> {
        match ty {
            WireType::Object(object) => object.properties.iter().find_map(|(k, v)| match v {
                WireType::Const(value) => Some(format!("{k}={value}")),
                _ => None,
            }),
            WireType::AllOf(parts) => parts.iter().find_map(Self::tag),
            _ => None,
        }
    }
}
