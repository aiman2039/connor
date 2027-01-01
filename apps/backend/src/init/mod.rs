//! `connor init`: bootstraps an existing repo. Adds a `.connor.jsonc` and a `.connor.md` for
//! the root and every folder `connor check` reports as C0001, with `uses` taken from the
//! real dependencies, plus a short root `AGENTS.md`. Never overwrites a file. Appends
//! Connor's local folders to `.gitignore` when they are missing there.
//!
//! [`SpecInitHelpers`] is `/init` for one component: the same draft for a missing
//! `.connor.md`, or a confirmed prose refresh of an existing one.

mod sections;
mod spec;
mod split;

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

use serde_json::Value;

use crate::check::CheckHelpers;
use crate::error::BackendError;
use crate::scip::ScipIndex;
use crate::scope::{ConnorFolderMeta, META_FILE};
use crate::spec::{MigrateHelpers, SPEC_FILE, SpecParser};

use split::SplitHelpers;
pub use split::{SplitGroup, SplitProposal};

pub use sections::{GeneratedSections, SECTION_HEADINGS, SectionHelpers, SectionProse};
pub use spec::{
    ApplyProposal, FILL_INSTRUCTIONS, FillAnswer, FillInput, FilledSpec, InitTarget, RefreshAsk,
    RefreshInput, SpecInitHelpers, SpecProposal,
};

/// `oneLiner` and `purpose` when the manifest has no description.
pub const PLACEHOLDER: &str = "TODO: one line";

const AGENTS_FILE: &str = "AGENTS.md";

const GITIGNORE_FILE: &str = ".gitignore";

/// Connor's local folders (state and index cache) and the repo-local settings file
/// (`config::LOCAL_FILE`); never committed.
const GITIGNORE_LINES: [&str; 3] = [
    ".connor-state/",
    ".connor-cache/",
    ".connor/settings.local.jsonc",
];

/// The fields of `.connor.jsonc` `connor init` writes, each with a comment above it. The
/// tool-written fields stay as comments: `factsHash` and `facts` come from `connor approve`.
const TEMPLATE: &str = r#"  // Longer description, shown by `connor context` and in the terminal UI.
  "paragraph": "",
  // "draft" while it is not reviewed; "approved" only by the owner with `connor approve`.
  "status": "draft",
  // Rules added to the system prompt every turn, for threads scoped here or below.
  "rules": [],
  // Text around the prompts of threads scoped here or below: `systemPrefix` and
  // `systemSuffix` go around the system prompt, `userPrefix` and `userSuffix` go around each
  // user message. Each is a string or an array of strings (joined by a blank line).
  // `files` lists repo-relative files whose text goes with every message.
  "prompt": {
    "systemPrefix": "",
    "systemSuffix": "",
    "userPrefix": "",
    "userSuffix": "",
    "files": []
  },
  // Commands run on agent events: user_prompt_submit, pre_tool, post_tool, turn_end, ...
  // See docs/agent.md "Hooks".
  "hooks": [],
  // Commands that verify this component after an agent turn wrote here. A failure warns the
  // model and never blocks the turn.
  "checks": [],
  // MCP servers whose tools the agent can call (each call asks the user first).
  // See docs/agent.md "MCP servers".
  "mcp": {},
  // Root only: commands for thread worktrees (`setup`, `archive`, `run.<name>`).
  "scripts": {},
  // Root only: git-ignored paths (such as `.env`) copied into a new thread worktree.
  "copy": []
  // Written by Connor, not by hand: `spec` (old statements; use `holds` in `.connor.md`),
  // `declaredDeps` (old; use `uses`), `inferredEdges`, `factsHash` and `facts`
  // (`connor approve`).
}
"#;

const AGENTS_TEXT: &str = "# Agent Rules

- Run `connor check` before you finish a change. It must exit 0.
- Each component folder has a `.connor.jsonc` (title, status) and a `.connor.md` (notes, plus the intent in its ```connor block; its `purpose` is the summary line).
- To change intent, edit the ```connor block in `.connor.md`: `uses` for allowed dependencies, `never` for forbidden ones.
";

/// One file `connor init` creates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitFile {
    /// Repo-relative path.
    pub path: String,
    pub content: String,
}

/// The files to create, in order (`.` first, then folders sorted, then `AGENTS.md`).
#[derive(Clone, Debug, Default)]
pub struct InitPlan {
    pub files: Vec<InitFile>,
    /// Files that got the placeholder summary (`purpose` in a new `.connor.md`, else
    /// `oneLiner`); a human should fill them.
    pub placeholders: Vec<String>,
    /// Connor folders (`.connor-state/`, `.connor-cache/`) and the local settings file to
    /// append to `.gitignore`.
    pub gitignore: Vec<String>,
    /// Proposed sub-components for oversized components. Nothing is moved.
    pub splits: Vec<SplitProposal>,
}

/// A new component's `.connor.jsonc` values.
struct NewComponent {
    folder: String,
    title: String,
    one_liner: Option<String>,
}

pub struct InitHelpers;

impl InitHelpers {
    /// Blocking: plans the files to create. Runs the indexers only when there are new
    /// components (their `uses` come from the real dependencies).
    pub fn plan(workspace_root: &Path, scip: &ScipIndex) -> Result<InitPlan, BackendError> {
        let layout = CheckHelpers::layout(workspace_root)?;
        let new = Self::new_components(workspace_root, &layout);
        let edges = Self::edges(workspace_root, scip, &layout.components, &new)?;
        let mut plan = InitPlan::default();
        for component in &new {
            Self::plan_component(workspace_root, component, &edges, &mut plan);
        }
        if !workspace_root.join(AGENTS_FILE).exists() {
            plan.files.push(InitFile {
                path: AGENTS_FILE.to_string(),
                content: AGENTS_TEXT.to_string(),
            });
        }
        plan.gitignore = Self::missing_gitignore_lines(workspace_root);
        plan.splits = layout
            .oversized
            .iter()
            .filter_map(|folder| SplitHelpers::propose(workspace_root, folder))
            .collect();
        Ok(plan)
    }

    /// Writes every planned file. Fails, without overwriting, when one already exists.
    pub fn write(workspace_root: &Path, plan: &InitPlan) -> Result<(), BackendError> {
        for file in &plan.files {
            let path = workspace_root.join(&file.path);
            let io = |source| BackendError::Io {
                path: path.display().to_string(),
                source,
            };
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .and_then(|mut out| out.write_all(file.content.as_bytes()))
                .map_err(io)?;
        }
        Self::append_gitignore(workspace_root)
    }

    /// [`GITIGNORE_LINES`] not in `.gitignore` (a missing file has none). A line counts
    /// with or without the leading and the trailing `/`.
    fn missing_gitignore_lines(workspace_root: &Path) -> Vec<String> {
        let text = std::fs::read_to_string(workspace_root.join(GITIGNORE_FILE)).unwrap_or_default();
        let bare = |line: &str| {
            line.trim()
                .trim_start_matches('/')
                .trim_end_matches('/')
                .to_string()
        };
        let present: BTreeSet<String> = text.lines().map(bare).collect();
        GITIGNORE_LINES
            .into_iter()
            .filter(|line| !present.contains(&bare(line)))
            .map(str::to_string)
            .collect()
    }

    /// Appends the missing [`GITIGNORE_LINES`] (creates `.gitignore` when needed) and keeps
    /// a trailing newline. Does nothing when no line is missing.
    fn append_gitignore(workspace_root: &Path) -> Result<(), BackendError> {
        let missing = Self::missing_gitignore_lines(workspace_root);
        if missing.is_empty() {
            return Ok(());
        }
        let path = workspace_root.join(GITIGNORE_FILE);
        let io = |source| BackendError::Io {
            path: path.display().to_string(),
            source,
        };
        let mut text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(io(err)),
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        for line in missing {
            text.push_str(&line);
            text.push('\n');
        }
        std::fs::write(&path, text).map_err(io)
    }

    /// The root (when it has no `.connor.jsonc`) plus every C0001 folder, sorted.
    fn new_components(
        workspace_root: &Path,
        layout: &crate::check::FolderLayout,
    ) -> Vec<NewComponent> {
        let mut folders: BTreeSet<(String, Option<String>)> = layout
            .uncovered
            .iter()
            .map(|u| (u.folder.clone(), u.manifest.clone()))
            .collect();
        if !layout.components.iter().any(|c| c == ".")
            && !folders.iter().any(|(folder, _)| folder == ".")
        {
            folders.insert((".".to_string(), Self::root_manifest(workspace_root)));
        }
        folders
            .into_iter()
            .map(|(folder, manifest)| NewComponent {
                title: Self::title(workspace_root, &folder),
                one_liner: manifest.and_then(|m| Self::description(&workspace_root.join(m))),
                folder,
            })
            .collect()
    }

    /// Real dependencies between the existing and the new components. Empty (no
    /// indexers run) when there is nothing new.
    fn edges(
        workspace_root: &Path,
        scip: &ScipIndex,
        existing: &[String],
        new: &[NewComponent],
    ) -> Result<Vec<(String, String)>, BackendError> {
        if new.is_empty() {
            return Ok(Vec::new());
        }
        let folders: BTreeSet<&str> = existing
            .iter()
            .map(String::as_str)
            .chain(new.iter().map(|c| c.folder.as_str()))
            .collect();
        let folders: Vec<&str> = folders.into_iter().collect();
        CheckHelpers::dependencies(workspace_root, scip, &folders)
    }

    /// Adds the `.connor.jsonc` and `.connor.md` of one new component, skipping existing files.
    fn plan_component(
        workspace_root: &Path,
        component: &NewComponent,
        edges: &[(String, String)],
        plan: &mut InitPlan,
    ) {
        let NewComponent {
            folder,
            title,
            one_liner,
        } = component;
        let one_liner = one_liner.clone().unwrap_or_else(|| PLACEHOLDER.to_string());
        let dir = workspace_root.join(folder);
        let new_spec = !dir.join(SPEC_FILE).exists();
        // The spec `purpose` is the summary's one source. `oneLiner` is written only
        // beside an existing `.connor.md` that has no `purpose`.
        let needs_one_liner =
            !new_spec && SpecParser::read_purpose(workspace_root, folder).is_none();
        if !dir.join(META_FILE).exists() {
            let path = Self::rel_file(folder, META_FILE);
            if needs_one_liner && one_liner == PLACEHOLDER {
                plan.placeholders.push(path.clone());
            }
            plan.files.push(InitFile {
                path,
                content: Self::connor_text(title, needs_one_liner.then_some(one_liner.as_str())),
            });
        }
        if new_spec {
            let path = Self::rel_file(folder, SPEC_FILE);
            if one_liner == PLACEHOLDER {
                plan.placeholders.push(path.clone());
            }
            let meta = ConnorFolderMeta {
                title: Some(title.clone()),
                one_liner: Some(one_liner),
                declared_deps: edges
                    .iter()
                    .filter(|(from, _)| from == folder)
                    .map(|(_, to)| to.clone())
                    .collect(),
                ..ConnorFolderMeta::default()
            };
            plan.files.push(InitFile {
                path,
                content: MigrateHelpers::spec_document(folder, &meta),
            });
        }
    }

    /// A `.connor.jsonc` with every field of the file, each with a comment above it that
    /// says what it does; `oneLiner` is a field only when given.
    pub fn connor_text(title: &str, one_liner: Option<&str>) -> String {
        let quote = |text: &str| serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
        let mut out = format!("// {title} component metadata (JSONC), written by `connor init`.\n");
        out.push_str(
            "// The comment above each field says what it does. Remove the fields you do not need.\n{\n",
        );
        out.push_str("  // Short name of the component. Required.\n");
        out.push_str(&format!("  \"title\": {},\n", quote(title)));
        if let Some(one_liner) = one_liner {
            out.push_str(
                "  // One sentence about the component. Optional: the `purpose` in `.connor.md` is the\n  // summary line; `oneLiner` is read only when the spec has no `purpose`.\n",
            );
            out.push_str(&format!("  \"oneLiner\": {},\n", quote(one_liner.trim())));
        }
        out.push_str(TEMPLATE);
        out
    }

    /// The `description` of a `Cargo.toml` `[package]`, a `package.json` or a
    /// `pyproject.toml` `[project]`, when present (`go.mod` has none).
    pub fn description(manifest: &Path) -> Option<String> {
        let text = std::fs::read_to_string(manifest).ok()?;
        let description = if manifest.file_name().is_some_and(|n| n == "package.json") {
            let value: Value = serde_json::from_str(&text).ok()?;
            value.get("description")?.as_str()?.to_string()
        } else {
            let table: toml::Table = toml::from_str(&text).ok()?;
            let section = if manifest.file_name().is_some_and(|n| n == "pyproject.toml") {
                "project"
            } else {
                "package"
            };
            table
                .get(section)?
                .get("description")?
                .as_str()?
                .to_string()
        };
        let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
        (!description.is_empty()).then_some(description)
    }

    fn root_manifest(workspace_root: &Path) -> Option<String> {
        ["Cargo.toml", "package.json", "pyproject.toml", "go.mod"]
            .into_iter()
            .find(|m| workspace_root.join(m).is_file())
            .map(str::to_string)
    }

    /// The folder name; for the root, the name of the repo directory.
    fn title(workspace_root: &Path, folder: &str) -> String {
        let path = if folder == "." {
            workspace_root
                .canonicalize()
                .unwrap_or_else(|_| workspace_root.to_path_buf())
        } else {
            workspace_root.join(folder)
        };
        path.file_name()
            .map_or_else(|| "root".to_string(), |n| n.to_string_lossy().into_owned())
    }

    fn rel_file(folder: &str, name: &str) -> String {
        if folder == "." {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn fixture(files: &[(&str, &str)]) -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("init-test");
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    fn paths(plan: &InitPlan) -> Vec<&str> {
        plan.files.iter().map(|f| f.path.as_str()).collect()
    }

    fn rust_analyzer_available() -> bool {
        std::process::Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn description_from_cargo_and_package_json() {
        let dir = fixture(&[
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\ndescription = \"\"\"Does\n  a.\"\"\"\n",
            ),
            ("b/Cargo.toml", "[package]\ndescription.workspace = true\n"),
            ("c/package.json", "{ \"description\": \"Does c\" }"),
            ("d/package.json", "not json"),
            (
                "e/pyproject.toml",
                "[project]\nname = \"e\"\ndescription = \"Does e.\"\n",
            ),
            ("f/go.mod", "module example.com/f\n"),
        ]);
        let get = |p: &str| InitHelpers::description(&dir.join(p));
        assert_eq!(get("a/Cargo.toml").as_deref(), Some("Does a."));
        assert_eq!(get("b/Cargo.toml"), None);
        assert_eq!(get("c/package.json").as_deref(), Some("Does c"));
        assert_eq!(get("d/package.json"), None);
        assert_eq!(get("e/pyproject.toml").as_deref(), Some("Does e."));
        assert_eq!(get("f/go.mod"), None);
        assert_eq!(get("missing/Cargo.toml"), None);
    }

    #[test]
    fn connor_text_is_valid_jsonc() {
        let text = InitHelpers::connor_text("x \"y\"", Some("z"));
        let value = jsonc_parser::parse_to_serde_value(&text, &Default::default())
            .unwrap()
            .unwrap();
        let meta: ConnorFolderMeta = serde_json::from_value(value).unwrap();
        assert_eq!(meta.title.as_deref(), Some("x \"y\""));
        assert_eq!(meta.one_liner.as_deref(), Some("z"));
        assert_eq!(meta.status, Some(crate::scope::ComponentStatus::Draft));
    }

    #[test]
    fn plans_root_and_c0001_folders_without_overwriting() {
        let dir = fixture(&[
            ("web/package.json", "{ \"description\": \"The web app\" }"),
            ("tool/package.json", "{}"),
            (
                "tool/.connor.md",
                "# Tool\n\n```connor\ncomponent tool\n```\n",
            ),
            (
                "done/.connor.jsonc",
                "{ \"title\": \"T\", \"oneLiner\": \"O\" }",
            ),
            ("done/package.json", "{}"),
        ]);
        let plan = InitHelpers::plan(&dir, &ScipIndex::new()).unwrap();
        assert_eq!(
            paths(&plan),
            [
                ".connor.jsonc",
                ".connor.md",
                "tool/.connor.jsonc",
                "web/.connor.jsonc",
                "web/.connor.md",
                "AGENTS.md"
            ]
        );
        assert_eq!(plan.placeholders, [".connor.md", "tool/.connor.jsonc"]);
        // `oneLiner` only beside a spec with no `purpose`.
        assert!(
            !plan.files[3].content.contains("oneLiner"),
            "{}",
            plan.files[3].content
        );
        assert!(
            plan.files[2].content.contains("oneLiner"),
            "{}",
            plan.files[2].content
        );
        assert_eq!(
            plan.files[4].content,
            "# web\n\nThe web app\n\n```connor\ncomponent web\npurpose \"The web app\"\n```\n"
        );
        InitHelpers::write(&dir, &plan).unwrap();
        assert!(InitHelpers::write(&dir, &plan).is_err());
        let again = InitHelpers::plan(&dir, &ScipIndex::new()).unwrap();
        assert!(again.files.is_empty(), "{:?}", paths(&again));
        let report =
            CheckHelpers::run(&dir, &ScipIndex::new(), crate::check::CheckMode::AllStages).unwrap();
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    #[test]
    fn gitignore_gets_only_missing_lines_once() {
        let dir = fixture(&[
            (".connor.jsonc", "{ \"title\": \"T\", \"oneLiner\": \"O\" }"),
            ("AGENTS.md", "# rules\n"),
            (".gitignore", "target\n/.connor-cache"),
        ]);
        let plan = InitHelpers::plan(&dir, &ScipIndex::new()).unwrap();
        assert!(plan.files.is_empty(), "{:?}", paths(&plan));
        assert_eq!(
            plan.gitignore,
            [".connor-state/", ".connor/settings.local.jsonc"]
        );
        InitHelpers::write(&dir, &plan).unwrap();
        let expected = "target\n/.connor-cache\n.connor-state/\n.connor/settings.local.jsonc\n";
        let read = || std::fs::read_to_string(dir.join(".gitignore")).unwrap();
        assert_eq!(read(), expected);
        let again = InitHelpers::plan(&dir, &ScipIndex::new()).unwrap();
        assert!(again.gitignore.is_empty());
        InitHelpers::write(&dir, &plan).unwrap();
        assert_eq!(read(), expected);
    }

    #[test]
    fn gitignore_is_created_when_missing() {
        let dir = fixture(&[("AGENTS.md", "# rules\n")]);
        let plan = InitHelpers::plan(&dir, &ScipIndex::new()).unwrap();
        assert_eq!(
            plan.gitignore,
            [
                ".connor-state/",
                ".connor-cache/",
                ".connor/settings.local.jsonc"
            ]
        );
        InitHelpers::write(&dir, &plan).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(".gitignore")).unwrap(),
            ".connor-state/\n.connor-cache/\n.connor/settings.local.jsonc\n"
        );
    }

    #[test]
    fn allowed_c0001_folder_is_left_alone() {
        let dir = fixture(&[
            (
                ".connor.jsonc",
                "{ \"title\": \"T\", \"oneLiner\": \"O\", \"allow\": [{ \"code\": \"C0001\", \"target\": \"vendor/x\", \"reason\": \"vendored\" }] }",
            ),
            ("vendor/x/Cargo.toml", ""),
            ("AGENTS.md", "# rules\n"),
        ]);
        let plan = InitHelpers::plan(&dir, &ScipIndex::new()).unwrap();
        assert!(plan.files.is_empty(), "{:?}", paths(&plan));
    }

    #[test]
    fn real_index_fills_uses_from_dependencies() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = fixture(&[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
            ),
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\ndescription = \"Calls b\"\n\n[dependencies]\nb = { path = \"../b\" }\n",
            ),
            ("a/src/lib.rs", "pub fn run() -> u8 {\n    b::hello()\n}\n"),
            (
                "b/Cargo.toml",
                "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("b/src/lib.rs", "pub fn hello() -> u8 {\n    1\n}\n"),
        ]);
        let scip = ScipIndex::new();
        let plan = InitHelpers::plan(&dir, &scip).unwrap();
        let spec = plan
            .files
            .iter()
            .find(|f| f.path == "a/.connor.md")
            .unwrap();
        assert_eq!(
            spec.content,
            "# a\n\nCalls b\n\n```connor\ncomponent a\npurpose \"Calls b\"\nuses b\n```\n"
        );
        InitHelpers::write(&dir, &plan).unwrap();
        let report = CheckHelpers::run(&dir, &scip, crate::check::CheckMode::AllStages).unwrap();
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }
}
