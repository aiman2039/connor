//! The populate pass of `connor init --auto`: every component that is not filled yet gets
//! the section template (#594) and its invariants as `unverified "…" reason "proposed by
//! model"` lines, leaves first. Small sibling components share one ask (owner answer on
//! #534); a large one gets its own. A filled component is not asked again: only its
//! generated sections are brought up to date.

use std::path::Path;

use connor_backend::check::ComponentSummary;
use connor_backend::init::{
    FILL_INSTRUCTIONS, FillAnswer, FillInput, PLACEHOLDER, SectionHelpers, SpecInitHelpers,
};
use connor_backend::scope::{ConnorFolderMeta, ScopeHelpers};
use connor_backend::spec::{MigrateHelpers, SpecEditor, SpecParser};
use serde_json::{Value, json};

use super::rules::Proposal;
use super::{Ask, Draft, JsonAsker};

/// A component whose part of the prompt is at most this long may share an ask.
const SMALL_BYTES: usize = 4_000;
/// The prompt parts of one shared ask, at most.
const BATCH_BYTES: usize = 16_000;
/// Components in one shared ask, at most.
const BATCH_COMPONENTS: usize = 6;
/// Files whose first lines the prompt shows, in this order of preference.
const EXCERPT_NAMES: [&str; 8] = [
    "README.md",
    "lib.rs",
    "main.rs",
    "mod.rs",
    "index.ts",
    "index.tsx",
    "Cargo.toml",
    "package.json",
];
const EXCERPT_FILES: usize = 3;
const EXCERPT_LINES: usize = 40;
const EXCERPT_BYTES: usize = 2_000;

const SYSTEM: &str = "You write the prose of Connor component spec files (`.connor.md`) for `connor init --auto`. Each file is Markdown with exactly one fenced ```connor block that holds the machine-checked spec; you never write or change that block. Write in plain, short sentences (ASD-STE100 Simplified Technical English). State only what the files, the spec block and the current text show; do not invent features.";

const PURPOSE_NOTE: &str = "- `purpose`: one line that says what the component is for (the summary line of the spec). Connor uses it only when the spec has no purpose yet.";

const RULES_NOTE: &str = "- `rules`: spec lines that the code keeps today and that make the spec stricter, one string each: `never <folder>` (another component folder it must not depend on), `never effect <set>`, `effects <set>, …` or `effects none`, `layer <name>`. Only these kinds. Connor runs `connor check` with each line and drops a line that fails; it never writes `allow`.";

/// What the pass did.
#[derive(Debug, Default)]
pub struct PopulateOutcome {
    /// Components the model filled.
    pub filled: Vec<String>,
    /// Filled components whose generated sections changed.
    pub refreshed: Vec<String>,
    /// Components left as they are, with the reason.
    pub skipped: Vec<String>,
    pub asks: usize,
    /// Statements added as `unverified` lines.
    pub statements: usize,
    /// The rule lines the model proposed for the components it filled.
    pub proposals: Vec<Proposal>,
}

/// A component the pass asks about.
struct Pending {
    folder: String,
    title: String,
    /// The current `.connor.md` text.
    base: String,
    uses: Vec<String>,
    /// Its part of the prompt.
    part: String,
    /// True when the spec has no usable `purpose` yet.
    needs_purpose: bool,
}

pub struct Populate<'a> {
    pub root: &'a Path,
    pub asker: &'a dyn JsonAsker,
    pub components: &'a [ComponentSummary],
    /// Real (from, to) dependencies.
    pub edges: &'a [(String, String)],
    /// Only this folder and the components inside it.
    pub only: Option<&'a str>,
}

impl Populate<'_> {
    pub fn run(&self, draft: &mut Draft) -> Result<PopulateOutcome, String> {
        let mut outcome = PopulateOutcome::default();
        let rules_note = Self::rules_note(draft);
        let mut pending = Vec::new();
        for component in self.order() {
            if let Some(item) = self.prepare(component, draft, &mut outcome)? {
                pending.push(item);
            }
        }
        for batch in Self::batches(pending, |p| (p.folder.as_str(), p.part.len())) {
            self.ask(&batch, &rules_note, draft, &mut outcome)?;
        }
        Ok(outcome)
    }

    /// The components in scope, leaves first (deepest folder first, then by name).
    fn order(&self) -> Vec<&ComponentSummary> {
        let mut list: Vec<&ComponentSummary> = self
            .components
            .iter()
            .filter(|c| self.only.is_none_or(|only| Self::inside(&c.folder, only)))
            .collect();
        list.sort_by(|a, b| {
            Self::depth(&b.folder)
                .cmp(&Self::depth(&a.folder))
                .then_with(|| a.folder.cmp(&b.folder))
        });
        list
    }

    /// The component's spec (created when missing). A filled one gets its generated
    /// sections refreshed and `None`; else what to ask.
    fn prepare(
        &self,
        component: &ComponentSummary,
        draft: &mut Draft,
        outcome: &mut PopulateOutcome,
    ) -> Result<Option<Pending>, String> {
        let folder = component.folder.as_str();
        let title = component
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| folder.to_string());
        let uses: Vec<String> = self
            .edges
            .iter()
            .filter(|(from, to)| from == folder && to != folder)
            .map(|(_, to)| to.clone())
            .collect();
        let path = Draft::spec_path(folder);
        let existing = draft.read(&path);
        let Some(base) = existing.or_else(|| self.new_spec(folder, &title, &uses)) else {
            outcome.skipped.push(format!(
                "{folder}: `.connor.jsonc` has `declaredDeps` or `allow`; run `connor spec migrate` first"
            ));
            return Ok(None);
        };
        draft.write(&path, &base)?;
        let Ok(spec) = SpecParser::parse(&base, folder) else {
            outcome.skipped.push(format!(
                "{folder}: `{path}` does not parse (C0008); fix it first"
            ));
            return Ok(None);
        };
        let needs_purpose = spec
            .purpose
            .as_deref()
            .is_none_or(|p| p.trim().is_empty() || p.trim() == PLACEHOLDER);
        if SectionHelpers::is_filled(&base) && !needs_purpose {
            let generated = SectionHelpers::generated(self.root, &spec);
            if let Some(text) = SectionHelpers::refresh(&base, &generated)
                && draft.write(&path, &text)?
            {
                outcome.refreshed.push(folder.to_string());
            }
            return Ok(None);
        }
        let part = self.part(folder, &title, &base, &uses);
        Ok(Some(Pending {
            folder: folder.to_string(),
            title,
            base,
            uses,
            part,
            needs_purpose,
        }))
    }

    /// A first `.connor.md` for a component that has only `.connor.jsonc` (as `/init`
    /// writes one); `None` when the metadata still holds intent to migrate.
    fn new_spec(&self, folder: &str, title: &str, uses: &[String]) -> Option<String> {
        let meta = ScopeHelpers::read_connor_meta(self.root, folder)
            .ok()
            .flatten()
            .unwrap_or_default();
        if !meta.declared_deps.is_empty() || !meta.allow.is_empty() {
            return None;
        }
        Some(MigrateHelpers::spec_document(
            folder,
            &ConnorFolderMeta {
                title: Some(title.to_string()),
                one_liner: meta.one_liner,
                declared_deps: uses.to_vec(),
                ..ConnorFolderMeta::default()
            },
        ))
    }

    /// The component's part of the prompt.
    fn part(&self, folder: &str, title: &str, base: &str, uses: &[String]) -> String {
        let files = SpecInitHelpers::component_files(self.root, folder);
        let mut excerpts = String::new();
        let picked = EXCERPT_NAMES
            .iter()
            .flat_map(|name| {
                files.iter().filter(move |f| {
                    f.rsplit('/').next() == Some(name)
                        && Self::owner(self.components, f) == Some(folder)
                })
            })
            .take(EXCERPT_FILES);
        for file in picked {
            let text = std::fs::read_to_string(self.root.join(file)).unwrap_or_default();
            let head: String = text
                .lines()
                .take(EXCERPT_LINES)
                .collect::<Vec<_>>()
                .join("\n");
            let cut = (0..=EXCERPT_BYTES.min(head.len()))
                .rev()
                .find(|i| head.is_char_boundary(*i))
                .unwrap_or(0);
            excerpts.push_str(&format!("--- {file} (first lines) ---\n{}\n", &head[..cut]));
        }
        let list = |items: &[String]| {
            if items.is_empty() {
                "(none)".to_string()
            } else {
                items.join(", ")
            }
        };
        format!(
            "### Component `{folder}`\nTitle: {title}\nReal dependencies (from the code): {uses}\nFiles:\n{files}\n{excerpts}The current `.connor.md`:\n<<<\n{base}\n>>>\n",
            uses = list(uses),
            files = if files.is_empty() {
                "(none)".to_string()
            } else {
                files.join("\n")
            },
        )
    }

    /// Small siblings share an ask (at most [`BATCH_COMPONENTS`] and [`BATCH_BYTES`]); a
    /// large component, or one without small siblings, is asked alone. Order is kept.
    /// `key` gives an item's component folder and the size of its part of the prompt.
    pub(super) fn batches<T>(items: Vec<T>, key: impl Fn(&T) -> (&str, usize)) -> Vec<Vec<T>> {
        let mut out: Vec<Vec<T>> = Vec::new();
        let mut open: Option<(String, usize)> = None;
        for item in items {
            let (folder, size) = key(&item);
            let parent = Self::parent(folder);
            let joins = size <= SMALL_BYTES
                && open.as_ref().is_some_and(|(open_parent, bytes)| {
                    *open_parent == parent && bytes + size <= BATCH_BYTES
                })
                && out.last().is_some_and(|b| b.len() < BATCH_COMPONENTS);
            if joins && let (Some((_, bytes)), Some(batch)) = (open.as_mut(), out.last_mut()) {
                *bytes += size;
                batch.push(item);
            } else {
                open = (size <= SMALL_BYTES).then_some((parent, size));
                out.push(vec![item]);
            }
        }
        out
    }

    /// [`RULES_NOTE`] with the layers and effect sets the root spec defines.
    fn rules_note(draft: &Draft) -> String {
        let root = draft
            .read(&Draft::spec_path("."))
            .and_then(|text| SpecParser::parse(&text, ".").ok());
        let list = |names: Vec<String>| {
            if names.is_empty() {
                "(none)".to_string()
            } else {
                names.join(", ")
            }
        };
        let layers = list(
            root.iter()
                .flat_map(|s| &s.layers)
                .map(|l| l.name.clone())
                .collect(),
        );
        let sets = list(
            root.iter()
                .flat_map(|s| &s.packages.effect_sets)
                .map(|e| e.name.clone())
                .collect(),
        );
        format!("{RULES_NOTE} Layers of this repo (top to bottom): {layers}. Effect sets: {sets}.")
    }

    fn ask(
        &self,
        batch: &[Pending],
        rules_note: &str,
        draft: &mut Draft,
        outcome: &mut PopulateOutcome,
    ) -> Result<(), String> {
        let parts: Vec<&str> = batch.iter().map(|p| p.part.as_str()).collect();
        let user = format!(
            "{}\n{FILL_INSTRUCTIONS}\n{PURPOSE_NOTE}\n{rules_note}\nAnswer with `components`: one object per component above, with `component` set to its folder.",
            parts.join("\n")
        );
        let answer = self.asker.ask(&Ask {
            system: SYSTEM.to_string(),
            user,
            schema: Self::schema(),
        })?;
        outcome.asks += 1;
        let items = answer
            .get("components")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for pending in batch {
            let item = items.iter().find(|item| {
                item.get("component")
                    .and_then(Value::as_str)
                    .map(ScopeHelpers::normalize_rel_folder)
                    .is_some_and(|f| f == pending.folder)
            });
            match item.map(|item| self.apply(pending, item, draft)) {
                None => outcome.skipped.push(format!(
                    "{}: the model gave no answer for it",
                    pending.folder
                )),
                Some(Err(reason)) => outcome
                    .skipped
                    .push(format!("{}: {reason}", pending.folder)),
                Some(Ok(statements)) => {
                    outcome.statements += statements;
                    outcome.filled.push(pending.folder.clone());
                    outcome.proposals.push(Proposal {
                        folder: pending.folder.clone(),
                        lines: item.map(Self::rules).unwrap_or_default(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Writes one component's answer; the number of statements it added.
    fn apply(&self, pending: &Pending, item: &Value, draft: &mut Draft) -> Result<usize, String> {
        let answer = FillAnswer::from_value(item)?;
        let filled = SpecInitHelpers::fill(&FillInput {
            workspace_root: self.root,
            folder: &pending.folder,
            title: &pending.title,
            base: &pending.base,
            uses: &pending.uses,
            answer: &answer,
        })
        .map_err(|reason| format!("the model's text is not usable: {reason}"))?;
        let purpose = item
            .get("purpose")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let content = if pending.needs_purpose && !purpose.is_empty() {
            SpecEditor::set_purpose(&filled.content, &pending.folder, purpose)
                .unwrap_or(filled.content)
        } else {
            filled.content
        };
        draft.write(&Draft::spec_path(&pending.folder), &content)?;
        Ok(filled.added_statements.len())
    }

    /// The `rules` strings of one answer (the gate screens them).
    fn rules(item: &Value) -> Vec<String> {
        item.get("rules")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    }

    fn schema() -> Value {
        let mut item = SpecInitHelpers::answer_schema();
        item["properties"]["component"] = json!({ "type": "string" });
        item["properties"]["purpose"] = json!({ "type": "string" });
        item["properties"]["rules"] = json!({ "type": "array", "items": { "type": "string" } });
        if let Some(required) = item["required"].as_array_mut() {
            required.insert(0, json!("component"));
        }
        json!({
            "type": "object",
            "properties": { "components": { "type": "array", "items": item } },
            "required": ["components"]
        })
    }

    /// The deepest component that holds `file`.
    fn owner<'c>(components: &'c [ComponentSummary], file: &str) -> Option<&'c str> {
        components
            .iter()
            .map(|c| c.folder.as_str())
            .filter(|f| *f == "." || file.starts_with(&format!("{f}/")))
            .max_by_key(|f| (*f != ".", f.len()))
    }

    fn inside(folder: &str, scope: &str) -> bool {
        let scope = ScopeHelpers::normalize_rel_folder(scope);
        scope == "." || folder == scope || folder.starts_with(&format!("{scope}/"))
    }

    fn depth(folder: &str) -> usize {
        if folder == "." {
            0
        } else {
            folder.split('/').count()
        }
    }

    fn parent(folder: &str) -> String {
        match folder.rsplit_once('/') {
            Some((parent, _)) => parent.to_string(),
            None if folder == "." => String::new(),
            None => ".".to_string(),
        }
    }
}
