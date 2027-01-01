use std::process::Command;

use connor_backend::scope::TestRepo;

use super::*;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn repo() -> TestRepo {
    let repo = TestRepo::new("hooks").canonical();
    git(&repo, &["init", "-q"]);
    repo
}

#[test]
fn install_writes_a_marked_executable_pre_push_hook() {
    let repo = repo();
    let dir = HookFiles::dir(&repo).unwrap();
    assert_eq!(dir, repo.join(".git/hooks"));
    let path = dir.join("pre-push");
    assert_eq!(
        HookFiles::install(&dir, HookKind::PrePush).unwrap(),
        Installed::Created(path.clone())
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.lines().any(|l| l == MARKER), "{text}");
    assert!(text.contains("connor\" check </dev/null"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "{mode:o}");
    }
    assert_eq!(
        HookFiles::install(&dir, HookKind::PrePush).unwrap(),
        Installed::Updated(path),
        "a second install rewrites Connor's own hook"
    );
}

#[test]
fn install_refuses_a_foreign_hook_and_leaves_it() {
    let repo = repo();
    let dir = HookFiles::dir(&repo).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let foreign = "#!/bin/sh\nnpm test\n";
    std::fs::write(dir.join("pre-push"), foreign).unwrap();
    let err = HookFiles::install(&dir, HookKind::PrePush).unwrap_err();
    assert!(err.contains("left unchanged"), "{err}");
    assert!(err.contains("connor check </dev/null || exit 1"), "{err}");
    assert_eq!(
        std::fs::read_to_string(dir.join("pre-push")).unwrap(),
        foreign
    );
    assert!(matches!(
        HookFiles::install(&dir, HookKind::PreCommit).unwrap(),
        Installed::Created(_)
    ));
}

#[test]
fn uninstall_removes_only_marked_hooks() {
    let repo = repo();
    let dir = HookFiles::dir(&repo).unwrap();
    HookFiles::install(&dir, HookKind::PrePush).unwrap();
    std::fs::write(dir.join("pre-commit"), "#!/bin/sh\nexit 0\n").unwrap();
    let found = HookFiles::uninstall(&dir).unwrap();
    assert_eq!(
        found,
        vec![
            Removal::Removed(dir.join("pre-push")),
            Removal::Foreign(dir.join("pre-commit")),
        ]
    );
    assert!(!dir.join("pre-push").exists());
    assert!(dir.join("pre-commit").exists());
    assert_eq!(HookFiles::uninstall(&dir).unwrap().len(), 1);
}

#[test]
fn a_linked_worktree_shares_the_main_hooks_folder() {
    let repo = repo();
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let linked = repo.join("linked");
    git(&repo, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    assert_eq!(
        HookFiles::dir(&linked).unwrap(),
        HookFiles::dir(&repo).unwrap()
    );
}

#[test]
fn core_hooks_path_is_followed() {
    let repo = repo();
    git(&repo, &["config", "core.hooksPath", "githooks"]);
    assert_eq!(HookFiles::dir(&repo).unwrap(), repo.join("githooks"));
}

#[cfg(unix)]
#[test]
fn the_script_refuses_on_findings_and_can_be_skipped() {
    let repo = repo();
    let hook = repo.join("pre-push");
    std::fs::write(&hook, HookFiles::script(HookKind::PrePush)).unwrap();
    let fake = repo.join("fake-connor");
    let run = |exit: u8, skip: bool| {
        std::fs::write(
            &fake,
            format!("#!/bin/sh\necho finding C0004\nexit {exit}\n"),
        )
        .unwrap();
        HookFiles::make_executable(&fake).unwrap();
        let mut command = Command::new("sh");
        command.arg(&hook).env("CONNOR_BIN", &fake);
        if skip {
            command.env("CONNOR_SKIP_HOOK", "1");
        } else {
            command.env_remove("CONNOR_SKIP_HOOK");
        }
        command.output().unwrap()
    };
    let out = run(0, false);
    assert!(out.status.success(), "{out:?}");
    let out = run(1, false);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("finding C0004"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("push is refused"));
    let out = run(2, false);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("could not run (exit 2)"));
    let out = run(1, true);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("skipped"));
}
