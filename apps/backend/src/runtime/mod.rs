//! Runtime trace import: observed calls between components, from the JSON lines that
//! `tracing_subscriber::fmt().json().with_span_list(true)` writes.
//!
//! Each record maps to a component by its source file (`filename`, from
//! `.with_file(true)`; owner = deepest `.connor.jsonc` folder), else by its `target`
//! module path (crate → crate folder → module file). A span takes the component of its
//! `new` record (`.with_span_events(FmtSpan::NEW)`), else the component most of its own
//! events map to. Edges: parent span → child span, and enclosing span → event, when the
//! two components differ.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read};
use std::path::{Component as PathPart, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::BackendError;
use crate::scope::{META_FILE, ScopeHelpers};

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;

/// Largest trace accepted, in bytes.
pub const MAX_TRACE_BYTES: u64 = 50 * 1024 * 1024;
/// Example span names kept per edge.
const MAX_EXAMPLES: usize = 5;
/// `fields.message` of the records `FmtSpan` writes for span lifecycle steps.
const LIFECYCLE: [&str; 4] = ["new", "enter", "exit", "close"];

/// Calls observed from one component into another.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuntimeEdge {
    pub from: String,
    pub to: String,
    /// Observed calls (span starts and events across the boundary).
    pub count: u64,
    /// Up to five span names that crossed the boundary, first seen first.
    pub examples: Vec<String>,
}

/// Result of one trace import.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RuntimeReport {
    /// Sorted by `from`, then `to`.
    pub edges: Vec<RuntimeEdge>,
    /// Records whose location maps to no component.
    pub unmapped: u64,
    /// JSON records read.
    pub records: u64,
    /// Lines that are not a JSON object (skipped).
    pub skipped: u64,
}

/// Input for [`RuntimeHelpers::import`].
pub struct ImportInput<'a, R: Read> {
    pub workspace_root: &'a Path,
    pub reader: R,
    /// Byte cap; more data gives an error. Use [`MAX_TRACE_BYTES`].
    pub max_bytes: u64,
}

pub struct RuntimeHelpers;

impl RuntimeHelpers {
    /// Reads JSON lines one at a time (never the whole trace as one value).
    pub fn import<R: Read>(input: ImportInput<'_, R>) -> Result<RuntimeReport, BackendError> {
        let ImportInput {
            workspace_root,
            reader,
            max_bytes,
        } = input;
        let mut mapper = Mapper::new(workspace_root);
        let mut trace = Trace::default();
        let mut limited = BufReader::new(reader.take(max_bytes.saturating_add(1)));
        let mut read: u64 = 0;
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = limited
                .read_until(b'\n', &mut line)
                .map_err(|source| BackendError::Io {
                    path: "trace".to_string(),
                    source,
                })?;
            if n == 0 {
                break;
            }
            read += n as u64;
            if read > max_bytes {
                return Err(Self::too_large(max_bytes));
            }
            trace.push_line(&line, &mut mapper);
        }
        Ok(trace.report())
    }

    /// Imports a repo-relative trace file. Refuses paths outside the repo.
    pub fn import_path(workspace_root: &Path, rel: &str) -> Result<RuntimeReport, BackendError> {
        let path = Self::resolve_rel(workspace_root, rel)?;
        let io = |source| BackendError::Io {
            path: rel.to_string(),
            source,
        };
        let len = std::fs::metadata(&path).map_err(io)?.len();
        if len > MAX_TRACE_BYTES {
            return Err(Self::too_large(MAX_TRACE_BYTES));
        }
        let file = std::fs::File::open(&path).map_err(io)?;
        Self::import(ImportInput {
            workspace_root,
            reader: file,
            max_bytes: MAX_TRACE_BYTES,
        })
    }

    fn too_large(max_bytes: u64) -> BackendError {
        BackendError::BadRequest {
            reason: format!(
                "trace is larger than {} MB",
                max_bytes.div_ceil(1024 * 1024)
            ),
        }
    }

    fn resolve_rel(workspace_root: &Path, rel: &str) -> Result<PathBuf, BackendError> {
        let invalid = |reason: &str| BackendError::InvalidPath {
            reason: format!("`{rel}`: {reason}"),
        };
        let relative = Path::new(rel);
        if rel.trim().is_empty()
            || relative
                .components()
                .any(|c| !matches!(c, PathPart::Normal(_) | PathPart::CurDir))
        {
            return Err(invalid("use a repo-relative path without `..`"));
        }
        let path = workspace_root.join(relative);
        if !path.is_file() {
            return Err(BackendError::NotFound {
                item: rel.to_string(),
            });
        }
        let root = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.to_path_buf());
        let real = path.canonicalize().map_err(|_| invalid("cannot resolve"))?;
        if !real.starts_with(&root) {
            return Err(invalid("outside the repo"));
        }
        Ok(real)
    }
}

/// One JSON line as `tracing_subscriber`'s JSON format writes it.
#[derive(Deserialize)]
struct RawRecord {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    fields: Option<Map<String, Value>>,
    /// The current span (`with_current_span`); for a lifecycle record, the span itself.
    #[serde(default)]
    span: Option<Map<String, Value>>,
    /// Root-first span list (`with_span_list`).
    #[serde(default)]
    spans: Option<Vec<Map<String, Value>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A span was created (`FmtSpan::NEW`).
    New,
    /// enter / exit / close: location only.
    Lifecycle,
    Event,
}

/// A span instance: its name plus fields, interned.
type SpanId = usize;

struct Record {
    kind: Kind,
    /// Root-first spans; for `New`, ends with the new span.
    chain: Vec<SpanId>,
    /// Component of the record's own source location.
    owner: Option<String>,
}

#[derive(Default)]
struct Trace {
    records: Vec<Record>,
    /// Span instance key → id; `names[id]` is its span name.
    ids: HashMap<String, SpanId>,
    names: Vec<String>,
    skipped: u64,
    unmapped: u64,
}

impl Trace {
    fn push_line(&mut self, line: &[u8], mapper: &mut Mapper) {
        let text = String::from_utf8_lossy(line);
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let Ok(raw) = serde_json::from_str::<RawRecord>(text) else {
            self.skipped += 1;
            return;
        };
        let RawRecord {
            target,
            filename,
            fields,
            span,
            spans,
        } = raw;
        let message = fields
            .as_ref()
            .and_then(|f| f.get("message"))
            .and_then(Value::as_str);
        let kind = match (message, &span) {
            (Some("new"), Some(_)) => Kind::New,
            (Some(m), Some(_)) if LIFECYCLE.contains(&m) => Kind::Lifecycle,
            _ => Kind::Event,
        };
        let mut chain: Vec<SpanId> = match spans {
            Some(list) => list.iter().map(|s| self.intern(s)).collect(),
            None => span.iter().map(|s| self.intern(s)).collect(),
        };
        if kind != Kind::Event
            && let Some(own) = &span
        {
            let id = self.intern(own);
            if chain.last() != Some(&id) {
                chain.push(id);
            }
        }
        let owner = mapper.owner(filename.as_deref(), target.as_deref());
        if owner.is_none() {
            self.unmapped += 1;
        }
        self.records.push(Record { kind, chain, owner });
    }

    fn intern(&mut self, span: &Map<String, Value>) -> SpanId {
        let key = Value::Object(span.clone()).to_string();
        if let Some(id) = self.ids.get(&key) {
            return *id;
        }
        let name = span
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string();
        let id = self.names.len();
        self.names.push(name);
        self.ids.insert(key, id);
        id
    }

    fn report(&self) -> RuntimeReport {
        let span_owner = self.span_owners();
        let mut edges = EdgeCounter::default();
        let mut prev: &[SpanId] = &[];
        for record in &self.records {
            if record.kind == Kind::Lifecycle {
                continue;
            }
            let chain = record.chain.as_slice();
            let diverge = prev.iter().zip(chain).take_while(|(a, b)| a == b).count();
            // A `new` record always starts a new instance of its span.
            let first = if record.kind == Kind::New {
                diverge.min(chain.len().saturating_sub(1))
            } else {
                diverge
            };
            for i in first.max(1)..chain.len() {
                edges.add(EdgeHit {
                    from: span_owner.get(&chain[i - 1]),
                    to: span_owner.get(&chain[i]),
                    example: &self.names[chain[i]],
                });
            }
            if record.kind == Kind::Event
                && let Some(last) = chain.last()
            {
                edges.add(EdgeHit {
                    from: span_owner.get(last),
                    to: record.owner.as_ref(),
                    example: &self.names[*last],
                });
            }
            prev = chain;
        }
        RuntimeReport {
            edges: edges.into_edges(),
            unmapped: self.unmapped,
            records: self.records.len() as u64,
            skipped: self.skipped,
        }
    }

    /// Span name → component: the most common owner of its lifecycle records, else of the
    /// events directly inside it. Ties go to the first folder in sort order.
    fn span_owners(&self) -> HashMap<SpanId, String> {
        let mut strong: HashMap<&str, BTreeMap<&str, u64>> = HashMap::new();
        let mut weak: HashMap<&str, BTreeMap<&str, u64>> = HashMap::new();
        for record in &self.records {
            let (Some(owner), Some(last)) = (&record.owner, record.chain.last()) else {
                continue;
            };
            let votes = if record.kind == Kind::Event {
                &mut weak
            } else {
                &mut strong
            };
            *votes
                .entry(self.names[*last].as_str())
                .or_default()
                .entry(owner.as_str())
                .or_default() += 1;
        }
        let pick = |votes: &BTreeMap<&str, u64>| {
            votes
                .iter()
                .fold(None::<(&str, u64)>, |best, (owner, n)| match best {
                    Some((_, m)) if m >= *n => best,
                    _ => Some((owner, *n)),
                })
                .map(|(owner, _)| owner.to_string())
        };
        let mut out = HashMap::new();
        for (id, name) in self.names.iter().enumerate() {
            let owner = strong
                .get(name.as_str())
                .and_then(pick)
                .or_else(|| weak.get(name.as_str()).and_then(pick));
            if let Some(owner) = owner {
                out.insert(id, owner);
            }
        }
        out
    }
}

struct EdgeHit<'a> {
    from: Option<&'a String>,
    to: Option<&'a String>,
    example: &'a str,
}

#[derive(Default)]
struct EdgeCounter {
    edges: BTreeMap<(String, String), (u64, Vec<String>)>,
}

impl EdgeCounter {
    fn add(&mut self, hit: EdgeHit<'_>) {
        let EdgeHit { from, to, example } = hit;
        let (Some(from), Some(to)) = (from, to) else {
            return;
        };
        if from == to {
            return;
        }
        let (count, examples) = self.edges.entry((from.clone(), to.clone())).or_default();
        *count += 1;
        if examples.len() < MAX_EXAMPLES && !examples.iter().any(|e| e == example) {
            examples.push(example.to_string());
        }
    }

    fn into_edges(self) -> Vec<RuntimeEdge> {
        self.edges
            .into_iter()
            .map(|((from, to), (count, examples))| RuntimeEdge {
                from,
                to,
                count,
                examples,
            })
            .collect()
    }
}

/// Source location → component, with caches.
struct Mapper {
    root: PathBuf,
    /// Canonical root, to strip from absolute paths.
    real_root: PathBuf,
    /// Component folders, deepest first.
    components: Option<Vec<String>>,
    /// Rust crate name (`-` → `_`) → crate folder; built when a target is needed.
    crates: Option<BTreeMap<String, String>>,
    cache: HashMap<(Option<String>, Option<String>), Option<String>>,
}

impl Mapper {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            real_root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
            components: None,
            crates: None,
            cache: HashMap::new(),
        }
    }

    fn owner(&mut self, filename: Option<&str>, target: Option<&str>) -> Option<String> {
        let key = (filename.map(str::to_string), target.map(str::to_string));
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        let crate_dir = target.and_then(|t| self.crate_dir(t));
        let by_file = filename.and_then(|f| self.rel_file(f, crate_dir.as_deref()));
        let rel = by_file.or_else(|| target.and_then(|t| self.module_path(t)));
        let owner = rel.and_then(|rel| self.owner_of(&rel));
        self.cache.insert(key, owner.clone());
        owner
    }

    /// Repo-relative path of a `file!()` value: absolute under the repo, relative to the
    /// repo root (workspace builds), or relative to the target's crate folder.
    fn rel_file(&self, filename: &str, crate_dir: Option<&str>) -> Option<String> {
        let filename = filename.replace('\\', "/");
        let path = Path::new(&filename);
        if path.is_absolute() {
            let rel = path
                .strip_prefix(&self.real_root)
                .or_else(|_| path.strip_prefix(&self.root))
                .ok()?;
            return Some(rel.to_string_lossy().replace('\\', "/"));
        }
        if self.root.join(path).exists() {
            return Some(filename.trim_start_matches("./").to_string());
        }
        let dir = crate_dir?;
        let joined = if dir == "." {
            filename
        } else {
            format!("{dir}/{filename}")
        };
        self.root.join(&joined).exists().then_some(joined)
    }

    /// `my_crate::a::b` → the longest existing `src/a/b.rs`, `src/a/b/mod.rs` or
    /// `src/a/b/` in the crate folder, else the crate folder.
    fn module_path(&mut self, target: &str) -> Option<String> {
        let dir = self.crate_dir(target)?;
        let prefix = if dir == "." {
            String::new()
        } else {
            format!("{dir}/")
        };
        let modules: Vec<&str> = target.split("::").skip(1).collect();
        for len in (1..=modules.len()).rev() {
            let base = format!("{prefix}src/{}", modules[..len].join("/"));
            for candidate in [format!("{base}.rs"), format!("{base}/mod.rs"), base.clone()] {
                if self.root.join(&candidate).exists() {
                    return Some(candidate);
                }
            }
        }
        Some(format!("{prefix}Cargo.toml"))
    }

    fn crate_dir(&mut self, target: &str) -> Option<String> {
        let name = target.split("::").next()?.replace('-', "_");
        if self.crates.is_none() {
            self.crates = Some(self.scan_crates());
        }
        self.crates.as_ref()?.get(&name).cloned()
    }

    fn scan_crates(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for folder in ScopeHelpers::walk_folders(&self.root).unwrap_or_default() {
            let Ok(text) = std::fs::read_to_string(self.root.join(&folder).join("Cargo.toml"))
            else {
                continue;
            };
            let Ok(manifest) = toml::from_str::<toml::Value>(&text) else {
                continue;
            };
            let package = manifest
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(toml::Value::as_str);
            let lib = manifest
                .get("lib")
                .and_then(|l| l.get("name"))
                .and_then(toml::Value::as_str);
            for name in [package, lib].into_iter().flatten() {
                out.insert(name.replace('-', "_"), folder.clone());
            }
        }
        out
    }

    /// Deepest component folder that holds `rel`.
    fn owner_of(&mut self, rel: &str) -> Option<String> {
        if self.components.is_none() {
            let mut folders: Vec<String> = ScopeHelpers::walk_folders(&self.root)
                .unwrap_or_default()
                .into_iter()
                .filter(|f| self.root.join(f).join(META_FILE).is_file())
                .collect();
            folders.sort_by_key(|f| std::cmp::Reverse(Self::depth(f)));
            self.components = Some(folders);
        }
        self.components
            .as_ref()?
            .iter()
            .find(|c| c.as_str() == "." || rel == c.as_str() || rel.starts_with(&format!("{c}/")))
            .cloned()
    }

    fn depth(folder: &str) -> usize {
        if folder == "." {
            0
        } else {
            folder.split('/').count()
        }
    }
}
