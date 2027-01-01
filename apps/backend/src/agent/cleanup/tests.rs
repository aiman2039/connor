use super::*;
use crate::agent::AgentThread;
use crate::agent::forge::gh_tests::fake_gh;
use crate::agent::worktree::tests::{git, git_repo};
use crate::agent::worktree::{NewWorktree, ThreadWorktree};
use crate::scope::TestRepo;

/// A worktree of Connor with a commit of its own; its folder and commit.
fn connors(root: &Path, id: &str) -> (ThreadWorktree, PathBuf, String) {
    let worktree = WorktreeHelpers::create(NewWorktree {
        root,
        thread_id: id,
        from: None,
    })
    .unwrap()
    .unwrap();
    let dir = root.join(&worktree.path);
    std::fs::write(dir.join("a/f.txt"), id).unwrap();
    std::fs::write(dir.join(".gitignore"), "/target\n.env\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", id]);
    let head = git(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    (worktree, dir, head)
}

fn pr(number: u64, branch: &str, head: &str, state: &str) -> String {
    format!(
        r#"{{"number":{number},"open":{},"merged":{},"branch":"{branch}","head":"{head}","to_default":true}}"#,
        state == "open",
        state == "merged"
    )
}

fn scan(root: &Path, prs: &[String]) -> Cleanup {
    let bin = TestRepo::new("cleanup-gh");
    let cases = format!("*) echo '[{}]';;", prs.join(","));
    Cleanup::scan_with(root, Ok(fake_gh(&bin, &cases))).unwrap()
}

fn find<'c>(cleanup: &'c Cleanup, name: &str) -> &'c TrackedWorktree {
    let is = |w: &&TrackedWorktree| w.checkout.path.ends_with(name);
    cleanup.worktrees.iter().find(is).unwrap()
}

#[test]
fn only_a_clean_worktree_merged_at_its_commit_goes_and_its_branch_stays() {
    let root = git_repo("cleanup-merged");
    let (_, done, done_head) = connors(&root, "done");
    let (_, _, _) = connors(&root, "later");
    let (_, dirty, dirty_head) = connors(&root, "dirty");
    let (_, _, open_head) = connors(&root, "open");
    connors(&root, "nopr");
    std::fs::write(done.join(".env"), "KEY=1").unwrap();
    std::fs::write(dirty.join("new.txt"), "").unwrap();
    let cleanup = scan(
        &root,
        &[
            pr(4, "connor/open", &open_head, "open"),
            pr(3, "connor/dirty", &dirty_head, "merged"),
            pr(2, "connor/later", "0123", "merged"),
            pr(1, "connor/done", &done_head, "merged"),
        ],
    );
    let keep = |name: &str| find(&cleanup, name).keep(false);
    assert_eq!(keep("done"), None);
    assert_eq!(keep("later"), Some(Keep::NotMerged));
    assert_eq!(find(&cleanup, "later").pr, PrState::MergedOther(2));
    assert_eq!(keep("dirty"), Some(Keep::Uncommitted));
    assert_eq!(find(&cleanup, "open").pr, PrState::Open(4));
    assert_eq!(find(&cleanup, "nopr").pr, PrState::NoPr);
    assert_eq!(find(&cleanup, "done").ignored, [".env"]);
    assert!(find(&cleanup, "done").bytes.unwrap() > 0);
    for worktree in &cleanup.worktrees {
        let gone = cleanup.remove(worktree, false).is_ok();
        assert_eq!(gone, worktree.checkout.path.ends_with("done"));
        assert_eq!(worktree.checkout.path.exists(), !gone);
    }
    git(&root, &["rev-parse", "--verify", "refs/heads/connor/done"]);
}

#[test]
fn without_github_nothing_counts_as_merged() {
    let root = git_repo("cleanup-no-gh");
    connors(&root, "t1");
    let cleanup = Cleanup::scan_with(&root, Err("no gh".into())).unwrap();
    assert_eq!(cleanup.gh_error.as_deref(), Some("no gh"));
    assert_eq!(cleanup.worktrees[0].pr, PrState::Unknown);
    assert_eq!(cleanup.worktrees[0].keep(true), Some(Keep::NotMerged));
}

#[test]
fn a_worktree_with_an_open_thread_or_a_process_or_a_new_commit_stays() {
    let root = git_repo("cleanup-in-use");
    let (worktree, dir, head) = connors(&root, "t1");
    let header: ThreadHeader = serde_json::from_value(serde_json::json!({
        "id": "t1", "goal": "", "provider": "anthropic", "model": "m", "created_ms": 1,
        "worktree": worktree,
    }))
    .unwrap();
    let store = ThreadStore::new(&root);
    let thread = AgentThread::new("t1".into(), "a".into(), String::new());
    store.create(&header, &thread).unwrap();
    let prs = [pr(1, "connor/t1", &head, "merged")];
    let free = scan(&root, &prs);
    assert_eq!(free.worktrees[0].keep(false), None, "{free:?}");

    let lock = store.lock("t1").unwrap();
    assert_eq!(
        scan(&root, &prs).worktrees[0].keep(false),
        Some(Keep::InUse)
    );
    let err = free.remove(&free.worktrees[0], false).unwrap_err();
    assert!(err.contains("open thread"), "{err}");
    drop(lock);

    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .current_dir(dir.join("a"))
        .spawn()
        .unwrap();
    let used = scan(&root, &prs).worktrees[0].keep(false);
    let err = free.remove(&free.worktrees[0], false).unwrap_err();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(used, Some(Keep::InUse));
    assert!(err.contains("sleep"), "{err}");

    git(&dir, &["commit", "-q", "--allow-empty", "-m", "more"]);
    let err = free.remove(&free.worktrees[0], false).unwrap_err();
    assert!(err.contains("changed since"), "{err}");
    assert!(dir.is_dir());
}

#[test]
fn builds_go_from_unmerged_worktrees_and_only_marked_folders_are_builds() {
    let root = git_repo("cleanup-builds");
    let (_, marked, _) = connors(&root, "marked");
    let (_, plain, _) = connors(&root, "plain");
    let (_, linked, _) = connors(&root, "linked");
    let outside = TestRepo::new("cleanup-outside");
    for dir in [
        marked.join("target"),
        plain.join("target"),
        outside.to_path_buf(),
    ] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("big"), "x").unwrap();
    }
    std::fs::write(marked.join("target").join(CACHE_MARK), "").unwrap();
    std::fs::write(outside.join(CACHE_MARK), "").unwrap();
    std::os::unix::fs::symlink(&*outside, linked.join("target")).unwrap();
    std::fs::write(marked.join("new.txt"), "work").unwrap();
    let cleanup = scan(&root, &[]);
    for worktree in &cleanup.worktrees {
        cleanup.remove_builds(worktree, false).unwrap();
    }
    assert!(!marked.join("target").exists());
    assert!(marked.join("new.txt").exists());
    assert!(plain.join("target/big").exists());
    assert!(outside.join("big").exists());
}

#[test]
fn a_missing_folder_goes_only_when_the_process_of_its_lock_is_gone() {
    let root = git_repo("cleanup-missing");
    let away = TestRepo::new("cleanup-away").canonical();
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let gone = child.id();
    child.wait().unwrap();
    for (name, reason) in [
        ("dead", format!("agent (pid {gone} start)")),
        ("alive", format!("agent (pid {} start)", std::process::id())),
        ("disk", "on a USB disk".to_string()),
    ] {
        let path = away.join(name).display().to_string();
        git(&root, &["worktree", "add", "-q", "-b", name, &path]);
        git(&root, &["worktree", "lock", "--reason", &reason, &path]);
        std::fs::remove_dir_all(&path).unwrap();
    }
    let cleanup = scan(&root, &[]);
    assert_eq!(find(&cleanup, "dead").keep(false), Some(Keep::Foreign));
    assert_eq!(find(&cleanup, "alive").keep(true), Some(Keep::Locked));
    assert_eq!(find(&cleanup, "disk").keep(true), Some(Keep::Locked));
    cleanup.remove(find(&cleanup, "dead"), true).unwrap();
    let left = scan(&root, &[]);
    assert_eq!(left.worktrees.len(), 2);
    git(&root, &["rev-parse", "--verify", "refs/heads/dead"]);
}

/// Git ignores the worktrees in a worktree, so its own status is clean.
#[test]
fn a_worktree_with_another_worktree_in_it_stays_with_its_uncommitted_work() {
    let root = git_repo("cleanup-nested");
    let (_, outer, head) = connors(&root, "outer");
    let prs = [pr(1, "connor/outer", &head, "merged")];
    let before = scan(&root, &prs);
    assert_eq!(find(&before, "outer").keep(false), None, "{before:?}");

    let (_, inner, _) = connors(&outer, "inner");
    let work = inner.join("work.txt");
    std::fs::write(&work, "not committed").unwrap();
    assert_eq!(git(&outer, &["status", "--porcelain"]), "");

    // Made after the scan: the removal looks again.
    let err = before.remove(find(&before, "outer"), true).unwrap_err();
    assert!(err.contains("another worktree is in it"), "{err}");

    let after = scan(&root, &prs);
    assert_eq!(find(&after, "outer").keep(true), Some(Keep::Nested));
    for worktree in &after.worktrees {
        after.remove(worktree, true).unwrap_err();
    }
    assert_eq!(std::fs::read_to_string(&work).unwrap(), "not committed");

    // Without the inner one it can go.
    let path = inner.display().to_string();
    git(&root, &["worktree", "remove", "--force", &path]);
    let free = scan(&root, &prs);
    free.remove(find(&free, "outer"), false).unwrap();
    assert!(!outer.exists());
}
