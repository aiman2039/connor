//! HTTP wire contract: JSON Schema snapshots of the request and reply types of an HTTP
//! API, and the breaking changes between a snapshot and the current code (#689).
//!
//! The current schema is read from TypeScript type declarations (`export type X = …;`),
//! such as the `ts-rs` files `cargo test` keeps in sync with the Rust types
//! (`apps/frontend/src/api/generated-*.ts` in this repo). Only the source text is read:
//! no project code runs. [`WIRE_FILE`] holds the approved snapshot and where its types
//! come from (`sources`, file globs) and which types are request bodies (`requests`,
//! name patterns; every type a request body reaches is a request type too).
//!
//! A change is breaking ([`Bump::Major`]) when a client built against the snapshot can
//! fail: for a reply (the server writes, an old client reads) a removed field, a field
//! that became optional or nullable, a new enum value or union variant; for a request
//! (an old client writes, the server reads) a new required field, a field that became
//! required or non-nullable, a removed enum value or union variant. A changed type, a
//! removed type, and anything on a type used both ways in a way that breaks either side
//! are breaking too; the rest is [`Bump::Minor`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::Bump;
use crate::error::BackendError;

/// The approved wire snapshot, at the repo root.
pub const WIRE_FILE: &str = "connor-wire.json";

/// The snapshot format version (`x-connor.v`).
pub const WIRE_VERSION: u32 = 1;

const SCHEMA_DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// A type on the wire: the subset of JSON Schema that `ts-rs` declarations need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireType {
    /// Any value (`unknown`, `any`): `{}`.
    Any,
    /// `string`, `number` or `boolean`.
    Prim(String),
    Null,
    /// A string literal.
    Const(String),
    /// Another named type.
    Ref(String),
    Array(Box<WireType>),
    Tuple(Vec<WireType>),
    /// An object with any keys: `Record<string, T>`, `{ [key in string]?: T }`.
    Map(Box<WireType>),
    Object(WireObject),
    AnyOf(Vec<WireType>),
    AllOf(Vec<WireType>),
    /// TypeScript Connor does not model, compared as text.
    Other(String),
}

/// An object with named fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireObject {
    pub properties: BTreeMap<String, WireType>,
    pub required: BTreeSet<String>,
}

/// Who writes a type: the client (request), the server (reply), or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Request,
    Reply,
    Both,
}

impl Direction {
    pub fn name(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Reply => "reply",
            Self::Both => "both",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "request" => Some(Self::Request),
            "reply" => Some(Self::Reply),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub(crate) fn join(self, other: Self) -> Self {
        if self == other { self } else { Self::Both }
    }
}

/// One named type of the snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireDef {
    pub direction: Direction,
    pub schema: WireType,
}

/// The wire schema: the content of [`WIRE_FILE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireSnapshot {
    /// Repo-relative file globs (`*` in the file name only) of the declarations.
    pub sources: Vec<String>,
    /// Name patterns (`*` matches any text) of the request body types.
    pub requests: Vec<String>,
    pub defs: BTreeMap<String, WireDef>,
}

/// One difference between the snapshot and the current schema.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WireChange {
    /// `Type`, `Type.field`, `Type.field[]` (array items), `Type.field{}` (map values),
    /// `Type[kind=write]` (a tagged union variant).
    pub path: String,
    pub direction: Direction,
    pub bump: Bump,
    pub change: String,
}

pub struct WireHelpers;

impl WireHelpers {
    /// The snapshot in `workspace_root`; `None` when there is no [`WIRE_FILE`].
    pub fn read(workspace_root: &Path) -> Result<Option<WireSnapshot>, BackendError> {
        let path = workspace_root.join(WIRE_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(&path).map_err(|source| BackendError::Io {
            path: WIRE_FILE.to_string(),
            source,
        })?;
        let value: Value = serde_json::from_str(&raw).map_err(|err| Self::bad(err.to_string()))?;
        Self::from_json(&value).map(Some)
    }

    /// Writes `snapshot` to [`WIRE_FILE`]: pretty JSON, keys sorted, final newline.
    pub fn write(workspace_root: &Path, snapshot: &WireSnapshot) -> Result<(), BackendError> {
        let text = serde_json::to_string_pretty(&Self::to_json(snapshot))
            .map_err(|err| Self::bad(err.to_string()))?;
        std::fs::write(workspace_root.join(WIRE_FILE), text + "\n").map_err(|source| {
            BackendError::Io {
                path: WIRE_FILE.to_string(),
                source,
            }
        })
    }

    /// The current schema of the declarations that `sources` names, with each type's
    /// direction from `requests`. Reads files only.
    pub fn current(
        workspace_root: &Path,
        sources: &[String],
        requests: &[String],
    ) -> Result<WireSnapshot, BackendError> {
        let mut types: BTreeMap<String, WireType> = BTreeMap::new();
        for file in Self::source_files(workspace_root, sources)? {
            let text = std::fs::read_to_string(workspace_root.join(&file)).map_err(|source| {
                BackendError::Io {
                    path: file.clone(),
                    source,
                }
            })?;
            for (name, schema) in super::wire_parse::WireParser::declarations(&text) {
                types.entry(name).or_insert(schema);
            }
        }
        Ok(WireSnapshot {
            sources: sources.to_vec(),
            requests: requests.to_vec(),
            defs: Self::with_directions(types, requests),
        })
    }

    /// Changes from `snapshot` to `current`, sorted by path. A type's direction is the
    /// one it has in either schema (both when they differ).
    pub fn diff(snapshot: &WireSnapshot, current: &WireSnapshot) -> Vec<WireChange> {
        super::wire_diff::WireDiff::run(snapshot, current)
    }

    /// The highest bump of `changes`; `None` when there are none.
    pub fn bump(changes: &[WireChange]) -> Option<Bump> {
        changes.iter().map(|c| c.bump).max()
    }

    /// Repo-relative files matching `sources`, sorted. A glob may hold `*` in its file
    /// name only and must stay inside the repo.
    fn source_files(root: &Path, sources: &[String]) -> Result<Vec<String>, BackendError> {
        let mut files = BTreeSet::new();
        for glob in sources {
            let path = Path::new(glob);
            if path.is_absolute()
                || path
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Err(Self::bad(format!(
                    "source `{glob}` must be a path inside the repo"
                )));
            }
            let (dir, pattern) = glob.rsplit_once('/').unwrap_or(("", glob.as_str()));
            if dir.contains('*') {
                return Err(Self::bad(format!(
                    "source `{glob}`: `*` is allowed in the file name only"
                )));
            }
            let entries = std::fs::read_dir(root.join(dir)).map_err(|source| BackendError::Io {
                path: glob.clone(),
                source,
            })?;
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if entry.path().is_file() && Self::matches(pattern, &name) {
                    files.insert(if dir.is_empty() {
                        name
                    } else {
                        format!("{dir}/{name}")
                    });
                }
            }
        }
        Ok(files.into_iter().collect())
    }

    /// `*` matches any text (also none); every other character matches itself.
    pub(crate) fn matches(pattern: &str, text: &str) -> bool {
        let mut parts = pattern.split('*');
        let first = parts.next().unwrap_or_default();
        let Some(mut rest) = text.strip_prefix(first) else {
            return false;
        };
        let parts: Vec<&str> = parts.collect();
        let Some((last, middle)) = parts.split_last() else {
            return rest.is_empty();
        };
        for part in middle {
            match rest.find(part) {
                Some(at) => rest = &rest[at + part.len()..],
                None => return false,
            }
        }
        rest.len() >= last.len() && rest.ends_with(last)
    }

    /// Request types: the request bodies and every type they reach. Reply types: the
    /// other types and every type they reach.
    pub(crate) fn with_directions(
        types: BTreeMap<String, WireType>,
        requests: &[String],
    ) -> BTreeMap<String, WireDef> {
        let roots: Vec<&String> = types
            .keys()
            .filter(|name| requests.iter().any(|p| Self::matches(p, name)))
            .collect();
        let request = Self::reach(&types, roots);
        let reply = Self::reach(
            &types,
            types
                .keys()
                .filter(|name| !request.contains(*name))
                .collect(),
        );
        types
            .into_iter()
            .map(|(name, schema)| {
                let direction = match (request.contains(&name), reply.contains(&name)) {
                    (true, true) => Direction::Both,
                    (true, false) => Direction::Request,
                    _ => Direction::Reply,
                };
                (name, WireDef { direction, schema })
            })
            .collect()
    }

    fn reach(types: &BTreeMap<String, WireType>, roots: Vec<&String>) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut todo: Vec<String> = roots.into_iter().cloned().collect();
        while let Some(name) = todo.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(schema) = types.get(&name) {
                schema.refs(&mut todo);
            }
        }
        seen
    }

    fn bad(reason: String) -> BackendError {
        BackendError::Jsonc {
            path: WIRE_FILE.to_string(),
            reason,
        }
    }

    fn to_json(snapshot: &WireSnapshot) -> Value {
        let defs: Map<String, Value> = snapshot
            .defs
            .iter()
            .map(|(name, def)| {
                let mut schema = def.schema.to_json();
                if let Value::Object(map) = &mut schema {
                    map.insert("x-direction".into(), def.direction.name().into());
                }
                (name.clone(), schema)
            })
            .collect();
        json!({
            "$schema": SCHEMA_DIALECT,
            "x-connor": {
                "v": WIRE_VERSION,
                "sources": snapshot.sources,
                "requests": snapshot.requests,
            },
            "$defs": defs,
        })
    }

    fn from_json(value: &Value) -> Result<WireSnapshot, BackendError> {
        let meta = &value["x-connor"];
        if meta["v"].as_u64() != Some(u64::from(WIRE_VERSION)) {
            return Err(Self::bad(format!(
                "unsupported version {}; expected {WIRE_VERSION}",
                meta["v"]
            )));
        }
        let strings = |key: &str| -> Vec<String> {
            meta[key]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut defs = BTreeMap::new();
        for (name, schema) in value["$defs"].as_object().into_iter().flatten() {
            let direction = schema["x-direction"]
                .as_str()
                .and_then(Direction::parse)
                .ok_or_else(|| Self::bad(format!("$defs.{name}: no valid x-direction")))?;
            let schema = WireType::from_json(schema)
                .ok_or_else(|| Self::bad(format!("$defs.{name}: unsupported schema")))?;
            defs.insert(name.clone(), WireDef { direction, schema });
        }
        Ok(WireSnapshot {
            sources: strings("sources"),
            requests: strings("requests"),
            defs,
        })
    }
}

impl WireType {
    /// The names of the types this one refers to.
    fn refs(&self, out: &mut Vec<String>) {
        match self {
            Self::Ref(name) => out.push(name.clone()),
            Self::Array(item) | Self::Map(item) => item.refs(out),
            Self::Tuple(list) | Self::AnyOf(list) | Self::AllOf(list) => {
                for t in list {
                    t.refs(out);
                }
            }
            Self::Object(object) => object.properties.values().for_each(|t| t.refs(out)),
            Self::Any | Self::Prim(_) | Self::Null | Self::Const(_) | Self::Other(_) => {}
        }
    }

    /// The type as JSON Schema; a union of string literals is an `enum`.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Any => json!({}),
            Self::Prim(name) => json!({ "type": name }),
            Self::Null => json!({ "type": "null" }),
            Self::Const(text) => json!({ "const": text }),
            Self::Ref(name) => json!({ "$ref": format!("#/$defs/{name}") }),
            Self::Array(item) => json!({ "type": "array", "items": item.to_json() }),
            Self::Tuple(list) => json!({
                "type": "array",
                "prefixItems": list.iter().map(Self::to_json).collect::<Vec<_>>(),
                "items": false,
            }),
            Self::Map(value) => {
                json!({ "type": "object", "additionalProperties": value.to_json() })
            }
            Self::Object(object) => {
                let properties: Map<String, Value> = object
                    .properties
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_json()))
                    .collect();
                json!({
                    "type": "object",
                    "properties": properties,
                    "required": object.required,
                })
            }
            Self::AnyOf(list) => {
                let values: Option<Vec<&String>> = list
                    .iter()
                    .map(|t| match t {
                        Self::Const(text) => Some(text),
                        _ => None,
                    })
                    .collect();
                match values {
                    Some(values) => json!({ "enum": values }),
                    None => json!({ "anyOf": list.iter().map(Self::to_json).collect::<Vec<_>>() }),
                }
            }
            Self::AllOf(list) => {
                json!({ "allOf": list.iter().map(Self::to_json).collect::<Vec<_>>() })
            }
            Self::Other(text) => json!({ "x-ts": text }),
        }
    }

    /// The inverse of [`WireType::to_json`]; `None` for a schema it does not write.
    pub fn from_json(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let list = |key: &str| -> Option<Vec<Self>> {
            map.get(key)?
                .as_array()?
                .iter()
                .map(Self::from_json)
                .collect()
        };
        if let Some(text) = map.get("x-ts") {
            return Some(Self::Other(text.as_str()?.to_string()));
        }
        if let Some(target) = map.get("$ref") {
            let name = target.as_str()?.strip_prefix("#/$defs/")?;
            return Some(Self::Ref(name.to_string()));
        }
        if let Some(text) = map.get("const") {
            return Some(Self::Const(text.as_str()?.to_string()));
        }
        if let Some(values) = map.get("enum") {
            let values = values.as_array()?;
            return values
                .iter()
                .map(|v| v.as_str().map(|s| Self::Const(s.to_string())))
                .collect::<Option<Vec<_>>>()
                .map(Self::AnyOf);
        }
        if map.contains_key("anyOf") {
            return list("anyOf").map(Self::AnyOf);
        }
        if map.contains_key("allOf") {
            return list("allOf").map(Self::AllOf);
        }
        match map.get("type").and_then(Value::as_str) {
            None => Some(Self::Any),
            Some("null") => Some(Self::Null),
            Some("array") if map.contains_key("prefixItems") => {
                list("prefixItems").map(Self::Tuple)
            }
            Some("array") => Some(Self::Array(Box::new(Self::from_json(map.get("items")?)?))),
            Some("object") if map.contains_key("additionalProperties") => Some(Self::Map(
                Box::new(Self::from_json(map.get("additionalProperties")?)?),
            )),
            Some("object") => {
                let mut object = WireObject::default();
                for (key, schema) in map.get("properties")?.as_object()? {
                    object
                        .properties
                        .insert(key.clone(), Self::from_json(schema)?);
                }
                for key in map.get("required")?.as_array()? {
                    object.required.insert(key.as_str()?.to_string());
                }
                Some(Self::Object(object))
            }
            Some(name) => Some(Self::Prim(name.to_string())),
        }
    }
}
