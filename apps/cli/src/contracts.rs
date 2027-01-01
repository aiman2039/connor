use crate::auto::Draft;
use connor_backend::{
    api::ApiHelpers,
    check::{CheckHelpers, CheckMode, CheckReport, ClaimKind},
    init::InitPlan,
    scip::{RouteHelpers, ScipIndex},
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(crate) fn hash(text: &str) -> String {
    base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        Sha256::digest(text.as_bytes()),
    )
}
const START: &str = "<!-- connor:evidence ";
const END: &str = "<!-- /connor:evidence -->";

#[derive(Default)]
pub(crate) struct Evidence {
    pub(crate) chunks: Vec<String>,
    pub(crate) body: String,
}
/// How [`Contracts::render_to`] writes the evidence.
pub(crate) struct RenderInput<'a> {
    pub(crate) refresh: bool,
    /// Components whose contract did not pass its review: their old evidence stays.
    pub(crate) held: &'a BTreeSet<String>,
}
struct ChildUpdate<'a> {
    parent: &'a str,
    child: &'a str,
    document: &'a str,
}

pub(crate) struct Contracts {
    pub(crate) missing: Vec<connor_backend::init::InitFile>,
    ancestors: Vec<(String, String)>,
    pub(crate) parts: BTreeMap<String, Evidence>,
    pub(crate) gaps: Vec<String>,
    /// The components a model reviews; `None`: all of `parts`.
    reviewed: Option<BTreeSet<String>>,
    /// Every component in scope, also those [`Self::only_new`] took out of `parts`.
    folders: Vec<String>,
}
fn list(items: impl IntoIterator<Item = String>) -> String {
    let lines = items.into_iter().collect::<BTreeSet<_>>();
    if lines.is_empty() {
        return "Unknown.".into();
    }
    lines
        .into_iter()
        .map(|x| {
            // Inline code already quotes HTML and Markdown punctuation.
            let text = x.replace(['\n', '\r'], " ");
            let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            if longest == 0 {
                format!("- `{text}`")
            } else {
                let fence = "`".repeat(longest + 1);
                format!("- {fence} {text} {fence}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn safe(s: &str) -> String {
    s.replace(['\n', '\r', '<', '>', '~', '"', '`'], " ")
}

#[test]
fn contract_evidence_preserves_signature_punctuation() {
    let rust = "pub fn greet(name: &str) -> Result<String, Error>";
    let ts = "type Id = `id-${string}`";
    assert_eq!(list([rust.into()]), format!("- `{rust}`"));
    assert_eq!(list([ts.into()]), format!("- `` {ts} ``"));
}
fn inside(file: &str, folder: &str) -> bool {
    folder == "."
        || file == folder
        || file
            .strip_prefix(folder)
            .is_some_and(|s| s.starts_with('/'))
}
fn chunks(file: &str, text: &str, starts: &BTreeSet<usize>) -> Vec<String> {
    let mut result = Vec::new();
    let mut buf = String::new();
    let mut first = 1;
    let mut end = 0;
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if !buf.is_empty()
            && (buf.len() + line.len() > 12000 || (buf.len() > 8000 && starts.contains(&(i + 1))))
        {
            result.push(format!("{file}:{first}-{end}\n{buf}"));
            first = i + 1;
            buf.clear();
        }
        buf.push_str(line);
        end = i + 1;
    }
    if !buf.is_empty() {
        result.push(format!("{file}:{first}-{end}\n{buf}"));
    }
    result
}

impl Contracts {
    // Keep transient test pass caches out of the document fingerprint.
    fn intent(report: &CheckReport, folder: &str) -> String {
        let Some(spec) = report
            .components
            .iter()
            .find(|c| c.folder == folder)
            .and_then(|c| c.spec.as_ref())
        else {
            return String::new();
        };
        let claims = report.claims.iter().filter(|c| c.component == folder);
        let mut lines = Vec::new();
        for entry in &spec.entries {
            lines.push(format!("Declared entry {}", entry.endpoint.text()));
        }
        for flow in &spec.flows {
            for step in &flow.steps {
                let claim = claims
                    .clone()
                    .find(|c| c.kind == ClaimKind::FlowStep && c.line == Some(step.line));
                let status = claim.map_or("unchecked", |c| c.verdict.name());
                let mut line = format!("{}: {} [{status}]", flow.name, step.text());
                if let Some(c) = claim {
                    for hop in &c.witness {
                        line.push_str(&format!(" | {}:{} -> {}", hop.file, hop.line, hop.to_name));
                    }
                }
                lines.push(line);
            }
        }
        let mut sections = String::new();
        if !lines.is_empty() {
            sections.push_str(&format!(
                "\n### Declared entries and flow checks\n\n{}\n",
                list(lines)
            ));
        }
        if !spec.holds.is_empty() {
            let tests = list(spec.holds.iter().map(|holds| {
                let tier = claims
                    .clone()
                    .find(|c| c.kind == ClaimKind::Holds && c.line == Some(holds.line))
                    .and_then(|c| c.tier)
                    .map_or("unclassified", |t| t.name());
                let by = holds
                    .by
                    .iter()
                    .map(|e| e.text())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{} [{tier}] by {by}", holds.text)
            }));
            sections.push_str(&format!("\n### Claims and named tests\n\nThe tier describes the strongest evidence for each claim. Run connor check --evidence for test results.\n\n{tests}\n"));
        }
        sections
    }

    pub(crate) fn scan(
        root: &Path,
        index: &ScipIndex,
        plan: &InitPlan,
        scope: Option<&str>,
    ) -> Result<Self, String> {
        Self::scan_to(root, index, plan, scope, &mut std::io::stderr())
    }

    /// Keeps the components whose contract is missing or not filled yet, and the ones that
    /// hold them: those get new evidence (it lists the child) but no review. The number of
    /// new components.
    pub(crate) fn only_new(&mut self, root: &Path) -> usize {
        let new = self.unfilled(&Draft::new(root, true));
        self.parts
            .retain(|folder, _| new.iter().any(|child| inside(child, folder)));
        let count = new.len();
        self.reviewed = Some(new);
        count
    }

    /// True when the component has a contract with every section and a real `purpose`.
    pub(crate) fn filled(folder: &str, draft: &Draft) -> bool {
        draft
            .read(&Draft::spec_path(folder))
            .is_some_and(|text| Draft::is_filled(folder, &text))
    }

    pub(crate) fn unfilled(&self, draft: &Draft) -> BTreeSet<String> {
        self.parts
            .keys()
            .filter(|folder| !Self::filled(folder, draft))
            .cloned()
            .collect()
    }

    /// Components this run does not review and whose evidence differs in more than the
    /// list of their children: new evidence would hide the change from the next run.
    pub(crate) fn unreviewed_changes(&self, draft: &Draft) -> BTreeSet<String> {
        let own = |body: &str| {
            Self::own_evidence(body)
                .lines()
                .filter(|line| !line.starts_with("- [") && *line != "None.")
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        self.parts
            .iter()
            .filter(|(folder, _)| !self.reviews(folder))
            .filter(|(folder, part)| {
                let text = draft.read(&Draft::spec_path(folder)).unwrap_or_default();
                Self::evidence_body(&text).map(own) != Some(own(&part.body))
            })
            .map(|(folder, _)| folder.clone())
            .collect()
    }

    pub(crate) fn folders(&self) -> impl Iterator<Item = &str> {
        self.folders.iter().map(String::as_str)
    }

    pub(crate) fn reviews(&self, folder: &str) -> bool {
        self.reviewed
            .as_ref()
            .is_none_or(|set| set.contains(folder))
    }

    pub(crate) fn scan_to(
        root: &Path,
        index: &ScipIndex,
        plan: &InitPlan,
        scope: Option<&str>,
        log: &mut dyn std::io::Write,
    ) -> Result<Self, String> {
        let mut folders = CheckHelpers::layout(root)
            .map_err(|e| e.to_string())?
            .components;
        let has_components = !folders.is_empty();
        folders.extend(
            plan.files
                .iter()
                .filter_map(|f| Draft::spec_folder(&f.path.replace(".connor.jsonc", ".connor.md"))),
        );
        folders.sort();
        folders.dedup();
        let names = folders.iter().map(String::as_str).collect::<Vec<_>>();
        let owner = |file: &str| {
            names
                .iter()
                .copied()
                .filter(|f| inside(file, f))
                .max_by_key(|f| (*f != ".", f.len()))
        };
        let graph = index.load(root).map_err(|e| e.to_string())?;
        let api = ApiHelpers::surface(root, &graph, &names);
        let deps = CheckHelpers::dependencies(root, index, &names).map_err(|e| e.to_string())?;
        let mut gaps = graph.warnings.clone();
        let mut parts: BTreeMap<String, Evidence> = folders
            .iter()
            .filter(|f| scope.is_none_or(|s| inside(f, s)))
            .map(|f| (f.clone(), Evidence::default()))
            .collect();
        if let Some(f) = parts
            .keys()
            .find(|f| root.join(f).join(".connor.md").is_symlink())
        {
            return Err(format!("{f}: refusing a symlink contract"));
        }
        if parts.is_empty() {
            return Err("no component in scope".into());
        }
        let report = if has_components {
            Some(CheckHelpers::run(root, index, CheckMode::AllStages).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let mut missing = Vec::new();
        for component in report.iter().flat_map(|r| &r.components) {
            let folder = &component.folder;
            let path = Draft::spec_path(folder);
            if !parts.contains_key(folder)
                || root.join(&path).exists()
                || plan.files.iter().any(|f| f.path == path)
            {
                continue;
            }
            let Some(mut meta) = component.meta.clone() else {
                continue;
            };
            if !meta.declared_deps.is_empty() || !meta.allow.is_empty() {
                gaps.push(format!("{path}: run connor spec migrate first"));
                continue;
            }
            meta.declared_deps = deps
                .iter()
                .filter(|(from, _)| from == folder)
                .map(|(_, to)| to.clone())
                .collect();
            missing.push(connor_backend::init::InitFile {
                path,
                content: connor_backend::spec::MigrateHelpers::spec_document(folder, &meta),
            });
        }
        let mut files = BTreeMap::new();
        let walker = ignore::WalkBuilder::new(root)
            .require_git(false)
            .filter_entry(|e| {
                !matches!(
                    e.file_name().to_str(),
                    Some("target" | "node_modules" | "dist" | "__pycache__")
                )
            })
            .build();
        for entry in walker {
            let e = match entry {
                Ok(e) => e,
                Err(err) => {
                    gaps.push(err.to_string());
                    continue;
                }
            };
            if !e.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let Ok(rel) = e.path().strip_prefix(root) else {
                continue;
            };
            let file = rel.to_string_lossy().replace('\\', "/");
            let Some(folder) = owner(&file) else { continue };
            if !parts.contains_key(folder) {
                continue;
            }
            let lower = file.to_lowercase();
            if file.chars().any(char::is_control) {
                gaps.push("unsupported control character in path".into());
                continue;
            }
            if ["secret", "credential", "private_key", "id_rsa"]
                .iter()
                .any(|s| lower.contains(s))
                || file == "AGENTS.md"
            {
                let _ = writeln!(log, "excluded {file}");
                continue;
            }
            let ext = rel.extension().and_then(|x| x.to_str()).unwrap_or("");
            if !matches!(
                ext,
                "rs" | "ts"
                    | "tsx"
                    | "mts"
                    | "cts"
                    | "js"
                    | "jsx"
                    | "mjs"
                    | "cjs"
                    | "py"
                    | "go"
                    | "md"
                    | "java"
                    | "c"
                    | "cpp"
                    | "h"
                    | "rb"
                    | "swift"
                    | "kt"
                    | "cs"
                    | "sh"
                    | "php"
            ) && !matches!(
                e.file_name().to_str(),
                Some("Cargo.toml" | "package.json" | "pyproject.toml" | "go.mod")
            ) {
                continue;
            }
            match std::fs::read_to_string(e.path()) {
                Ok(text)
                    if text.lines().all(|l| l.len() <= 12000)
                        && !text.contains("PRIVATE KEY-----") =>
                {
                    files.insert(file, (folder, text));
                }
                _ => gaps.push(format!("{file}: unreadable, sensitive or oversized line")),
            }
        }
        let paths = files
            .keys()
            .filter(|f| f.ends_with(".rs"))
            .map(|f| root.join(f))
            .collect::<Vec<_>>();
        let routes = RouteHelpers::extract(root, &paths);
        let mut definitions = BTreeMap::new();
        for symbol in &graph.symbols {
            definitions
                .entry(&symbol.file)
                .or_insert_with(Vec::new)
                .push(symbol);
        }
        let indexed_owner = |file: &String| files.get(file).map(|(folder, _)| *folder);
        for (folder, part) in &mut parts {
            let mut inventory = Vec::new();
            for (file, (_, text)) in files.iter().filter(|(_, (f, _))| *f == folder) {
                let symbols = definitions.get(file).map_or(&[][..], Vec::as_slice);
                let starts = symbols.iter().map(|s| s.line as usize).collect();
                if symbols.is_empty()
                    && !text.trim().is_empty()
                    && !file.ends_with(".md")
                    && !file.ends_with(".toml")
                    && !file.ends_with(".json")
                    && !file.ends_with("go.mod")
                {
                    gaps.push(format!("{file}: no indexed definitions"));
                }
                part.chunks.extend(chunks(file, text, &starts));
                inventory.push(format!(
                    "{file} ({} lines) sha256 {}",
                    text.lines().count(),
                    hash(text)
                ));
            }
            let mut diagram = String::from("```mermaid\nflowchart LR\n  self[\"component\"]\n");
            for (i, (_, to)) in deps.iter().filter(|(from, _)| from == folder).enumerate() {
                diagram.push_str(&format!("  self --> n{i}[\"{}\"]\n", safe(to)));
            }
            diagram.push_str("```");
            let children = folders
                .iter()
                .filter(|f| {
                    *f != folder
                        && inside(f, folder)
                        && owner_of_parent(f, &names) == Some(folder.as_str())
                })
                .map(|f| {
                    let rel = f.strip_prefix(&format!("{folder}/")).unwrap_or(f);
                    format!("- [{}](<{}/.connor.md>)", safe(f), safe(rel))
                })
                .collect::<Vec<_>>()
                .join("\n");
            let signatures = list(
                api.components
                    .get(folder)
                    .into_iter()
                    .flatten()
                    .map(|s| format!("{} {}", s.name, s.signature)),
            );
            let flows = list(
                graph
                    .calls()
                    .filter(|r| {
                        !r.from_test
                            && indexed_owner(&r.from_file) == Some(folder)
                            && indexed_owner(&r.to_file) != Some(folder)
                    })
                    .map(|r| {
                        format!(
                            "{}:{} calls {} in {}",
                            r.from_file, r.line, r.callee_name, r.to_file
                        )
                    }),
            );
            let tests = list(
                graph
                    .refs
                    .iter()
                    .filter(|r| r.from_test && indexed_owner(&r.to_file) == Some(folder))
                    .map(|r| format!("{}:{} references {}", r.from_file, r.line, r.callee_name)),
            );
            let effects = list(
                graph
                    .externals
                    .iter()
                    .filter(|r| {
                        !r.from_test
                            && indexed_owner(&r.from_file) == Some(folder)
                            && matches!(
                                r.path.first().map(String::as_str),
                                Some("fs" | "net" | "process")
                            )
                    })
                    .map(|r| {
                        format!(
                            "{}:{} {}::{}",
                            r.from_file,
                            r.line,
                            r.package,
                            r.path.join("::")
                        )
                    }),
            );
            let ids = list(
                graph
                    .symbols
                    .iter()
                    .filter(|s| indexed_owner(&s.file) == Some(folder))
                    .map(|s| format!("{}:{} {} {}", s.file, s.line, s.name, s.id)),
            );
            let overview = format!(
                "{} owns {} eligible files and {} source ranges.",
                safe(folder),
                inventory.len(),
                part.chunks.len()
            );
            let inventory = list(inventory);
            let children = if children.is_empty() {
                "None.".to_string()
            } else {
                children
            };
            part.body = format!(
                "## Evidence overview\n\n{overview}\n\n## Observed architecture and dependencies\n\n{diagram}\n\n### Child components\n\n{children}\n\n### API inputs and outputs\n\n{signatures}\n\n### Cross-component calls\n\n{flows}\n\n### External effects (direct references)\n\n{effects}\n\n### Verification (references only, no proof)\n\n{tests}\n\n### Responsibilities and non-goals\n\nThe component owns the files below. Business responsibilities and non-goals are unknown unless specified by the owner.\n\n### Invariants\n\nOnly the intent block declares guarantees. Other invariants are unknown.\n\n### Errors and recovery\n\nError types appear in indexed signatures when available. Retry and recovery behavior is unknown unless documented separately.\n\n### Agent notes\n\nRun `connor check --all` after changes. Check the source before relying on an unknown claim.\n\n<details><summary>Source evidence</summary>\n\n{inventory}\n\n{ids}\n\n</details>\n"
            );
        }
        for (folder, part) in &mut parts {
            let entries = list(
                routes
                    .iter()
                    .filter(|r| indexed_owner(&r.file) == Some(folder))
                    .map(|r| {
                        format!(
                            "{} {} -> {} ({}:{})",
                            r.method, r.path, r.handler, r.file, r.line
                        )
                    }),
            );
            if entries != "Unknown." {
                part.body
                    .push_str(&format!("\n### HTTP routes and handlers\n\n{entries}\n"));
            }
            if let Some(report) = &report {
                part.body.push_str(&Self::intent(report, folder));
            }
        }
        let mut order = parts.keys().cloned().collect::<Vec<_>>();
        order.sort_by_key(|f| std::cmp::Reverse(f.len()));
        for child in order {
            if let Some(parent) = owner_of_parent(&child, &names) {
                let Some(child_part) = parts.get(&child) else {
                    continue;
                };
                let digest = hash(&child_part.body);
                if let Some(p) = parts.get_mut(parent) {
                    p.body.push_str(&format!(
                        "\nChild evidence for {} — {digest}\n",
                        safe(&child)
                    ));
                }
            }
        }
        for (folder, part) in &parts {
            let _ = writeln!(log, "scope {folder}: {} ranges", part.chunks.len());
        }
        for gap in &gaps {
            let _ = writeln!(log, "incomplete: {gap}");
        }
        let count: usize = parts.values().map(|p| p.chunks.len()).sum();
        let reviews: usize = parts
            .values()
            .map(|p| p.chunks.len().div_ceil(8).max(1))
            .sum();
        let bytes: usize = parts
            .values()
            .flat_map(|p| &p.chunks)
            .map(String::len)
            .sum();
        let _ = writeln!(
            log,
            "{} components, {count} ranges, {} gaps. Auto estimate: {} calls, ~{} source tokens, cost unknown. Hidden, ignored, build and secret files excluded.",
            parts.len(),
            gaps.len(),
            parts
                .values()
                .map(|p| crate::analysis::Analysis::groups(&p.chunks).len())
                .sum::<usize>()
                + parts.len()
                + 2 * reviews,
            bytes / 4
        );
        // Keep ancestor prose and sibling evidence out of model requests.
        let mut ancestors = Vec::new();
        if let Some(mut child) = scope {
            while let Some(parent) = owner_of_parent(child, &names) {
                if root.join(parent).join(".connor.md").is_symlink() {
                    return Err(format!("{parent}: refusing a symlink contract"));
                }
                ancestors.push((parent.to_owned(), child.to_owned()));
                child = parent;
            }
        }
        Ok(Self {
            missing,
            ancestors,
            reviewed: None,
            folders: parts.keys().cloned().collect(),
            parts,
            gaps,
        })
    }

    #[cfg(test)]
    pub(crate) fn of_parts(parts: BTreeMap<String, Evidence>) -> Self {
        Self {
            missing: Vec::new(),
            ancestors: Vec::new(),
            reviewed: None,
            folders: parts.keys().cloned().collect(),
            parts,
            gaps: Vec::new(),
        }
    }

    pub(crate) fn render(&self, draft: &mut Draft, refresh: bool) -> Result<Vec<String>, String> {
        let input = RenderInput {
            refresh,
            held: &BTreeSet::new(),
        };
        self.render_to(draft, &input, &mut std::io::stderr())
    }

    pub(crate) fn render_to(
        &self,
        draft: &mut Draft,
        input: &RenderInput<'_>,
        log: &mut dyn std::io::Write,
    ) -> Result<Vec<String>, String> {
        let RenderInput { refresh, held } = *input;
        let mut gaps = self.gaps.clone();
        for (folder, part) in &self.parts {
            if held.contains(folder) {
                continue;
            }
            let path = Draft::spec_path(folder);
            let Some(old) = draft.read(&path) else {
                gaps.push(format!("missing {path}"));
                continue;
            };
            if old.matches(START).count() != old.matches(END).count()
                || old.matches(START).count() > 1
            {
                gaps.push(format!("{path}: malformed evidence markers"));
                let _ = writeln!(log, "{path}: malformed evidence markers, preserved");
                continue;
            }
            let block = format!("{START}{} -->\n{}{END}", hash(&part.body), part.body);
            let new = if let Some((before, tail)) = old.split_once(START) {
                if tail.starts_with(&block[START.len()..]) {
                    continue;
                }
                let intact = tail.split_once(" -->\n").and_then(|(digest, t)| {
                    t.split_once(END).filter(|(body, _)| hash(body) == digest)
                });
                let Some((_, after)) = intact else {
                    let _ = writeln!(log, "{path}: edited evidence, preserved");
                    gaps.push(path);
                    continue;
                };
                let _ = writeln!(log, "{path}: stale evidence");
                if !refresh {
                    gaps.push(path);
                    continue;
                }
                format!("{before}{block}{after}")
            } else if refresh
                || draft.before(&path).is_none()
                || draft.changed().contains(&path.as_str())
            {
                format!("{old}\n{block}\n")
            } else {
                let _ = writeln!(log, "{path}: missing evidence, use --refresh");
                gaps.push(path);
                continue;
            };
            draft.write(&path, &new)?;
        }
        // `update_child` reads the child's contract as it is now, so a gap elsewhere does not
        // matter: only a child without valid evidence stops the update, with a message.
        if refresh {
            for (parent, child) in &self.ancestors {
                let path = Draft::spec_path(parent);
                if held.contains(child) {
                    let _ = writeln!(log, "{path}: not updated, {child} did not pass its review");
                    break;
                }
                let Some(old) = draft.read(&path) else {
                    let reason = format!("missing {path}: no child evidence updated in it");
                    let _ = writeln!(log, "{reason}");
                    gaps.push(reason);
                    break;
                };
                let updated = draft.read(&Draft::spec_path(child)).and_then(|text| {
                    Self::update_child(ChildUpdate {
                        parent: &old,
                        child,
                        document: &text,
                    })
                });
                let Some(new) = updated else {
                    let reason = format!(
                        "{path}: cannot update child evidence safely. Check owner edits and run a full refresh."
                    );
                    let _ = writeln!(log, "{reason}");
                    gaps.push(reason);
                    break;
                };
                draft.write(&path, &new)?;
            }
        }
        Ok(gaps)
    }

    /// The evidence of the component itself, without line numbers: child digests change
    /// with every child edit, and line numbers with every edit above them.
    pub(crate) fn own_evidence(body: &str) -> String {
        body.lines()
            .filter(|line| !line.trim().is_empty() && !line.starts_with("Child evidence for "))
            .map(|line| {
                let mut parts = line.split(':');
                let mut out = parts.next().unwrap_or_default().to_string();
                for part in parts {
                    out.push(':');
                    out.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit()));
                }
                out
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Components without a complete contract, or whose own evidence is not the one in
    /// their contract.
    pub(crate) fn changed(&self, draft: &Draft) -> BTreeSet<String> {
        self.parts
            .iter()
            .filter(|(folder, part)| {
                let text = draft.read(&Draft::spec_path(folder)).unwrap_or_default();
                !Self::filled(folder, draft)
                    || Self::evidence_body(&text).map(Self::own_evidence)
                        != Some(Self::own_evidence(&part.body))
            })
            .map(|(folder, _)| folder.clone())
            .collect()
    }

    /// The component that directly holds `folder`.
    pub(crate) fn parent(&self, folder: &str) -> Option<&str> {
        let names = self.parts.keys().map(String::as_str).collect::<Vec<_>>();
        owner_of_parent(folder, &names)
    }

    fn evidence_body(text: &str) -> Option<&str> {
        if text.matches(START).count() != 1 || text.matches(END).count() != 1 {
            return None;
        }
        let (digest, tail) = text.split_once(START)?.1.split_once(" -->\n")?;
        let body = tail.split_once(END)?.0;
        (hash(body) == digest).then_some(body)
    }

    fn update_child(input: ChildUpdate<'_>) -> Option<String> {
        let ChildUpdate {
            parent,
            child,
            document,
        } = input;
        let body = Self::evidence_body(parent)?;
        let prefix = format!("\nChild evidence for {} — ", safe(child));
        if body.matches(&prefix).count() != 1 {
            return None;
        }
        let (head, rest) = body.split_once(&prefix)?;
        let (_, tail) = rest.split_once('\n')?;
        let digest = hash(Self::evidence_body(document)?);
        let next = format!("{head}{prefix}{digest}\n{tail}");
        Some(parent.replacen(
            &format!("{START}{} -->\n{body}{END}", hash(body)),
            &format!("{START}{} -->\n{next}{END}", hash(&next)),
            1,
        ))
    }
}
fn owner_of_parent<'a>(folder: &str, names: &[&'a str]) -> Option<&'a str> {
    names
        .iter()
        .copied()
        .filter(|f| *f != folder && inside(folder, f))
        .max_by_key(|f| (*f != ".", f.len()))
}
