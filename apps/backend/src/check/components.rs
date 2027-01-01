use std::path::Path;

use super::diagnostic::{Code, Diagnostic, Stage};
use crate::error::BackendError;
use crate::scope::{AllowEntry, ConnorFolderMeta, META_FILE, ScopeHelpers};
use crate::spec::{SPEC_FILE, Spec, SpecParser};

/// A file in one of these marks a folder as a candidate component.
const MANIFESTS: [&str; 4] = ["Cargo.toml", "package.json", "pyproject.toml", "go.mod"];
/// A file with one of these extensions is source code.
const SOURCE_EXTS: [&str; 11] = [
    "rs", "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "py", "go",
];
/// Folders with these names, and everything in them, are never components.
const SUPPORT_DIRS: [&str; 8] = [
    "tests",
    "test",
    "__tests__",
    "fixture",
    "fixtures",
    "testdata",
    "examples",
    "benches",
];
/// C0014 limits for the code a component owns directly (tests do not count).
const MAX_OWN_FILES: usize = 40;
const MAX_OWN_LINES: usize = 10_000;
/// C0014 limit for one source file (tests and a Rust file's `#[cfg(test)]` part do not count).
const MAX_FILE_LINES: usize = 1_500;

/// A folder that owns a `.connor.jsonc` file.
#[derive(Clone, Debug)]
pub struct Component {
    /// Repo-relative folder, `.` for the root.
    pub folder: String,
    /// `None` when the `.connor.jsonc` file failed to parse.
    pub meta: Option<ConnorFolderMeta>,
    /// The parsed `.connor.md`, when the folder has a valid one.
    pub spec: Option<Spec>,
}

/// One declared folder (a `uses` or `never` entry) and where it was written.
#[derive(Clone, Debug)]
pub struct Declared {
    pub folder: String,
    pub line: Option<usize>,
    /// `never direct`: forbids only a direct dependency, not a chain.
    pub direct: bool,
}

/// A component's declared intent, from `.connor.md` when present, else from `.connor.jsonc`.
#[derive(Clone, Debug)]
pub struct Intent {
    /// The file the entries come from (for diagnostics).
    pub file: String,
    pub from_spec: bool,
    pub uses: Vec<Declared>,
    pub never: Vec<Declared>,
    pub allows: Vec<(AllowEntry, Option<usize>)>,
}

impl Component {
    /// The summary line: the spec `purpose` (its one source), else the `oneLiner`.
    pub fn summary(&self) -> Option<String> {
        let purpose = self.spec.as_ref().and_then(|s| s.purpose.clone());
        purpose
            .or_else(|| self.meta.as_ref().and_then(|m| m.one_liner.clone()))
            .filter(|s| !s.trim().is_empty())
    }

    /// `None` when neither file could be read.
    pub fn intent(&self) -> Option<Intent> {
        if let Some(spec) = &self.spec {
            let declared = |r: &crate::spec::FolderRef| Declared {
                folder: r.folder.clone(),
                line: Some(r.line),
                direct: r.direct,
            };
            return Some(Intent {
                file: ComponentHelpers::rel_file(&self.folder, SPEC_FILE),
                from_spec: true,
                uses: spec.uses.iter().map(declared).collect(),
                never: spec.never.iter().map(declared).collect(),
                allows: spec
                    .allows
                    .iter()
                    .map(|a| {
                        let entry = AllowEntry {
                            code: a.code.clone(),
                            target: a.target.clone(),
                            reason: Some(a.reason.clone()),
                            until: a.until.clone(),
                            issue: a.issue.clone(),
                        };
                        (entry, Some(a.line))
                    })
                    .collect(),
            });
        }
        let meta = self.meta.as_ref()?;
        Some(Intent {
            file: ComponentHelpers::rel_file(&self.folder, META_FILE),
            from_spec: false,
            uses: meta
                .declared_deps
                .iter()
                .map(|d| Declared {
                    folder: ScopeHelpers::normalize_rel_folder(d),
                    line: None,
                    direct: false,
                })
                .collect(),
            never: Vec::new(),
            allows: meta.allow.iter().map(|a| (a.clone(), None)).collect(),
        })
    }
}

/// The spec `purpose` as loading sees it.
#[derive(Clone, Copy)]
enum Purpose<'a> {
    /// No spec, or a valid spec: its `purpose`, if any.
    Known(Option<&'a str>),
    /// The spec does not parse.
    Unknown,
}

/// What the walk records for one folder.
pub(super) struct FolderFacts {
    folder: String,
    has_connor: bool,
    has_spec: bool,
    manifest: Option<&'static str>,
    /// Source files directly in the folder, sorted.
    sources: Vec<String>,
}

/// Components plus the diagnostics found while loading their `.connor.jsonc` files.
pub(super) struct LoadedComponents {
    pub components: Vec<Component>,
    pub diagnostics: Vec<Diagnostic>,
}

pub(super) struct ComponentHelpers;

impl ComponentHelpers {
    /// Facts for every folder from [`ScopeHelpers::walk_folders`].
    pub(super) fn scan(workspace_root: &Path) -> Result<Vec<FolderFacts>, BackendError> {
        Ok(ScopeHelpers::walk_folders(workspace_root)?
            .into_iter()
            .map(|folder| {
                let dir = workspace_root.join(&folder);
                FolderFacts {
                    has_connor: dir.join(META_FILE).is_file(),
                    has_spec: dir.join(SPEC_FILE).is_file(),
                    manifest: MANIFESTS.into_iter().find(|m| dir.join(m).is_file()),
                    sources: Self::source_files(&dir),
                    folder,
                }
            })
            .collect())
    }

    /// C0001: a folder with a package manifest or source files but no `.connor.jsonc` file.
    /// A package's `src` belongs to the package, and test and fixture folders need none.
    /// A folder whose name the spec DSL cannot express (a route group `(auth)`, `[...slug]`)
    /// needs none either: its code belongs to the enclosing component. `connor init` reads
    /// this list, so it never writes a component the parser rejects.
    /// The nearest enclosing component may allow it.
    pub(super) fn missing_connor(folders: &[FolderFacts]) -> Vec<Diagnostic> {
        folders
            .iter()
            .filter(|f| !f.has_connor && SpecParser::folder_is_valid(&f.folder))
            .filter_map(|f| {
                let (marker, what) = Self::marker(f, folders)?;
                let enclosing = folders
                    .iter()
                    .filter(|c| c.has_connor && Self::is_inside(&f.folder, &c.folder))
                    .max_by_key(|c| (c.folder != ".", c.folder.len()))
                    .map(|c| c.folder.clone());
                Some(Diagnostic {
                    file: Self::rel_file(&f.folder, &marker),
                    line: None,
                    code: Code::C0001,
                    message: format!("folder `{}` has {what} but no `{META_FILE}` file", f.folder),
                    help: Some(format!(
                        "add `{}` with `title` (and `purpose` in `.connor.md`)",
                        Self::rel_file(&f.folder, META_FILE)
                    )),
                    component: enclosing,
                    target: Some(f.folder.clone()),
                    stage: Stage::Metadata,
                })
            })
            .collect()
    }

    /// The file that makes `f` need a `.connor.jsonc`, and how a finding describes it.
    fn marker(f: &FolderFacts, folders: &[FolderFacts]) -> Option<(String, String)> {
        if let Some(manifest) = f.manifest {
            return Some((manifest.to_string(), format!("`{manifest}`")));
        }
        if Self::is_support(&f.folder) || Self::is_package_src(f, folders) {
            return None;
        }
        let first = f.sources.first()?;
        Some((first.clone(), format!("source files (`{first}`)")))
    }

    fn is_support(folder: &str) -> bool {
        folder.split('/').any(|part| SUPPORT_DIRS.contains(&part))
    }

    /// True for `<package>/src`, which holds the code of the package beside it.
    fn is_package_src(f: &FolderFacts, folders: &[FolderFacts]) -> bool {
        let parent = match f.folder.rsplit_once('/') {
            Some((parent, "src")) => parent,
            None if f.folder == "src" => ".",
            _ => return false,
        };
        folders
            .iter()
            .any(|p| p.folder == parent && p.manifest.is_some())
    }

    /// True when `path` names a Rust, TypeScript, JavaScript, Python or Go file.
    fn is_source(name: &str) -> bool {
        name.rsplit_once('.')
            .is_some_and(|(_, ext)| SOURCE_EXTS.contains(&ext))
    }

    fn is_test_file(name: &str) -> bool {
        name.contains(".test.") || name.contains(".spec.") || name.contains("_test.")
    }

    fn source_files(dir: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| Self::is_source(name))
            .collect();
        names.sort();
        names
    }

    /// Lines of a source file that C0014 counts for one file: in a Rust file, only the
    /// lines before the first `#[cfg(test)]` line.
    fn file_lines(name: &str, text: &str) -> usize {
        let lines = text.lines();
        if name.ends_with(".rs") {
            lines
                .take_while(|line| !line.trim_start().starts_with("#[cfg(test)]"))
                .count()
        } else {
            lines.count()
        }
    }

    /// C0014: a component that owns more code than one component should. Owned code is
    /// its source files outside child components, without tests. Also one finding for
    /// each owned source file over [`MAX_FILE_LINES`] lines; its target is the file.
    pub(super) fn oversized(workspace_root: &Path, folders: &[FolderFacts]) -> Vec<Diagnostic> {
        let mut owned: std::collections::BTreeMap<&str, (usize, usize)> = Default::default();
        let mut big_files = Vec::new();
        for f in folders.iter().filter(|f| !Self::is_support(&f.folder)) {
            let owner = folders
                .iter()
                .filter(|c| {
                    c.has_connor && (c.folder == f.folder || Self::is_inside(&f.folder, &c.folder))
                })
                .max_by_key(|c| (c.folder != ".", c.folder.len()));
            let Some(owner) = owner else {
                continue;
            };
            let total = owned.entry(owner.folder.as_str()).or_default();
            for name in f.sources.iter().filter(|name| !Self::is_test_file(name)) {
                let path = workspace_root.join(&f.folder).join(name);
                let text = std::fs::read_to_string(path).unwrap_or_default();
                total.0 += 1;
                total.1 += text.lines().count();
                let lines = Self::file_lines(name, &text);
                if lines > MAX_FILE_LINES {
                    let file = Self::rel_file(&f.folder, name);
                    big_files.push(Diagnostic {
                        file: file.clone(),
                        line: None,
                        code: Code::C0014,
                        message: format!(
                            "file `{file}` has {lines} lines (limit: {MAX_FILE_LINES} lines)"
                        ),
                        help: Some("split the file into smaller modules".to_string()),
                        component: Some(owner.folder.clone()),
                        target: Some(file),
                        stage: Stage::Metadata,
                    });
                }
            }
        }
        let components = owned
            .into_iter()
            .filter(|(_, (files, lines))| *files > MAX_OWN_FILES || *lines > MAX_OWN_LINES)
            .map(|(folder, (files, lines))| Diagnostic {
                file: Self::rel_file(folder, META_FILE),
                line: None,
                code: Code::C0014,
                message: format!(
                    "component `{folder}` owns {files} source files and {lines} lines (limits: {MAX_OWN_FILES} files, {MAX_OWN_LINES} lines)"
                ),
                help: Some("move the code into sub-folders; each one becomes a component (`connor init` proposes a split)".to_string()),
                component: Some(folder.to_string()),
                target: Some(folder.to_string()),
                stage: Stage::Metadata,
            });
        components.chain(big_files).collect()
    }

    /// True when `path` is a package manifest (repo-relative).
    pub(super) fn is_manifest(path: &str) -> bool {
        MANIFESTS
            .iter()
            .any(|m| path == *m || path.ends_with(&format!("/{m}")))
    }

    /// Reads every `.connor.jsonc` file. C0002 covers parse errors and missing fields.
    pub(super) fn load(
        workspace_root: &Path,
        folders: &[FolderFacts],
    ) -> Result<LoadedComponents, BackendError> {
        let mut components = Vec::new();
        let mut diagnostics = Vec::new();
        for facts in folders.iter().filter(|f| f.has_connor) {
            let file = Self::rel_file(&facts.folder, META_FILE);
            let path = workspace_root.join(&file);
            let raw = std::fs::read_to_string(&path).map_err(|source| BackendError::Io {
                path: path.display().to_string(),
                source,
            })?;
            let spec_errors = diagnostics.len();
            let spec = if facts.has_spec {
                Self::load_spec(workspace_root, &facts.folder, &mut diagnostics)?
            } else {
                None
            };
            let purpose = match &spec {
                Some(spec) => Purpose::Known(spec.purpose.as_deref()),
                // A spec that does not parse already has C0008; its purpose is unknown.
                None if diagnostics.len() > spec_errors => Purpose::Unknown,
                None => Purpose::Known(None),
            };
            let meta = match Self::parse_meta(&file, &raw) {
                Ok(meta) => {
                    diagnostics.extend(Self::missing_fields(&file, &meta, purpose));
                    diagnostics.extend(Self::summary_twice(&facts.folder, &meta, purpose));
                    Some(meta)
                }
                Err(diagnostic) => {
                    diagnostics.push(diagnostic);
                    None
                }
            };
            if spec.is_some()
                && let Some(meta) = &meta
                && (!meta.declared_deps.is_empty() || !meta.allow.is_empty())
            {
                diagnostics.push(Diagnostic {
                    file: file.clone(),
                    line: None,
                    code: Code::C0009,
                    message: format!("dependencies are declared in both `{META_FILE}` and `{SPEC_FILE}`"),
                    help: Some(format!("keep `uses` / `allow` in `{SPEC_FILE}`; remove `declaredDeps` / `allow` from `{META_FILE}`")),
                    component: None,
                    target: None,
                    stage: Stage::Metadata,
                });
            }
            if let Some(meta) = &meta
                && !meta.spec.is_empty()
            {
                diagnostics.push(super::evidence::StatementClaims::prose_warning(
                    &file,
                    &facts.folder,
                    meta.spec.len(),
                ));
            }
            components.push(Component {
                folder: facts.folder.clone(),
                meta,
                spec,
            });
        }
        for facts in folders.iter().filter(|f| f.has_spec && !f.has_connor) {
            diagnostics.push(Diagnostic {
                file: Self::rel_file(&facts.folder, SPEC_FILE),
                line: None,
                code: Code::C0008,
                message: format!(
                    "folder `{}` has `{SPEC_FILE}` but no `{META_FILE}`",
                    facts.folder
                ),
                help: Some(format!(
                    "add `{}` with `title` (and `purpose` in `.connor.md`)",
                    Self::rel_file(&facts.folder, META_FILE)
                )),
                component: None,
                target: None,
                stage: Stage::Metadata,
            });
        }
        Ok(LoadedComponents {
            components,
            diagnostics,
        })
    }

    /// Parses `<folder>/.connor.md`; errors become C0008 with their line.
    pub(super) fn load_spec(
        workspace_root: &Path,
        folder: &str,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Option<Spec>, BackendError> {
        let file = Self::rel_file(folder, SPEC_FILE);
        let path = workspace_root.join(&file);
        let text = std::fs::read_to_string(&path).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })?;
        match SpecParser::parse(&text, folder) {
            Ok(spec) => Ok(Some(spec)),
            Err(errors) => {
                diagnostics.extend(errors.into_iter().map(|e| Diagnostic {
                    file: file.clone(),
                    line: Some(e.line),
                    code: Code::C0008,
                    message: e.message,
                    help: Some(format!(
                        "see the spec grammar for the ```connor block (column {})",
                        e.column
                    )),
                    component: None,
                    target: None,
                    stage: Stage::Metadata,
                }));
                Ok(None)
            }
        }
    }

    fn parse_meta(file: &str, raw: &str) -> Result<ConnorFolderMeta, Diagnostic> {
        let invalid = |line: Option<usize>, message: String| Diagnostic {
            file: file.to_string(),
            line,
            code: Code::C0002,
            message,
            help: Some(format!("`{META_FILE}` must be a JSONC object")),
            component: None,
            target: None,
            stage: Stage::Metadata,
        };
        let value =
            jsonc_parser::parse_to_serde_value(raw, &Default::default()).map_err(|err| {
                invalid(
                    Some(err.line_display()),
                    format!("invalid JSONC: {}", err.kind()),
                )
            })?;
        let Some(value) = value else {
            return Ok(ConnorFolderMeta::default());
        };
        serde_json::from_value(value)
            .map_err(|err| invalid(None, format!("invalid `{META_FILE}` content: {err}")))
    }

    /// C0026: `oneLiner` and the spec `purpose` both exist and differ. `purpose` is the
    /// one source; `connor check --fix` removes `oneLiner`.
    fn summary_twice(
        folder: &str,
        meta: &ConnorFolderMeta,
        purpose: Purpose<'_>,
    ) -> Option<Diagnostic> {
        let Purpose::Known(Some(purpose)) = purpose else {
            return None;
        };
        let one_liner = meta.one_liner.as_deref()?;
        if one_liner.trim().is_empty() || one_liner.trim() == purpose.trim() {
            return None;
        }
        Some(Diagnostic {
            file: Self::rel_file(folder, META_FILE),
            line: None,
            code: Code::C0026,
            message: format!(
                "`oneLiner` differs from the `purpose` in `{SPEC_FILE}`: \"{}\" against \"{}\"",
                one_liner.trim(),
                purpose.trim()
            ),
            help: Some(format!(
                "`purpose` is the source: remove `oneLiner` from `{META_FILE}` (`connor check --fix` does it)"
            )),
            component: Some(folder.to_string()),
            target: Some(folder.to_string()),
            stage: Stage::Metadata,
        })
    }

    fn missing_fields(
        file: &str,
        meta: &ConnorFolderMeta,
        purpose: Purpose<'_>,
    ) -> Vec<Diagnostic> {
        let empty = |command: &[String]| command.first().is_none_or(|p| p.trim().is_empty());
        let hooks = meta.hooks.iter().map(|h| ("hook", h.command.as_slice()));
        let checks = meta.checks.iter().map(|c| ("check", c.command.as_slice()));
        let numbered = hooks
            .enumerate()
            .chain(checks.enumerate())
            .map(|(index, (kind, command))| (format!("{kind} {}", index + 1), command));
        let mcp = meta
            .mcp
            .iter()
            .map(|(name, server)| (format!("MCP server `{name}`"), server.command.as_slice()));
        let empty_hooks = numbered
            .chain(mcp)
            .filter(|(_, command)| empty(command))
            .map(|(what, _)| Diagnostic {
                file: file.to_string(),
                line: None,
                code: Code::C0002,
                message: format!("{what} has an empty `command`"),
                help: Some("set `command` to a program and its arguments, e.g. [\"scripts/hooks/check.sh\"]".to_string()),
                component: None,
                target: None,
                stage: Stage::Metadata,
            });
        let blank = |value: Option<&str>| value.is_none_or(|v| v.trim().is_empty());
        // `oneLiner` is optional when the spec has a `purpose` (or the spec is broken).
        let summary_missing =
            blank(meta.one_liner.as_deref()) && matches!(purpose, Purpose::Known(p) if blank(p));
        [
            ("title", blank(meta.title.as_deref()), "add a non-empty `\"title\"` string".to_string()),
            ("oneLiner", summary_missing, format!("add `purpose \"<one line>\"` to the ```connor block of `{SPEC_FILE}`, or a non-empty `\"oneLiner\"` string")),
        ]
            .into_iter()
            .filter(|(_, missing, _)| *missing)
            .map(|(field, _, help)| Diagnostic {
                file: file.to_string(),
                line: None,
                code: Code::C0002,
                message: format!("missing required field `{field}`"),
                help: Some(help),
                component: None,
                target: None,
                stage: Stage::Metadata,
            })
            .chain(empty_hooks)
            .collect()
    }

    /// True when `path` is strictly inside `folder` (everything but `.` is inside `.`).
    pub(super) fn is_inside(path: &str, folder: &str) -> bool {
        if folder == "." {
            return path != ".";
        }
        path.strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
    }

    /// `name` inside `folder`, repo-relative (`name` alone for the root).
    pub(super) fn rel_file(folder: &str, name: &str) -> String {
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

    #[test]
    fn inside_means_strictly_below_the_folder() {
        assert!(ComponentHelpers::is_inside("a/b", "a"));
        assert!(ComponentHelpers::is_inside("a/b/c.rs", "a/b"));
        assert!(ComponentHelpers::is_inside("x", "."));
        assert!(!ComponentHelpers::is_inside("a", "a"));
        assert!(!ComponentHelpers::is_inside("ab/c", "a"));
        assert!(!ComponentHelpers::is_inside("a", "a/b"));
        assert!(!ComponentHelpers::is_inside(".", "."));
    }

    #[test]
    fn folders_the_spec_cannot_name_are_not_c0001() {
        let facts = |folder: &str, manifest: Option<&'static str>, sources: &[&str]| FolderFacts {
            folder: folder.to_string(),
            has_connor: false,
            has_spec: false,
            manifest,
            sources: sources.iter().map(|s| s.to_string()).collect(),
        };
        let folders = vec![
            facts("web/routes/[a:b]", None, &["page.tsx"]),
            facts("web/a, b", None, &["page.tsx"]),
            facts("web/a|b", None, &["page.tsx"]),
            facts("web/routes/(auth)", None, &["page.tsx"]),
            facts("apps/cli", Some("Cargo.toml"), &[]),
        ];
        let targets: Vec<String> = ComponentHelpers::missing_connor(&folders)
            .into_iter()
            .filter_map(|d| d.target)
            .collect();
        // A route group is a component now: only the folders the DSL cannot name are skipped.
        assert_eq!(targets, ["web/routes/(auth)", "apps/cli"]);
    }

    #[test]
    fn mcp_server_with_empty_command_is_c0002() {
        let file = ".connor.jsonc";
        let meta = ComponentHelpers::parse_meta(
            file,
            r#"{ "title": "T", "oneLiner": "O", "mcp": { "docs": { "command": [] }, "ok": { "command": ["docs-mcp"] } } }"#,
        )
        .unwrap();
        let found = ComponentHelpers::missing_fields(file, &meta, Purpose::Known(None));
        let messages: Vec<(Code, &str)> =
            found.iter().map(|d| (d.code, d.message.as_str())).collect();
        assert_eq!(
            messages,
            [(Code::C0002, "MCP server `docs` has an empty `command`")]
        );
    }
}
