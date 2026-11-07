//! Executable hooks configured in `.connor` `hooks`.

use std::path::Path;

use crate::scope::{HookEntry, ScopeHelpers};

pub struct HookHelpers;

impl HookHelpers {
    /// Hooks from every `.connor` on the path root → `scope`, in that order. A `.connor`
    /// that fails to parse contributes no hooks and a warning (`connor check` reports it).
    pub fn collect(workspace_root: &Path, scope: &str) -> (Vec<HookEntry>, Vec<String>) {
        let mut hooks = Vec::new();
        let mut warnings = Vec::new();
        for folder in ScopeHelpers::folder_chain(scope) {
            match ScopeHelpers::read_connor_meta(workspace_root, &folder) {
                Ok(Some(meta)) => hooks.extend(meta.hooks),
                Ok(None) => {}
                Err(err) => warnings.push(format!("hooks in `{folder}/.connor` ignored: {err}")),
            }
        }
        (hooks, warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::HookEvent;

    fn repo(files: &[(&str, &str)]) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-hooks-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    #[test]
    fn collects_root_to_scope_in_order() {
        let dir = repo(&[
            (
                ".connor",
                r#"{ "title": "R", "oneLiner": "r", "hooks": [
                { "event": "turn_end", "command": ["root.sh"] } ] }"#,
            ),
            (
                "a/.connor",
                r#"{ "title": "A", "oneLiner": "a", "hooks": [
                { "event": "pre_tool", "command": ["guard.sh", "--strict"], "tools": ["write_file"], "timeoutSecs": 5 } ] }"#,
            ),
            ("a/b/.connor", r#"{ "title": "B", "oneLiner": "b" }"#),
            (
                "c/.connor",
                r#"{ "title": "C", "oneLiner": "c", "hooks": [
                { "event": "post_tool", "command": ["other.sh"] } ] }"#,
            ),
        ]);
        let (hooks, warnings) = HookHelpers::collect(&dir, "a/b");
        assert!(warnings.is_empty());
        let summary: Vec<(HookEvent, &str)> = hooks
            .iter()
            .map(|h| (h.event, h.command[0].as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                (HookEvent::TurnEnd, "root.sh"),
                (HookEvent::PreTool, "guard.sh")
            ]
        );
        assert_eq!(hooks[1].tools, ["write_file"]);
        assert_eq!(hooks[1].timeout_secs, Some(5));
    }

    #[test]
    fn broken_connor_is_a_warning_not_an_error() {
        let dir = repo(&[(
            ".connor",
            r#"{ "hooks": [ { "event": "nope", "command": ["x"] } ] }"#,
        )]);
        let (hooks, warnings) = HookHelpers::collect(&dir, ".");
        assert!(hooks.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].starts_with("hooks in `./.connor` ignored"),
            "{warnings:?}"
        );
    }
}
