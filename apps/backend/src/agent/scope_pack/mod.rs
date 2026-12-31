//! The scope context pack (#724): what a thread knows about its component when it starts.
//!
//! One code path for every start (CLI): the runner builds the pack the
//! first time it builds a thread's system prompt and keeps it in the thread, so the system
//! prompt stays byte-identical (prompt cache) until the scope changes. Sections:
//! - spec: `.connor.jsonc` metadata and `.connor.md` of the scope and its parents, nearest
//!   first;
//! - children: title and one-liner of each direct child component;
//! - edges and public API of the component that holds the scope, from the code index on
//!   disk (no indexer runs);
//! - findings of the check stages that need no index (metadata and intent).
//!
//! Each section has a token budget ([`PackBudget::DEFAULT`]); a cut section says how much
//! it left out and which tool reads the rest. It reads only `.connor.jsonc` and `.connor.md`
//! files inside the repo: never a secret file (`.env*`), never through a symlink out of the
//! repo, and never the `.connor.jsonc` keys that can hold commands or credentials.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::check::{CheckHelpers, CheckTarget, CodeEdge};
use crate::scip::ScipIndex;
use crate::scope::{META_FILE, ScopeHelpers};
use crate::spec::{SPEC_FILE, Spec, SpecParser};

/// `.connor.jsonc` keys the pack leaves out: `rules` and `prompt` are in the system prompt
/// already; `hooks`, `checks`, `mcp`, `scripts` and `copy` hold commands, environments
/// or secret paths; `factsHash` and `facts` are review data.
const OMITTED_KEYS: &[&str] = &[
    "rules",
    "prompt",
    "hooks",
    "checks",
    "mcp",
    "scripts",
    "copy",
    "factsHash",
    "facts",
];
/// A spec file larger than this is not read (it is named, with its size).
const MAX_FILE_BYTES: u64 = 256 * 1024;
/// How long a built pack is reused for the same checkout and scope (the composer preview
/// asks for it on every keystroke).
const MEMO_TTL: Duration = Duration::from_secs(30);
const MEMO_KEEP: usize = 8;
/// Token budget of the rules [`ScopePack::local_rules`] adds for one component below the
/// thread's scope.
const LOCAL_RULES_TOKENS: u64 = 1_500;

/// Checkout root, scope, [`ScopePack::inputs`], when it was built, the pack.
type Memo = (PathBuf, String, String, Instant, Option<ScopePack>);
static MEMO: Mutex<Vec<Memo>> = Mutex::new(Vec::new());

/// The token budget of each pack section (estimated as characters / 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackBudget {
    pub spec: u64,
    pub children: u64,
    pub edges: u64,
    pub api: u64,
    pub findings: u64,
}

impl PackBudget {
    /// About 5,300 tokens at most, plus the short header.
    pub const DEFAULT: Self = Self {
        spec: 3_000,
        children: 500,
        edges: 800,
        api: 600,
        findings: 400,
    };
}

/// The pack of one scope. Kept in the thread, so the system prompt does not change while
/// the thread runs, unless its inputs change (#728).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopePack {
    /// The thread scope it was built for.
    pub scope: String,
    /// The component that holds the scope: the edges, API and findings are its.
    pub component: String,
    /// `(name, text)`, in prompt order; the first is the header.
    pub sections: Vec<(String, String)>,
    /// [`ScopePack::inputs`] when it was built: a different value means the scope's spec
    /// files or the code index on disk changed, and the pack is built again (#728).
    #[serde(default)]
    pub inputs: String,
}

impl ScopePack {
    /// The pack for `scope`, reused when the same checkout asked for it with the same
    /// [`Self::inputs`] in the last [`MEMO_TTL`]. `None` when the repo has no component
    /// (no `.connor.jsonc`). Blocking: walks the repo and reads the index on disk.
    pub fn current(workspace_root: &Path, scope: &str) -> Option<Self> {
        let inputs = Self::inputs(workspace_root, scope);
        let kept = Self::kept(workspace_root, scope, &inputs);
        if let Some((_, pack)) = kept.filter(|(at, _)| at.elapsed() < MEMO_TTL) {
            return pack;
        }
        let pack = Self::build(workspace_root, scope, PackBudget::DEFAULT).map(|mut pack| {
            pack.inputs.clone_from(&inputs);
            pack
        });
        let mut memo = MEMO.lock().unwrap_or_else(PoisonError::into_inner);
        memo.retain(|(root, s, _, _, _)| root != workspace_root || s != scope);
        if memo.len() >= MEMO_KEEP {
            memo.remove(0);
        }
        memo.push((
            workspace_root.to_path_buf(),
            scope.to_string(),
            inputs,
            Instant::now(),
            pack.clone(),
        ));
        pack
    }

    /// The pack [`Self::current`] built last for the same [`Self::inputs`], however old:
    /// for a view that must not wait. `None` = not built yet; `Some(None)` = the repo has
    /// no component. Reads only what [`Self::inputs`] reads.
    pub fn built(workspace_root: &Path, scope: &str) -> Option<Option<Self>> {
        let inputs = Self::inputs(workspace_root, scope);
        Self::kept(workspace_root, scope, &inputs).map(|(_, pack)| pack)
    }

    fn kept(workspace_root: &Path, scope: &str, inputs: &str) -> Option<(Instant, Option<Self>)> {
        let memo = MEMO.lock().unwrap_or_else(PoisonError::into_inner);
        memo.iter()
            .find(|(root, s, i, _, _)| root == workspace_root && s == scope && i == inputs)
            .map(|(_, _, _, at, pack)| (*at, pack.clone()))
    }

    /// A cheap digest of what the pack is built from (#728): the `.connor.jsonc` and
    /// `.connor.md` of the scope and its parents, and the list of index files on disk (name,
    /// size, time), which changes when the code edges are indexed again. Read before every
    /// model call, so it reads no other file.
    pub fn inputs(workspace_root: &Path, scope: &str) -> String {
        let mut text = String::new();
        for folder in ScopeHelpers::folder_chain(scope) {
            for name in [META_FILE, SPEC_FILE] {
                let content = std::fs::read_to_string(workspace_root.join(&folder).join(name))
                    .unwrap_or_default();
                text.push_str(&format!("{folder}/{name}\0{content}\0"));
            }
        }
        let mut files: Vec<String> = Vec::new();
        let cache = ScipIndex::cache_dir(workspace_root);
        for dir in std::fs::read_dir(&cache).into_iter().flatten().flatten() {
            for file in std::fs::read_dir(dir.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let Ok(meta) = file.metadata() else { continue };
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_millis());
                files.push(format!(
                    "{}/{} {} {modified}",
                    dir.file_name().to_string_lossy(),
                    file.file_name().to_string_lossy(),
                    meta.len()
                ));
            }
        }
        files.sort();
        text.push_str(&files.join("\n"));
        ScopeHelpers::sha256_hex(&text)
    }

    /// Digest of the pack text, saved on the thread to see a change (#728).
    pub fn digest(&self) -> String {
        ScopeHelpers::sha256_hex(&self.text())
    }

    /// Builds the pack now. `None` when the repo has no component.
    pub fn build(workspace_root: &Path, scope: &str, budget: PackBudget) -> Option<Self> {
        let scope = ScopeHelpers::normalize_rel_folder(scope);
        let root = workspace_root.canonicalize().ok()?;
        let declared = CheckHelpers::declared(&root).ok()?;
        if declared.is_empty() {
            return None;
        }
        let folders: Vec<&str> = declared.iter().map(|(f, _)| f.as_str()).collect();
        let component = Self::holder(&folders, &scope);
        let header = Self::header(&scope, &component, budget);
        let mut sections = vec![("about".to_string(), header)];
        sections.push(("spec".to_string(), Self::spec(&root, &scope, budget.spec)));
        sections.push((
            "children".to_string(),
            Self::children(&root, &folders, &scope, budget.children),
        ));
        let cached = ScipIndex::cached(&root);
        let (edges, api) = if cached.is_empty() {
            let none = "No code index on disk yet, so the code edges and the public API are not known. `scip_query` with `refresh: true` or `connor_check` builds it.".to_string();
            (none.clone(), none)
        } else {
            let mut note = String::new();
            if !cached.stale.is_empty() {
                note.push_str(&format!(
                    "\n(The index of {} is older than the sources: later edits are not in it.)",
                    cached.stale.join(", ")
                ));
            }
            if !cached.missing.is_empty() {
                note.push_str(&format!(
                    "\n(No index on disk for {}: that code is not in it.)",
                    cached.missing.join(", ")
                ));
            }
            let code = CheckHelpers::code_edges(&cached.graph, &folders);
            let edges = Self::edges(&declared, &component, &code, budget.edges) + &note;
            let items = CheckHelpers::public_items(&root, &cached.graph, &folders, &component);
            (edges, Self::api(&component, &items, budget.api) + &note)
        };
        sections.push(("edges".to_string(), edges));
        sections.push(("public API".to_string(), api));
        sections.push((
            "findings".to_string(),
            Self::findings(&root, &scope, budget.findings),
        ));
        Some(Self {
            scope,
            component,
            sections,
            inputs: String::new(),
        })
    }

    /// The rules of the component that holds `rel` when it is below the thread's `scope`
    /// and not one of its ancestors (#960): its `AGENTS.md` (or other rule files),
    /// `.connor.jsonc` metadata, `.connor.md` spec and the statements it must keep, under
    /// [`LOCAL_RULES_TOKENS`]. `None` when the scope's prompt already has them (an
    /// ancestor component) or the repo has no component there. Reads only files inside the
    /// repo, never a secret path, never through a symlink out of it.
    pub fn local_rules(workspace_root: &Path, scope: &str, rel: &str) -> Option<(String, String)> {
        let root = workspace_root.canonicalize().ok()?;
        let declared = CheckHelpers::declared(&root).ok()?;
        if declared.is_empty() {
            return None;
        }
        let folders: Vec<&str> = declared.iter().map(|(f, _)| f.as_str()).collect();
        let rel = ScopeHelpers::normalize_rel_folder(rel);
        let component = Self::holder(&folders, &rel);
        let scope = ScopeHelpers::normalize_rel_folder(scope);
        // Ancestors of the scope and the scope's own component are in the prompt already.
        if component == "."
            || Self::inside(&scope, &component)
            || component.split('/').any(ScopeHelpers::secret_name)
        {
            return None;
        }
        let mut out = Budgeted::new(LOCAL_RULES_TOKENS);
        for (label, text) in ScopeHelpers::folder_rules(&root, &component) {
            out.push_if_fits(&format!("### {label}"));
            for line in text.trim_end().lines() {
                if !out.push_if_fits(line) {
                    break;
                }
            }
        }
        for (name, raw_spec) in [(META_FILE, false), (SPEC_FILE, true)] {
            let text = match Self::read_in_repo(&root, &component, name) {
                Ok(Some(raw)) if raw_spec => Some(raw),
                Ok(Some(raw)) => Self::meta_text(&raw),
                _ => None,
            };
            let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
                continue;
            };
            if !out.push_if_fits(&format!("### {component}/{name}")) {
                continue;
            }
            for line in text.trim_end().lines() {
                if !out.push_if_fits(line) {
                    break;
                }
            }
        }
        let text = format!(
            "LOCAL RULES for component `{component}` (the folder of `{rel}` is inside it; it is below the thread scope `{scope}`). Keep them before you change code there:\n{}",
            out.finish_with("lines", "`read_file` on its `.connor.md` and `AGENTS.md`")
        );
        Some((component, text))
    }

    /// The dependency restrictions of a child component's spec, one line (`uses`/`never`
    /// folders, packages, effects and `forbid`).
    fn restrictions(spec: &Spec) -> String {
        let mut parts: Vec<String> = Vec::new();
        let folders = |word: &str, refs: &[crate::spec::FolderRef], direct: bool| {
            let list: Vec<String> = refs
                .iter()
                .filter(|f| f.direct == direct)
                .map(|f| format!("`{}`", f.folder))
                .collect();
            (!list.is_empty()).then(|| format!("{word} {}", list.join(", ")))
        };
        parts.extend(folders("uses", &spec.uses, false));
        parts.extend(folders("never", &spec.never, false));
        parts.extend(folders("never direct", &spec.never, true));
        for p in &spec.packages.uses {
            parts.push(format!("uses {}", p.text()));
        }
        for p in &spec.packages.never {
            parts.push(format!("never {}", p.text()));
        }
        if let Some(effects) = &spec.packages.effects {
            let list = effects.allowed.join(", ");
            parts.push(format!(
                "effects {}",
                if list.is_empty() {
                    "none".to_string()
                } else {
                    list
                }
            ));
        }
        for e in &spec.packages.never_effects {
            parts.push(format!("never effect {}", e.name));
        }
        if !spec.forbids.is_empty() {
            let rules: Vec<&str> = spec.forbids.iter().map(|f| f.rule.text()).collect();
            parts.push(format!("forbid {}", rules.join(", ")));
        }
        if parts.is_empty() {
            return String::new();
        }
        format!(" (must keep: {})", parts.join("; "))
    }

    /// The code edges between the component that holds `from_scope` and the component
    /// `target`, both ways, one `file:line` evidence each, from the index on disk (no
    /// indexer runs): the `[context]` note of an accepted change request (#728). `None`
    /// when the repo has no component.
    pub fn boundary(workspace_root: &Path, from_scope: &str, target: &str) -> Option<String> {
        let root = workspace_root.canonicalize().ok()?;
        let declared = CheckHelpers::declared(&root).ok()?;
        if declared.is_empty() {
            return None;
        }
        let folders: Vec<&str> = declared.iter().map(|(f, _)| f.as_str()).collect();
        let from = Self::holder(&folders, &ScopeHelpers::normalize_rel_folder(from_scope));
        let target = ScopeHelpers::normalize_rel_folder(target);
        let cached = ScipIndex::cached(&root);
        if cached.is_empty() {
            return Some(format!(
                "Edges between `{from}` and `{target}`: no code index on disk; `scip_query` (`references` with `cross_component`) finds them."
            ));
        }
        let code = CheckHelpers::code_edges(&cached.graph, &folders);
        Some(Self::boundary_lines(&from, &target, &code))
    }

    fn boundary_lines(from: &str, target: &str, code: &[CodeEdge]) -> String {
        let lines: Vec<String> = code
            .iter()
            .filter(|e| (e.from == from && e.to == target) || (e.from == target && e.to == from))
            .map(|e| format!("- `{}` uses `{}`: {}", e.from, e.to, Self::evidence(e)))
            .collect();
        if lines.is_empty() {
            return format!("Edges between `{from}` and `{target}`: none in the code index.");
        }
        format!(
            "Edges between `{from}` (the requester) and `{target}`, from the code index:\n{}",
            lines.join("\n")
        )
    }

    /// `via at file:line (+N more refs)`.
    fn evidence(e: &CodeEdge) -> String {
        let at = match e.line {
            Some(line) => format!("{}:{line}", e.file),
            None => e.file.clone(),
        };
        let more = if e.refs > 1 {
            format!(" (+{} more refs)", e.refs - 1)
        } else {
            String::new()
        };
        format!("{} at {at}{more}", e.via)
    }

    /// The pack as one system-prompt part per section: `(source, text)`.
    pub fn parts(&self) -> Vec<(String, String)> {
        self.sections
            .iter()
            .map(|(name, text)| (format!("pack: {name}"), text.clone()))
            .collect()
    }

    /// The whole pack, as the system prompt holds it.
    pub fn text(&self) -> String {
        self.sections
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn header(scope: &str, component: &str, budget: PackBudget) -> String {
        format!(
            "SCOPE CONTEXT PACK for `{scope}` (component `{component}`), built when the thread started; when the scope's spec files or the code index change, it is built again and a note says so.\nIt covers: the spec of the scope and its parents, nearest first (`{META_FILE}` metadata without {omitted}, and `{SPEC_FILE}`); the title and one-liner of each direct child component; the code edges and public API of `{component}` from the code index on disk; and the findings of the check stages that need no index (metadata, intent).\nToken budget per section: spec {}, children {}, edges {}, API {}, findings {}. A cut list says how much it left out. For the rest use `read_file`, `load_rules`, `scip_query` (`definitions`, `callers`, `callees`, `references`) and `connor_check`. Secret files (`.env*`) and files outside the repo are never in it.",
            budget.spec,
            budget.children,
            budget.edges,
            budget.api,
            budget.findings,
            omitted = OMITTED_KEYS
                .iter()
                .map(|k| format!("`{k}`"))
                .collect::<Vec<_>>()
                .join(", "),
        )
    }

    /// The deepest component folder that holds `folder`; `.` when none does.
    fn holder(folders: &[&str], folder: &str) -> String {
        folders
            .iter()
            .filter(|c| Self::inside(folder, c))
            .max_by_key(|c| if **c == "." { 0 } else { c.len() + 1 })
            .map_or_else(|| ".".to_string(), |c| (*c).to_string())
    }

    fn inside(path: &str, folder: &str) -> bool {
        folder == "." || path == folder || path.starts_with(&format!("{folder}/"))
    }

    /// Reads `<folder>/<name>` when it is a regular file inside `root` (canonical), not a
    /// secret, and not too large. `Err` says why it was skipped.
    fn read_in_repo(root: &Path, folder: &str, name: &str) -> Result<Option<String>, String> {
        let rel = if folder == "." {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        };
        if rel.split('/').any(ScopeHelpers::secret_name) {
            return Err(format!("`{rel}`: a secret path, left out"));
        }
        let path = root.join(&rel);
        let Ok(real) = path.canonicalize() else {
            return Ok(None);
        };
        if !real.starts_with(root) {
            return Err(format!("`{rel}`: points outside the repo, left out"));
        }
        let Ok(meta) = std::fs::metadata(&real) else {
            return Ok(None);
        };
        if !meta.is_file() {
            return Ok(None);
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err(format!(
                "`{rel}`: {} KB, too large; read it with `read_file`",
                meta.len() / 1024
            ));
        }
        Ok(std::fs::read_to_string(&real).ok())
    }

    /// The `.connor.jsonc` keys an agent may see, pretty JSON; `None` when the file is
    /// missing or does not parse.
    fn meta_text(raw: &str) -> Option<String> {
        let value = jsonc_parser::parse_to_serde_value(raw, &Default::default()).ok()??;
        let Value::Object(mut map) = value else {
            return None;
        };
        for key in OMITTED_KEYS {
            map.remove(*key);
        }
        map.retain(|key, value| {
            !Self::secret_key(key)
                && !matches!(value, Value::Null)
                && value.as_array().is_none_or(|a| !a.is_empty())
                && value.as_object().is_none_or(|o| !o.is_empty())
        });
        serde_json::to_string_pretty(&Value::Object(map)).ok()
    }

    /// A key name that may hold a credential (`token`, `secret`, `password`, `apiKey`, …).
    fn secret_key(key: &str) -> bool {
        let key = key.to_ascii_lowercase();
        [
            "token",
            "secret",
            "passw",
            "credential",
            "apikey",
            "api_key",
            "auth",
            "env",
        ]
        .iter()
        .any(|word| key.contains(word))
    }

    fn spec(root: &Path, scope: &str, budget: u64) -> String {
        let mut out = Budgeted::new(budget);
        let mut left_out = Vec::new();
        for folder in ScopeHelpers::folder_chain(scope).iter().rev() {
            for name in [META_FILE, SPEC_FILE] {
                let label = if folder == "." {
                    name.to_string()
                } else {
                    format!("{folder}/{name}")
                };
                let text = match Self::read_in_repo(root, folder, name) {
                    Ok(Some(raw)) if name == META_FILE => Self::meta_text(&raw),
                    Ok(Some(raw)) => Some(raw),
                    Ok(None) => None,
                    Err(why) => {
                        left_out.push(why);
                        None
                    }
                };
                let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
                    continue;
                };
                let lines: Vec<&str> = text.trim_end().lines().collect();
                if !out.fits(&format!("### {label}")) {
                    left_out.push(format!(
                        "`{label}` ({} lines): over the budget; read it with `read_file`",
                        lines.len()
                    ));
                    continue;
                }
                out.push(format!("### {label}"));
                let shown = lines
                    .iter()
                    .take_while(|line| out.push_if_fits(line))
                    .count();
                if shown < lines.len() {
                    out.note(format!(
                        "… {} more lines of `{label}`; read them with `read_file`",
                        lines.len() - shown
                    ));
                }
            }
        }
        let mut text = format!("SPEC (scope `{scope}` first, then its parents):\n");
        if out.is_empty() {
            text.push_str("No spec files on the path.");
        }
        text.push_str(&out.finish());
        for why in left_out {
            text.push_str(&format!("\n… left out: {why}"));
        }
        text
    }

    fn children(root: &Path, folders: &[&str], scope: &str, budget: u64) -> String {
        let below: Vec<&str> = folders
            .iter()
            .copied()
            .filter(|f| *f != scope && Self::inside(f, scope))
            .filter(|f| !f.split('/').any(ScopeHelpers::secret_name))
            .collect();
        let direct: Vec<&str> = below
            .iter()
            .copied()
            .filter(|f| {
                !below
                    .iter()
                    .any(|other| other != f && Self::inside(f, other))
            })
            .collect();
        if direct.is_empty() {
            return "CHILD COMPONENTS: none.".to_string();
        }
        let mut out = Budgeted::new(budget);
        for folder in &direct {
            let meta = Self::read_in_repo(root, folder, META_FILE)
                .ok()
                .flatten()
                .and_then(|raw| {
                    jsonc_parser::parse_to_serde_value(&raw, &Default::default())
                        .ok()
                        .flatten()
                })
                .unwrap_or(Value::Null);
            let field = |key: &str| meta.get(key).and_then(Value::as_str).unwrap_or("");
            let (title, one_liner) = (field("title"), field("oneLiner"));
            let what = match (title.trim(), one_liner.trim()) {
                ("", "") => String::new(),
                (t, "") => format!(": {t}"),
                ("", o) => format!(": {o}"),
                (t, o) => format!(": {t}: {o}"),
            };
            let rules = Self::read_in_repo(root, folder, SPEC_FILE)
                .ok()
                .flatten()
                .and_then(|raw| SpecParser::parse(&raw, folder).ok())
                .map_or_default(|spec| Self::restrictions(&spec));
            out.push_if_fits(&format!("- `{folder}`{what}{rules}"));
        }
        format!(
            "CHILD COMPONENTS ({}):\n{}",
            direct.len(),
            out.finish_with("children", "`list_dir` and `read_file`")
        )
    }

    /// True when `uses` (a component's declared `uses`) covers `target`.
    fn declares(uses: &[String], target: &str) -> bool {
        uses.iter().any(|u| Self::inside(target, u))
    }

    fn edges(
        declared: &[(String, Vec<String>)],
        component: &str,
        code: &[CodeEdge],
        budget: u64,
    ) -> String {
        let uses_of = |folder: &str| {
            declared
                .iter()
                .find(|(f, _)| f == folder)
                .map_or_default(|(_, uses)| uses.clone())
        };
        let own = uses_of(component);
        let mut out = Budgeted::new(budget);
        let evidence = Self::evidence;
        let outgoing: Vec<&CodeEdge> = code.iter().filter(|e| e.from == component).collect();
        let incoming: Vec<&CodeEdge> = code.iter().filter(|e| e.to == component).collect();
        for e in &outgoing {
            let mark = if Self::declares(&own, &e.to) {
                ""
            } else {
                " [not in spec]"
            };
            out.push_if_fits(&format!("- uses `{}`: {}{mark}", e.to, evidence(e)));
        }
        for target in &own {
            if !outgoing.iter().any(|e| Self::inside(&e.to, target)) {
                out.push_if_fits(&format!(
                    "- uses `{target}`: declared in the spec, no reference in the index"
                ));
            }
        }
        for e in &incoming {
            let mark = if Self::declares(&uses_of(&e.from), component) {
                ""
            } else {
                " [not in its spec]"
            };
            out.push_if_fits(&format!("- used by `{}`: {}{mark}", e.from, evidence(e)));
        }
        if out.is_empty() {
            return format!("EDGES of `{component}`: none in the index or the spec.");
        }
        format!(
            "EDGES of `{component}` ({} out, {} in; from the code index, one evidence each):\n{}",
            outgoing.len(),
            incoming.len(),
            out.finish_with(
                "edges",
                "`scip_query` (`callers`, `references` with `cross_component`) or `connor_check`"
            )
        )
    }

    fn api(component: &str, items: &[(String, String, String, String)], budget: u64) -> String {
        if items.is_empty() {
            return format!("PUBLIC API of `{component}`: no public items in the index.");
        }
        let member = |parent: &str| {
            parent
                .rsplit(['/', ':'])
                .next()
                .is_some_and(|last| last.starts_with(|c: char| c.is_ascii_uppercase()))
        };
        let mut ordered: Vec<&(String, String, String, String)> = items
            .iter()
            .filter(|(kind, _, _, _)| kind != "Module")
            .collect();
        // Types and functions first, then their members.
        ordered.sort_by_key(|(_, parent, _, _)| member(parent));
        let mut out = Budgeted::new(budget);
        for (_, parent, _, signature) in ordered {
            let line = if member(parent) {
                let owner = parent.rsplit(['/', ':']).next().unwrap_or(parent);
                format!("- {owner}: {signature}")
            } else {
                format!("- {signature}")
            };
            out.push_if_fits(&line);
        }
        format!(
            "PUBLIC API of `{component}` ({} items):\n{}",
            items.len(),
            out.finish_with("items", "`scip_query` `definitions`")
        )
    }

    fn findings(root: &Path, scope: &str, budget: u64) -> String {
        let found =
            match CheckHelpers::findings_without_index(root, &CheckTarget::Holding(scope.into())) {
                Ok(found) => found,
                Err(err) => return format!("FINDINGS: the check could not run: {err}"),
            };
        let tail =
            "Stages 3 and 4 (dependencies, flows) need the index: run `connor_check` for them.";
        if found.diagnostics.is_empty() {
            return format!(
                "FINDINGS of `{}` (metadata and intent stages): none. {tail}",
                found.component
            );
        }
        let mut out = Budgeted::new(budget);
        let mut ordered = found.diagnostics.clone();
        ordered.sort_by_key(|d| d.code.is_warning());
        for d in &ordered {
            let kind = if d.code.is_warning() {
                "warning"
            } else {
                "error"
            };
            let at = match d.line {
                Some(line) => format!("{}:{line}", d.file),
                None => d.file.clone(),
            };
            out.push_if_fits(&format!("- {kind}[{}] {at}: {}", d.code, d.message));
        }
        format!(
            "FINDINGS of `{}` (metadata and intent stages, {}):\n{}\n{tail}",
            found.component,
            ordered.len(),
            out.finish_with("findings", "`connor_check`")
        )
    }
}

/// Lines under a token budget; what does not fit is counted.
struct Budgeted {
    lines: Vec<String>,
    used: u64,
    budget: u64,
    dropped: usize,
}

impl Budgeted {
    fn new(budget: u64) -> Self {
        Self {
            lines: Vec::new(),
            used: 0,
            budget,
            dropped: 0,
        }
    }

    fn cost(line: &str) -> u64 {
        (line.chars().count() as u64 + 1).div_ceil(4)
    }

    fn fits(&self, line: &str) -> bool {
        self.dropped == 0 && self.used + Self::cost(line) <= self.budget
    }

    /// Adds `line` when it fits (and nothing was dropped before it); else counts it.
    fn push_if_fits(&mut self, line: &str) -> bool {
        if self.fits(line) {
            self.push(line.to_string());
            true
        } else {
            self.dropped += 1;
            false
        }
    }

    fn push(&mut self, line: String) {
        self.used += Self::cost(&line);
        self.lines.push(line);
    }

    /// A note that does not count against the budget.
    fn note(&mut self, line: String) {
        self.lines.push(line);
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.dropped == 0
    }

    fn finish(self) -> String {
        self.lines.join("\n")
    }

    /// The lines, then `… N more <what>; use <tools>` when some did not fit.
    fn finish_with(self, what: &str, tools: &str) -> String {
        let dropped = self.dropped;
        let mut text = self.finish();
        if dropped > 0 {
            text.push_str(&format!("\n… {dropped} more {what}; use {tools}"));
        }
        text
    }
}

#[cfg(test)]
#[path = "scope_pack_test.rs"]
mod tests;
