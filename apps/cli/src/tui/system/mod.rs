//! What the TUI does with the terminal and other programs, and the unsaved text it
//! keeps.

pub mod clipboard;
pub mod external;
pub mod pace;
pub mod recovery;
pub mod terminal;
pub mod terminal_setup;

pub(crate) fn git_branch(dir: &std::path::Path) -> Option<String> {
    connor_backend::scope::GitHelpers::output(dir, ["branch", "--show-current"])
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            let name = String::from_utf8_lossy(&out.stdout);
            if name.trim().is_empty() {
                "detached HEAD".to_string()
            } else {
                name.trim().to_string()
            }
        })
}

/// `dir` is in a linked Git worktree. Reads files only, since it runs on each refresh: a
/// linked worktree's `.git` is a file, and only its Git folder has a `commondir` (a
/// submodule's has none).
pub(crate) fn is_linked_worktree(dir: &std::path::Path) -> bool {
    dir.ancestors()
        .find(|top| top.join(".git").exists())
        .and_then(|top| {
            let text = std::fs::read_to_string(top.join(".git")).ok()?;
            let git_dir = text.trim().strip_prefix("gitdir:")?.trim();
            Some(top.join(git_dir).join("commondir").is_file())
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::is_linked_worktree;

    #[test]
    fn only_a_linked_worktree_is_one() {
        let temp = connor_backend::scope::TestRepo::new("linked-worktree").canonical();
        let main = temp.join("main");
        let linked = temp.join("linked");
        let git = |args: &[&str]| {
            let out = connor_backend::scope::GitHelpers::output(&main, args).unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        std::fs::create_dir(&main).unwrap();
        assert!(!is_linked_worktree(&main), "no Git checkout");
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base",
        ]);
        git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
        std::fs::create_dir(linked.join("src")).unwrap();
        assert!(!is_linked_worktree(&main));
        assert!(is_linked_worktree(&linked));
        assert!(is_linked_worktree(&linked.join("src")));
        // A submodule's `.git` is a file too.
        let sub = main.join("sub");
        std::fs::create_dir_all(main.join(".git/modules/sub")).unwrap();
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join(".git"), "gitdir: ../.git/modules/sub\n").unwrap();
        assert!(!is_linked_worktree(&sub));
    }
}
