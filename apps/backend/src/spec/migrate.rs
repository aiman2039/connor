//! `connor spec migrate`: move intent from `.connor.jsonc` (`declaredDeps`, `allow`) into a new
//! `.connor.md`. `.connor.jsonc` is edited in place (comments and layout kept).

use std::path::Path;

use jsonc_parser::cst::CstRootNode;

use super::SPEC_FILE;
use super::markdown::{SpecDocument, SpecMarkdown};
use crate::error::BackendError;
use crate::scope::{AtomicFile, ConnorFolderMeta, ConnorMetaLock, META_FILE, ScopeHelpers};

/// What happened to one component.
#[derive(Debug, PartialEq, Eq)]
pub enum MigrateOutcome {
    /// Wrote `.connor.md` and removed the moved keys from `.connor.jsonc`.
    Migrated,
    /// Already has a `.connor.md`; nothing changed.
    HasSpec,
}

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
        if spec_path.exists() {
            return Ok(MigrateOutcome::HasSpec);
        }
        let _lock = ConnorMetaLock::acquire(workspace_root, folder)?;
        let connor_path = dir.join(META_FILE);
        let raw = std::fs::read_to_string(&connor_path).map_err(|source| BackendError::Io {
            path: connor_path.display().to_string(),
            source,
        })?;
        let edited = Self::strip_keys(&raw).map_err(|reason| BackendError::Jsonc {
            path: connor_path.display().to_string(),
            reason,
        })?;
        let write = |path: &Path, text: &str| {
            AtomicFile::write(path, text.as_bytes()).map_err(|source| BackendError::Io {
                path: path.display().to_string(),
                source,
            })
        };
        write(&spec_path, &Self::spec_document(folder, meta))?;
        write(&connor_path, &edited)?;
        Ok(MigrateOutcome::Migrated)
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
        out
    }

    fn strip_keys(raw: &str) -> Result<String, String> {
        let root = CstRootNode::parse(raw, &Default::default()).map_err(|err| err.to_string())?;
        let object = root
            .object_value()
            .ok_or_else(|| format!("`{META_FILE}` is not a JSON object"))?;
        for key in ["declaredDeps", "allow"] {
            if let Some(prop) = object.get(key) {
                prop.remove();
            }
        }
        Ok(root.to_string())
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
            !connor.contains("declaredDeps") && !connor.contains("\"allow\""),
            "{connor}"
        );
        assert!(connor.contains("\"status\": \"approved\""), "{connor}");
        assert_eq!(
            MigrateHelpers::migrate(&dir, "a", &meta).unwrap(),
            MigrateOutcome::HasSpec
        );
    }
}
