//! `connor spec migrate`: move intent from `.connor.jsonc` (`declaredDeps`, `allow`, and `oneLiner` as
//! `purpose`) into a new `.connor.md`, and the prose `spec` statements into the block as
//! `unverified` lines (also into an existing `.connor.md`). `.connor.jsonc` is edited in
//! place (comments and layout kept).

use std::path::Path;

use super::editor::SpecEditor;
use super::markdown::{SpecDocument, SpecMarkdown};
use super::{Quote, SPEC_FILE};
use crate::error::BackendError;
use crate::scope::{AtomicFile, ConnorFolderMeta, ConnorMetaLock, META_FILE, ScopeHelpers};

/// What happened to one component.
#[derive(Debug, PartialEq, Eq)]
pub enum MigrateOutcome {
    /// Wrote `.connor.md` and removed the moved keys from `.connor.jsonc`.
    Migrated,
    /// Added the `spec` statements to the existing `.connor.md` as `unverified` lines and
    /// removed `spec` from `.connor.jsonc`.
    MovedStatements,
    /// Already has a `.connor.md` and no `spec` statements; nothing changed.
    HasSpec,
}

/// The reason a migrated statement gets: it has no evidence yet.
pub const MIGRATED_REASON: &str = "migrated, no evidence yet";

pub struct MigrateHelpers;

impl MigrateHelpers {
    /// Migrates one component folder. `meta` is its parsed `.connor.jsonc`.
    pub fn migrate(
        workspace_root: &Path,
        folder: &str,
        meta: &ConnorFolderMeta,
    ) -> Result<MigrateOutcome, BackendError> {
        let dir = workspace_root.join(folder);
        let spec_path = dir.join(SPEC_FILE);
        let has_spec = spec_path.exists();
        if has_spec && meta.spec.is_empty() {
            return Ok(MigrateOutcome::HasSpec);
        }
        let _lock = ConnorMetaLock::acquire(workspace_root, folder)?;
        let connor_path = dir.join(META_FILE);
        let read = |path: &Path| {
            std::fs::read_to_string(path).map_err(|source| BackendError::Io {
                path: path.display().to_string(),
                source,
            })
        };
        let write = |path: &Path, text: &str| {
            AtomicFile::write(path, text.as_bytes()).map_err(|source| BackendError::Io {
                path: path.display().to_string(),
                source,
            })
        };
        let keys: &[&str] = if has_spec {
            &["spec"]
        } else {
            &["declaredDeps", "allow", "oneLiner", "spec"]
        };
        let edited =
            Self::strip_keys(&read(&connor_path)?, keys).map_err(|reason| BackendError::Jsonc {
                path: connor_path.display().to_string(),
                reason,
            })?;
        if !has_spec {
            write(&spec_path, &Self::spec_document(folder, meta))?;
            write(&connor_path, &edited)?;
            return Ok(MigrateOutcome::Migrated);
        }
        let text = read(&spec_path)?;
        let updated =
            SpecEditor::append(&text, folder, &Self::statements(meta)).ok_or_else(|| {
                BackendError::Jsonc {
                    path: spec_path.display().to_string(),
                    reason: format!(
                        "`{SPEC_FILE}` does not parse; fix it, then run `connor spec migrate` again"
                    ),
                }
            })?;
        write(&spec_path, &updated)?;
        write(&connor_path, &edited)?;
        Ok(MigrateOutcome::MovedStatements)
    }

    /// One `unverified "<text>" reason "migrated, no evidence yet"` per `spec` statement,
    /// in order; a repeated statement is written once.
    fn statements(meta: &ConnorFolderMeta) -> Vec<String> {
        let mut seen = std::collections::BTreeSet::new();
        meta.spec
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && seen.insert(*s))
            .map(|s| {
                format!(
                    "unverified {} reason {}",
                    Quote::text(s),
                    Quote::text(MIGRATED_REASON)
                )
            })
            .collect()
    }

    /// A `.connor.md` for `meta`: its `title` (else the folder) as the heading, its `oneLiner`
    /// as prose, and the spec block.
    pub fn spec_document(folder: &str, meta: &ConnorFolderMeta) -> String {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let title = meta
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(&folder);
        SpecMarkdown::render(&SpecDocument {
            title,
            prose: meta.one_liner.as_deref(),
            dsl: &Self::spec_text(&folder, meta),
        })
    }

    /// The spec DSL equivalent of `meta`'s `oneLiner`, `declaredDeps` and `allow`.
    fn spec_text(folder: &str, meta: &ConnorFolderMeta) -> String {
        let quote = |text: &str| format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
        let mut out = format!("component {}\n", ScopeHelpers::normalize_rel_folder(folder));
        if let Some(purpose) = meta.one_liner.as_deref().filter(|p| !p.trim().is_empty()) {
            out.push_str(&format!("purpose {}\n", quote(purpose.trim())));
        }
        let mut uses: Vec<String> = meta
            .declared_deps
            .iter()
            .map(|d| ScopeHelpers::normalize_rel_folder(d))
            .collect();
        uses.sort();
        uses.dedup();
        if !uses.is_empty() {
            out.push_str(&format!("uses {}\n", uses.join(", ")));
        }
        for allow in &meta.allow {
            let reason = allow
                .reason
                .as_deref()
                .unwrap_or("migrated without a reason");
            let until = allow
                .until
                .as_deref()
                .map_or(String::new(), |d| format!(" until {}", d.trim()));
            let issue = allow
                .issue
                .as_deref()
                .map_or(String::new(), |i| format!(" issue {}", i.trim()));
            out.push_str(&format!(
                "allow {} {} reason {}{until}{issue}\n",
                allow.code.trim(),
                ScopeHelpers::normalize_rel_folder(&allow.target),
                quote(reason)
            ));
        }
        for line in Self::statements(meta) {
            out.push_str(&line);
            out.push('\n');
        }
        out
    }

    /// Removes `keys` from the `.connor.jsonc` text, comments and layout kept.
    fn strip_keys(raw: &str, keys: &[&str]) -> Result<String, String> {
        ScopeHelpers::remove_meta_keys(raw, keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::AllowEntry;

    #[test]
    fn spec_text_and_in_place_strip() {
        let dir = crate::scope::TestRepo::new("migrate-test");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let raw = "// keep me\n{\n  \"title\": \"A\",\n  \"oneLiner\": \"Does \\\"a\\\"\",\n  \"declaredDeps\": [\"z\", \"b/\"],\n  \"allow\": [{ \"code\": \"C0004\", \"target\": \"c\", \"reason\": \"later\" }],\n  \"status\": \"approved\"\n}\n";
        std::fs::write(dir.join("a/.connor.jsonc"), raw).unwrap();
        let meta = ConnorFolderMeta {
            title: Some("A".to_string()),
            one_liner: Some("Does \"a\"".to_string()),
            declared_deps: vec!["z".to_string(), "b/".to_string()],
            allow: vec![AllowEntry {
                code: "C0004".to_string(),
                target: "c".to_string(),
                reason: Some("later".to_string()),
                until: Some("2027-01-31".to_string()),
                issue: Some("#7".to_string()),
            }],
            ..ConnorFolderMeta::default()
        };
        assert_eq!(
            MigrateHelpers::migrate(&dir, "a", &meta).unwrap(),
            MigrateOutcome::Migrated
        );
        let spec = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        assert_eq!(
            spec,
            "# A\n\nDoes \"a\"\n\n```connor\ncomponent a\npurpose \"Does \\\"a\\\"\"\nuses b, z\nallow C0004 c reason \"later\" until 2027-01-31 issue #7\n```\n"
        );
        assert!(crate::spec::SpecParser::parse(&spec, "a").is_ok());
        let connor = std::fs::read_to_string(dir.join("a/.connor.jsonc")).unwrap();
        assert!(connor.starts_with("// keep me\n"), "{connor}");
        assert!(
            !connor.contains("declaredDeps")
                && !connor.contains("\"allow\"")
                && !connor.contains("oneLiner"),
            "{connor}"
        );
        assert!(connor.contains("\"status\": \"approved\""), "{connor}");
        assert_eq!(
            MigrateHelpers::migrate(&dir, "a", &meta).unwrap(),
            MigrateOutcome::HasSpec
        );
    }

    #[test]
    fn statements_move_into_an_existing_spec_in_order() {
        let dir = crate::scope::TestRepo::new("migrate-statements");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let raw = "// keep me\n{\n  \"title\": \"A\",\n  // the rules\n  \"spec\": [\"Never writes\", \"Says \\\"hi\\\"\"],\n  \"status\": \"approved\"\n}\n";
        std::fs::write(dir.join("a/.connor.jsonc"), raw).unwrap();
        let md = "# A\n\nProse.\n\n```connor\n# head\ncomponent a\nuses b  # why\n```\n\nTail.\n";
        std::fs::write(dir.join("a/.connor.md"), md).unwrap();
        let meta = ConnorFolderMeta {
            title: Some("A".to_string()),
            spec: vec![
                "Never writes".to_string(),
                "Says \"hi\"".to_string(),
                "Never writes".to_string(),
            ],
            ..ConnorFolderMeta::default()
        };
        assert_eq!(
            MigrateHelpers::migrate(&dir, "a", &meta).unwrap(),
            MigrateOutcome::MovedStatements
        );
        let spec = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        assert_eq!(
            spec,
            "# A\n\nProse.\n\n```connor\n# head\ncomponent a\nuses b  # why\nunverified \"Never writes\" reason \"migrated, no evidence yet\"\nunverified \"Says \\\"hi\\\"\" reason \"migrated, no evidence yet\"\n```\n\nTail.\n"
        );
        let parsed = crate::spec::SpecParser::parse(&spec, "a").unwrap();
        assert_eq!(parsed.unverified[1].text, "Says \"hi\"");
        let connor = std::fs::read_to_string(dir.join("a/.connor.jsonc")).unwrap();
        assert!(connor.starts_with("// keep me\n"), "{connor}");
        assert!(!connor.contains("\"spec\""), "{connor}");
        assert!(connor.contains("\"status\": \"approved\""), "{connor}");
        let meta = ConnorFolderMeta {
            title: Some("A".to_string()),
            ..ConnorFolderMeta::default()
        };
        assert_eq!(
            MigrateHelpers::migrate(&dir, "a", &meta).unwrap(),
            MigrateOutcome::HasSpec
        );
    }
}
