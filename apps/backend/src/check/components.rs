use std::path::Path;

use super::diagnostic::{Code, Diagnostic, Stage};
use crate::error::BackendError;
use crate::scope::{AllowEntry, ConnorFolderMeta, META_FILE, ScopeHelpers};
use crate::spec::{SPEC_FILE, Spec, SpecParser};

/// A file in one of these marks a folder as a candidate component.
const MANIFESTS: [&str; 2] = ["Cargo.toml", "package.json"];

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
    /// `None` when neither file could be read.
    pub fn intent(&self) -> Option<Intent> {
        if let Some(spec) = &self.spec {
            let declared = |r: &crate::spec::FolderRef| Declared {
                folder: r.folder.clone(),
                line: Some(r.line),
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
                })
                .collect(),
            never: Vec::new(),
            allows: meta.allow.iter().map(|a| (a.clone(), None)).collect(),
        })
    }
}

/// What the walk records for one folder.
pub(super) struct FolderFacts {
    folder: String,
    has_connor: bool,
    has_spec: bool,
    manifest: Option<&'static str>,
}

/// Components plus the diagnostics found while loading their `.connor.jsonc` files.
pub(super) struct LoadedComponents {
    pub components: Vec<Component>,
    pub diagnostics: Vec<Diagnostic>,
}

pub(super) struct ComponentHelpers;

impl ComponentHelpers {
    /// Facts for every folder from [`ScopeHelpers::walk_folders`] (shared with the chart).
    pub(super) fn scan(workspace_root: &Path) -> Result<Vec<FolderFacts>, BackendError> {
        Ok(ScopeHelpers::walk_folders(workspace_root)?
            .into_iter()
            .map(|folder| {
                let dir = workspace_root.join(&folder);
                FolderFacts {
                    has_connor: dir.join(META_FILE).is_file(),
                    has_spec: dir.join(SPEC_FILE).is_file(),
                    manifest: MANIFESTS.into_iter().find(|m| dir.join(m).is_file()),
                    folder,
                }
            })
            .collect())
    }

    /// C0001: a folder with a package manifest but no `.connor.jsonc` file. The nearest
    /// enclosing component may allow it.
    pub(super) fn missing_connor(folders: &[FolderFacts]) -> Vec<Diagnostic> {
        folders
            .iter()
            .filter(|f| !f.has_connor)
            .filter_map(|f| {
                let manifest = f.manifest?;
                let enclosing = folders
                    .iter()
                    .filter(|c| c.has_connor && Self::is_inside(&f.folder, &c.folder))
                    .max_by_key(|c| (c.folder != ".", c.folder.len()))
                    .map(|c| c.folder.clone());
                Some(Diagnostic {
                    file: Self::rel_file(&f.folder, manifest),
                    line: None,
                    code: Code::C0001,
                    message: format!(
                        "folder `{}` has `{manifest}` but no `{META_FILE}` file",
                        f.folder
                    ),
                    help: Some(format!(
                        "add `{}` with `title` and `oneLiner`",
                        Self::rel_file(&f.folder, META_FILE)
                    )),
                    component: enclosing,
                    target: Some(f.folder.clone()),
                    stage: Stage::Metadata,
                })
            })
            .collect()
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
            let meta = match Self::parse_meta(&file, &raw) {
                Ok(meta) => {
                    diagnostics.extend(Self::missing_fields(&file, &meta));
                    Some(meta)
                }
                Err(diagnostic) => {
                    diagnostics.push(diagnostic);
                    None
                }
            };
            let spec = if facts.has_spec {
                Self::load_spec(workspace_root, &facts.folder, &mut diagnostics)?
            } else {
                None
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
                    "add `{}` with `title` and `oneLiner`",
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

    fn missing_fields(file: &str, meta: &ConnorFolderMeta) -> Vec<Diagnostic> {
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
        [("title", &meta.title), ("oneLiner", &meta.one_liner)]
            .into_iter()
            .filter(|(_, value)| value.as_deref().is_none_or(|v| v.trim().is_empty()))
            .map(|(field, _)| Diagnostic {
                file: file.to_string(),
                line: None,
                code: Code::C0002,
                message: format!("missing required field `{field}`"),
                help: Some(format!("add a non-empty `\"{field}\"` string")),
                component: None,
                target: None,
                stage: Stage::Metadata,
            })
            .chain(empty_hooks)
            .collect()
    }

    /// True when `path` is strictly inside `folder` (everything but `.` is inside `.`).
    pub(super) fn is_inside(path: &str, folder: &str) -> bool {
        folder == "." && path != "." || path.starts_with(&format!("{folder}/"))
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
    fn mcp_server_with_empty_command_is_c0002() {
        let file = ".connor.jsonc";
        let meta = ComponentHelpers::parse_meta(
            file,
            r#"{ "title": "T", "oneLiner": "O", "mcp": { "docs": { "command": [] }, "ok": { "command": ["docs-mcp"] } } }"#,
        )
        .unwrap();
        let found = ComponentHelpers::missing_fields(file, &meta);
        let messages: Vec<(Code, &str)> =
            found.iter().map(|d| (d.code, d.message.as_str())).collect();
        assert_eq!(
            messages,
            [(Code::C0002, "MCP server `docs` has an empty `command`")]
        );
    }
}
