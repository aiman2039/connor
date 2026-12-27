use super::*;

fn repo(name: &str) -> TestRepo {
    TestRepo::new(&format!("user-state-{name}")).canonical()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// A main checkout with one linked worktree beside it, as `git worktree add` makes it.
fn linked(dir: &Path) -> (PathBuf, PathBuf) {
    let (main, tree) = (dir.join("main"), dir.join("tree"));
    let admin = main.join(".git/worktrees/tree");
    write(
        &tree.join(".git"),
        &format!("gitdir: {}\n", admin.display()),
    );
    write(
        &admin.join("gitdir"),
        &format!("{}\n", tree.join(".git").display()),
    );
    (main, tree)
}

#[test]
fn the_worktrees_of_a_repo_share_its_folder_in_the_home_folder() {
    let dir = repo("share");
    let (main, tree) = linked(&dir);
    let data = UserState::dir(&main);
    assert_eq!(data, UserState::dir(&tree));
    assert_eq!(UserState::checkout_dir(&tree), main.join(".connor-state"));
    let home = TestRepo::home_of(&dir).unwrap();
    assert_eq!(data.parent().unwrap(), home.join(".connor/repos"));
    assert!(!dir.starts_with(&home) && !home.starts_with(&*dir));
    let other = dir.join("other/main");
    std::fs::create_dir_all(&other).unwrap();
    assert_ne!(data, UserState::dir(&other), "same name, other path");
}

#[test]
fn a_repo_without_session_data_gets_no_folder() {
    let dir = repo("none");
    assert_eq!(UserState::prepare(&dir).unwrap(), StateMove::default());
    assert!(!dir.join(".connor-state").exists());
    assert!(!UserState::dir(&dir).exists());
}

#[test]
fn old_session_data_moves_and_the_state_of_the_checkout_stays() {
    let dir = repo("move");
    let state = dir.join(".connor-state");
    let moved = [
        "threads/t1.jsonl",
        "threads/t1.queue.json",
        "threads/t1.lead_wait.json",
        "threads/t1.cli_runs.json",
        "threads/seen.json",
        "queues/t1.json",
        "attachments/t1/a.png",
        "forge/t1.json",
        "feedback/decisions.jsonl",
        "cli-quota/claude.json",
        "tui-history.jsonl",
        "model-catalog.json",
        "schedules.json",
        "web.json",
        "web.legacy.json",
    ];
    let stays = [
        "threads/t1.lock",
        "worktrees/t1/f.rs",
        "worktrees/.ports.json",
        "requests/r1.json",
        "locks/meta.lock",
    ];
    for file in moved.iter().chain(&stays) {
        write(&state.join(file), file);
    }
    let report = UserState::prepare(&dir).unwrap();
    assert_eq!(report.moved, moved.len(), "{report:?}");
    assert!(report.warnings().is_empty(), "{report:?}");
    let data = UserState::dir(&dir);
    for file in moved {
        assert_eq!(read(&data.join(file)), file);
        assert!(!state.join(file).exists(), "{file}");
    }
    for file in stays {
        assert_eq!(read(&state.join(file)), file);
        assert!(!data.join(file).exists(), "{file}");
    }
    assert!(!state.join("attachments").exists(), "empty folders go");
    assert_eq!(UserState::prepare(&dir).unwrap(), StateMove::default());
}

#[test]
fn both_checkouts_move_into_the_shared_folder() {
    let dir = repo("both");
    let (main, tree) = linked(&dir);
    write(&main.join(".connor-state/threads/a.jsonl"), "a");
    write(&tree.join(".connor-state/threads/b.jsonl"), "b");
    assert_eq!(UserState::prepare(&tree).unwrap().moved, 2);
    let threads = UserState::dir(&main).join("threads");
    assert_eq!(read(&threads.join("a.jsonl")), "a");
    assert_eq!(read(&threads.join("b.jsonl")), "b");
}

#[test]
fn a_file_that_exists_is_never_overwritten() {
    let dir = repo("taken");
    let state = dir.join(".connor-state");
    let data = UserState::dir(&dir);
    write(&data.join("threads/same.jsonl"), "same");
    write(&data.join("threads/seen.json"), "new");
    write(&state.join("threads/same.jsonl"), "same");
    write(&state.join("threads/seen.json"), "old");
    write(&state.join("threads/seen.json.kept"), "older");
    let report = UserState::prepare(&dir).unwrap();
    let kept = state.join("threads/seen.json.1.kept");
    assert_eq!(report.kept, std::slice::from_ref(&kept));
    assert_eq!(report.moved, 0);
    assert_eq!(read(&data.join("threads/seen.json")), "new");
    assert_eq!(read(&kept), "old");
    assert_eq!(read(&state.join("threads/seen.json.kept")), "older");
    assert!(!state.join("threads/same.jsonl").exists());
    assert_eq!(UserState::prepare(&dir).unwrap(), StateMove::default());
}

/// A stop between the new name and the removal of the old one leaves both.
#[test]
fn a_move_that_stopped_halfway_goes_on() {
    let dir = repo("halfway");
    let state = dir.join(".connor-state");
    let data = UserState::dir(&dir);
    write(&state.join("threads/t1.jsonl"), "one");
    write(&state.join("threads/t2.jsonl"), "two");
    std::fs::create_dir_all(data.join("threads")).unwrap();
    std::fs::hard_link(
        state.join("threads/t1.jsonl"),
        data.join("threads/t1.jsonl"),
    )
    .unwrap();
    let report = UserState::prepare(&dir).unwrap();
    assert_eq!(report.moved, 1);
    assert!(report.warnings().is_empty(), "{report:?}");
    assert_eq!(read(&data.join("threads/t1.jsonl")), "one");
    assert_eq!(read(&data.join("threads/t2.jsonl")), "two");
    assert!(!state.join("threads").exists());
}

#[test]
fn parallel_starts_move_each_file_once() {
    let dir = repo("parallel");
    let state = dir.join(".connor-state");
    for n in 0..40 {
        write(&state.join(format!("threads/t{n}.jsonl")), &n.to_string());
    }
    let starts: Vec<_> = (0..4)
        .map(|_| {
            let root = dir.to_path_buf();
            std::thread::spawn(move || UserState::prepare(&root).unwrap())
        })
        .collect();
    let reports: Vec<StateMove> = starts.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(reports.iter().map(|r| r.moved).sum::<usize>(), 40);
    assert!(reports.iter().all(|r| r.warnings().is_empty()));
    let threads = UserState::dir(&dir).join("threads");
    for n in 0..40 {
        assert_eq!(read(&threads.join(format!("t{n}.jsonl"))), n.to_string());
    }
}

#[test]
fn a_thread_open_in_an_older_connor_waits_for_a_later_start() {
    let dir = repo("busy");
    let state = dir.join(".connor-state");
    for file in [
        "threads/t1.jsonl",
        "attachments/t1/a.png",
        "threads/t2.jsonl",
    ] {
        write(&state.join(file), "x");
    }
    let lock = File::create(state.join("threads/t1.lock")).unwrap();
    lock.lock().unwrap();
    let report = UserState::prepare(&dir).unwrap();
    assert_eq!(report.moved, 1);
    assert_eq!(report.busy.iter().collect::<Vec<_>>(), ["t1"]);
    assert!(state.join("threads/t1.jsonl").exists());
    assert!(state.join("attachments/t1/a.png").exists());
    drop(lock);
    let report = UserState::prepare(&dir).unwrap();
    assert_eq!(report.moved, 2);
    assert!(report.warnings().is_empty(), "{report:?}");
}

#[test]
fn a_moved_checkout_finds_its_data_and_a_copy_starts_its_own() {
    let dir = repo("moved");
    let (old, new) = (dir.join("old"), dir.join("new"));
    std::fs::create_dir_all(&old).unwrap();
    write(
        &UserState::ensure(&old).unwrap().join("threads/t1.jsonl"),
        "1",
    );
    std::fs::rename(&old, &new).unwrap();
    UserState::prepare(&new).unwrap();
    assert_eq!(read(&UserState::dir(&new).join("threads/t1.jsonl")), "1");
    assert!(!UserState::dir(&old).exists());

    let copy = dir.join("copy");
    let id = read(&new.join(".connor-state/repo-id"));
    write(&copy.join(".connor-state/repo-id"), &id);
    UserState::prepare(&copy).unwrap();
    assert!(!UserState::dir(&copy).join("threads").exists());
    assert_ne!(read(&copy.join(".connor-state/repo-id")), id);
    assert_eq!(read(&UserState::dir(&new).join("threads/t1.jsonl")), "1");
}

/// Repo `b` moves away and repo `a` takes its place: each keeps its own threads.
#[test]
fn a_checkout_moved_to_the_place_of_another_keeps_both_apart() {
    let dir = repo("swap");
    let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
    for checkout in [&a, &b] {
        std::fs::create_dir_all(checkout).unwrap();
        let name = checkout.file_name().unwrap().to_str().unwrap();
        write(&UserState::ensure(checkout).unwrap().join("n"), name);
    }
    std::fs::rename(&b, &c).unwrap();
    std::fs::rename(&a, &b).unwrap();
    UserState::prepare(&b).unwrap();
    UserState::prepare(&c).unwrap();
    assert_eq!(read(&UserState::dir(&b).join("n")), "a");
    assert_eq!(read(&UserState::dir(&c).join("n")), "b");
}

#[test]
fn a_lost_id_is_written_again() {
    let dir = repo("lost-id");
    let data = UserState::ensure(&dir).unwrap();
    let id = read(&dir.join(".connor-state/repo-id"));
    std::fs::remove_dir_all(dir.join(".connor-state")).unwrap();
    UserState::prepare(&dir).unwrap();
    assert_eq!(read(&dir.join(".connor-state/repo-id")), id);
    assert!(data.is_dir());
}

#[test]
fn saved_repos_say_whether_the_checkout_is_there() {
    let dir = repo("saved");
    let checkout = dir.join("r");
    std::fs::create_dir_all(&checkout).unwrap();
    write(&UserState::ensure(&checkout).unwrap().join("n"), "12345");
    let base = UserState::repos_dir(&checkout).unwrap();
    let saved = UserState::saved_in(&base);
    assert_eq!(saved.len(), 1);
    assert!(saved[0].in_use() && saved[0].bytes > 5, "{saved:?}");
    std::fs::remove_dir_all(&checkout).unwrap();
    assert!(!UserState::saved_in(&base)[0].in_use());
}

#[cfg(unix)]
#[test]
fn only_the_user_can_read_the_session_data() {
    use std::os::unix::fs::PermissionsExt;
    let dir = repo("private");
    UserState::ensure(&dir).unwrap();
    let base = UserState::repos_dir(&dir).unwrap();
    let mode = std::fs::metadata(base).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[cfg(unix)]
#[test]
fn holds_follows_symlinks_and_paths_not_made_yet() {
    let dir = repo("holds");
    let data = UserState::ensure(&dir).unwrap();
    std::os::unix::fs::symlink(&data, dir.join("link")).unwrap();
    assert!(UserState::holds(&dir, &data.join("threads/new.jsonl")));
    assert!(UserState::holds(&dir, &dir.join("link/new.jsonl")));
    assert!(!UserState::holds(&dir, &dir.join("src/new.rs")));
}
