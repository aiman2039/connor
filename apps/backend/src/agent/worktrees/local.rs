//! `copy` and `scripts` from the repo-local settings file of the main checkout
//! (`.connor/settings.local.jsonc`, git-ignored): this machine's own setup for the repo.
//!
//! The local `copy` list replaces the shared one. Each local `scripts` field (`setup`,
//! `archive`, `timeoutSecs`) replaces the shared field, and `scripts.run.<name>` replaces
//! the shared action of that name. The same rules as the shared file apply: the file is
//! read only from the main checkout, never from a worktree, and nothing runs until the repo
//! is trusted ([`super::WorktreeScriptHelpers`]).

use std::path::Path;

use serde::Deserialize;

use crate::config::LOCAL_FILE;
use crate::scope::{ConnorFolderMeta, WorktreeScripts};

/// The worktree keys of the local file. Its other keys belong to `config::LayeredSettings`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LocalWorktreeSettings {
    #[serde(default)]
    copy: Option<Vec<String>>,
    #[serde(default)]
    scripts: Option<WorktreeScripts>,
}

impl LocalWorktreeSettings {
    /// Reads `<main_root>/.connor/settings.local.jsonc`; a missing file sets nothing.
    pub(super) fn read(main_root: &Path) -> Result<Self, String> {
        let path = main_root.join(LOCAL_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
        };
        let value = jsonc_parser::parse_to_serde_value(&text, &Default::default())
            .map_err(|err| format!("{} is not valid JSONC: {err}", path.display()))?
            .unwrap_or_else(|| serde_json::json!({}));
        serde_json::from_value(value).map_err(|err| format!("{}: {err}", path.display()))
    }

    /// `shared` (the root `.connor.jsonc`) with the local values over it. `None` when
    /// neither sets anything.
    pub(super) fn apply(self, shared: Option<ConnorFolderMeta>) -> Option<ConnorFolderMeta> {
        if self.copy.is_none() && self.scripts.is_none() {
            return shared;
        }
        let mut meta = shared.unwrap_or_default();
        if let Some(copy) = self.copy {
            meta.copy = copy;
        }
        if let Some(local) = self.scripts {
            let scripts = &mut meta.scripts;
            if local.setup.is_some() {
                scripts.setup = local.setup;
            }
            if local.archive.is_some() {
                scripts.archive = local.archive;
            }
            if local.timeout_secs.is_some() {
                scripts.timeout_secs = local.timeout_secs;
            }
            scripts.run.extend(local.run);
        }
        Some(meta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::{ScriptCommand, TestRepo};

    fn shell(text: &str) -> Option<ScriptCommand> {
        Some(ScriptCommand::Shell(text.to_string()))
    }

    #[test]
    fn local_values_replace_shared_ones_field_by_field() {
        let repo = TestRepo::new("wt-local");
        std::fs::create_dir_all(repo.join(".connor")).unwrap();
        std::fs::write(
            repo.join(LOCAL_FILE),
            r#"// mine
            { "model": { "name": "x" }, "copy": [".env.mine"],
              "scripts": { "setup": "make mine", "run": { "web": "npm run web:mine" } } }"#,
        )
        .unwrap();
        let mut shared = ConnorFolderMeta {
            copy: vec![".env".to_string()],
            ..ConnorFolderMeta::default()
        };
        shared.scripts.setup = shell("npm ci");
        shared.scripts.archive = shell("make down");
        shared.scripts.run.insert(
            "web".to_string(),
            ScriptCommand::Shell("npm run web".to_string()),
        );
        shared.scripts.run.insert(
            "db".to_string(),
            ScriptCommand::Shell("make db".to_string()),
        );
        let meta = LocalWorktreeSettings::read(&repo)
            .unwrap()
            .apply(Some(shared))
            .unwrap();
        assert_eq!(meta.copy, [".env.mine"]);
        assert_eq!(meta.scripts.setup, shell("make mine"));
        assert_eq!(meta.scripts.archive, shell("make down"), "kept");
        assert_eq!(
            meta.scripts.run["web"],
            ScriptCommand::Shell("npm run web:mine".to_string())
        );
        assert_eq!(
            meta.scripts.run["db"],
            ScriptCommand::Shell("make db".to_string())
        );
    }

    #[test]
    fn no_local_file_keeps_the_shared_values() {
        let repo = TestRepo::new("wt-local-none");
        let local = LocalWorktreeSettings::read(&repo).unwrap();
        assert!(local.apply(None).is_none());
        std::fs::create_dir_all(repo.join(".connor")).unwrap();
        std::fs::write(repo.join(LOCAL_FILE), "{ \"scripts\": { nope").unwrap();
        let err = LocalWorktreeSettings::read(&repo).unwrap_err();
        assert!(err.contains("not valid JSONC"), "{err}");
    }
}
