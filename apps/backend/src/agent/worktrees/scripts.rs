//! Worktree scripts from the root `.connor.jsonc` of the main checkout (and its local
//! `.connor/settings.local.jsonc`, see [`LocalWorktreeSettings`]): `copy` and
//! `scripts.setup` before the first model call of a thread in a new worktree,
//! `scripts.archive` before the worktree is removed.
//!
//! Security: the scripts run unsandboxed, like hooks and checks, so they run only in a
//! trusted repo. They are read from the main checkout, never from the worktree: the agent
//! writes in its worktree, so a script it wrote there would escape the sandbox at the next
//! setup or archive. The main checkout changes only through the user.
//!
//! Scripts and agent commands in a worktree get `CONNOR_WORKTREE_PATH`, `CONNOR_ROOT_PATH`,
//! `CONNOR_THREAD_ID` (the thread that owns the worktree) and `CONNOR_PORT` (see
//! [`WorktreePorts`]).

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::actions::RunActions;
use super::local::LocalWorktreeSettings;
use super::ports::WorktreePorts;
use crate::agent::checks::ChecksHelpers;
use crate::agent::worktree::{WORKTREES_DIR, WorktreeHelpers};
use crate::process::{
    MAX_STREAM_BYTES, ProcessError, ProcessHelpers, ProcessOutput, ProcessRequest,
};
use crate::scope::{ConnorFolderMeta, RepoTrust, ScopeHelpers, ScriptCommand};

const DEFAULT_TIMEOUT_SECS: u64 = 900;
/// Folder (in the worktrees folder) with one record per worktree whose setup ran.
const SETUP_DIR: &str = ".setup";

/// What the setup of a worktree gave. Its file means: do not run the setup again.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetupRecord {
    ok: bool,
    at_ms: u64,
}

pub struct WorktreeScriptHelpers;

impl WorktreeScriptHelpers {
    /// The variables for scripts and commands in `thread_root`; none outside a thread
    /// worktree. A port block that cannot be given leaves out `CONNOR_PORT`.
    pub(crate) fn env(thread_root: &Path) -> Vec<(String, String)> {
        let Some((main, id)) = Self::worktree_of(thread_root) else {
            return Vec::new();
        };
        let mut env = vec![
            (
                "CONNOR_WORKTREE_PATH".to_string(),
                thread_root.display().to_string(),
            ),
            ("CONNOR_ROOT_PATH".to_string(), main.display().to_string()),
            ("CONNOR_THREAD_ID".to_string(), id.clone()),
        ];
        match WorktreePorts::claim(&main, &id) {
            Ok(port) => env.push(("CONNOR_PORT".to_string(), port.to_string())),
            Err(err) => tracing::warn!("no port block for worktree {id}: {err}"),
        }
        env
    }

    /// Copies the `copy` paths and runs `scripts.setup` in the worktree at `thread_root`,
    /// once per worktree. Returns notices for the thread. Does nothing outside a thread
    /// worktree; in an untrusted repo it only says why it did not run. The first notice
    /// of a new worktree names the uncommitted spec files of the main checkout that the
    /// worktree does not have ([`WorktreeHelpers::take_spec_notice`]).
    pub(crate) async fn setup(thread_root: &Path) -> Vec<String> {
        let mut notices: Vec<String> = WorktreeHelpers::take_spec_notice(thread_root)
            .into_iter()
            .collect();
        notices.extend(Self::setup_with(thread_root, RepoTrust::is_trusted(thread_root)).await);
        notices
    }

    async fn setup_with(thread_root: &Path, trusted: bool) -> Vec<String> {
        let Some((main, id)) = Self::worktree_of(thread_root) else {
            return Vec::new();
        };
        let record = Self::record_path(&main, &id);
        if record.exists() {
            return Vec::new();
        }
        let meta = match Self::config(&main) {
            Ok(Some(meta)) if !meta.copy.is_empty() || meta.scripts.setup.is_some() => meta,
            Ok(_) => return Vec::new(),
            Err(err) => return vec![format!("worktree setup not run: {err}")],
        };
        if !trusted {
            return vec![format!(
                "worktree setup not run: {}",
                RepoTrust::refusal(&main)
            )];
        }
        let (mut notices, mut ok) = Self::copy_paths(&main, thread_root, &meta.copy);
        if let Some(script) = &meta.scripts.setup {
            let timeout = meta.scripts.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
            let started = Instant::now();
            let env = Self::env(thread_root);
            let (passed, output) = Self::run(script, thread_root, &env, timeout).await;
            ok &= passed;
            let shown = Self::shown(script);
            let secs = started.elapsed().as_secs();
            notices.push(if passed {
                format!("worktree setup `{shown}` passed in {secs}s\n{output}")
            } else {
                format!(
                    "worktree setup `{shown}` failed after {secs}s; the worktree is kept and the setup does not run again for it\n{output}"
                )
            });
        }
        Self::save_record(&record, ok);
        notices
    }

    /// Runs `scripts.archive` in the worktree folder, when it exists and the repo is
    /// trusted. A failure is logged; it does not stop the removal.
    /// Its run actions are stopped first.
    pub(crate) fn archive(main_root: &Path, worktree_path: &str) {
        let dir = main_root.join(worktree_path);
        RunActions::stop_all_in(&dir);
        if let Some(failure) = Self::archive_with(&dir, RepoTrust::is_trusted(main_root)) {
            tracing::warn!("{failure}");
        }
    }

    /// The failure text, or `None` when the script passed or did not run.
    fn archive_with(dir: &Path, trusted: bool) -> Option<String> {
        let (main, _) = Self::worktree_of(dir)?;
        if !trusted || !dir.is_dir() {
            return None;
        }
        let meta = Self::config(&main).ok().flatten()?;
        let script = meta.scripts.archive.as_ref()?;
        let timeout = meta.scripts.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
        let env = Self::env(dir);
        let argv = script.argv();
        let (passed, output) = Self::outcome(
            ProcessHelpers::run_blocking(Self::request(&argv, dir, &env, timeout)),
            timeout,
        );
        (!passed).then(|| {
            format!(
                "worktree archive `{}` failed in {}: {output}",
                Self::shown(script),
                dir.display()
            )
        })
    }

    /// Forgets the removed worktree `id`: its setup record and its port block.
    pub(crate) fn forget(main_root: &Path, id: &str) {
        let _ = std::fs::remove_file(Self::record_path(main_root, id));
        if let Err(err) = WorktreePorts::release(main_root, id) {
            tracing::warn!("cannot free the port block of worktree {id}: {err}");
        }
    }

    /// `true` when the setup of the worktree at `worktree_path` (repo-relative) ran and
    /// failed.
    pub fn setup_failed(main_root: &Path, worktree_path: &str) -> bool {
        let Some(id) = Path::new(worktree_path).file_name() else {
            return false;
        };
        std::fs::read_to_string(Self::record_path(main_root, &id.to_string_lossy()))
            .ok()
            .and_then(|text| serde_json::from_str::<SetupRecord>(&text).ok())
            .is_some_and(|record| !record.ok)
    }

    /// A restored worktree folder is new: its setup runs again.
    pub(crate) fn reset_setup(main_root: &Path, id: &str) {
        let _ = std::fs::remove_file(Self::record_path(main_root, id));
    }

    /// The main checkout and the worktree id when `thread_root` is a thread worktree.
    pub(super) fn worktree_of(thread_root: &Path) -> Option<(PathBuf, String)> {
        let main = WorktreeHelpers::main_root(thread_root);
        if main == thread_root {
            return None;
        }
        let id = thread_root.file_name()?.to_string_lossy().to_string();
        Some((main, id))
    }

    /// `copy` and `scripts` of the main checkout: the root `.connor.jsonc`, with the
    /// values of `.connor/settings.local.jsonc` over it ([`LocalWorktreeSettings`]).
    pub(super) fn config(main_root: &Path) -> Result<Option<ConnorFolderMeta>, String> {
        let shared =
            ScopeHelpers::read_connor_meta(main_root, ".").map_err(|err| err.to_string())?;
        Ok(LocalWorktreeSettings::read(main_root)?.apply(shared))
    }

    /// Runs the script in `dir`; passed or not, and the end of its output.
    async fn run(
        script: &ScriptCommand,
        dir: &Path,
        env: &[(String, String)],
        timeout_secs: u64,
    ) -> (bool, String) {
        let argv = script.argv();
        let result = ProcessHelpers::run(Self::request(&argv, dir, env, timeout_secs)).await;
        Self::outcome(result, timeout_secs)
    }

    fn request<'a>(
        argv: &'a [String],
        dir: &'a Path,
        env: &'a [(String, String)],
        timeout_secs: u64,
    ) -> ProcessRequest<'a> {
        ProcessRequest {
            argv,
            cwd: dir,
            stdin: None,
            env,
            timeout: Duration::from_secs(timeout_secs),
            max_stream_bytes: MAX_STREAM_BYTES,
        }
    }

    fn outcome(result: Result<ProcessOutput, ProcessError>, timeout_secs: u64) -> (bool, String) {
        match result {
            Ok(output) => {
                let text = ChecksHelpers::tail(output.text().trim());
                if output.status.success() {
                    (true, text)
                } else {
                    (false, format!("{}\n{text}", output.status))
                }
            }
            Err(ProcessError::TimedOut) => (false, format!("timed out after {timeout_secs}s")),
            Err(err) => (false, format!("could not run: {err}")),
        }
    }

    /// Copies each repo-relative path from the main checkout into the worktree. A path that
    /// is missing in the main checkout, or that the worktree has already, is left out.
    /// Notices, and `false` when a path could not be copied.
    fn copy_paths(main: &Path, worktree: &Path, paths: &[String]) -> (Vec<String>, bool) {
        let mut copied = Vec::new();
        let mut notices = Vec::new();
        for path in paths {
            let rel = Path::new(path.trim_start_matches("./"));
            let plain = rel
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            if !plain || rel.as_os_str().is_empty() {
                notices.push(format!(
                    "worktree setup cannot copy `{path}`: not a repo-relative path"
                ));
                continue;
            }
            let (from, to) = (main.join(rel), worktree.join(rel));
            if from.symlink_metadata().is_err() || to.symlink_metadata().is_ok() {
                continue;
            }
            match Self::copy_tree(&from, &to) {
                Ok(()) => copied.push(path.as_str()),
                Err(err) => notices.push(format!("worktree setup cannot copy `{path}`: {err}")),
            }
        }
        let ok = notices.is_empty();
        if !copied.is_empty() {
            notices.insert(0, format!("worktree setup copied {}", copied.join(", ")));
        }
        (notices, ok)
    }

    /// Copies a file, folder or symbolic link (as a link) from `from` to `to`.
    fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
        let kind = from.symlink_metadata()?.file_type();
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
            return Ok(());
        }
        if kind.is_dir() {
            std::fs::create_dir(to)?;
            for entry in std::fs::read_dir(from)? {
                let entry = entry?;
                Self::copy_tree(&entry.path(), &to.join(entry.file_name()))?;
            }
            return Ok(());
        }
        std::fs::copy(from, to).map(|_| ())
    }

    pub(super) fn shown(script: &ScriptCommand) -> String {
        match script {
            ScriptCommand::Shell(text) => text.clone(),
            ScriptCommand::Argv(argv) => argv.join(" "),
        }
    }

    fn record_path(main_root: &Path, id: &str) -> PathBuf {
        main_root
            .join(WORKTREES_DIR)
            .join(SETUP_DIR)
            .join(format!("{id}.json"))
    }

    fn save_record(path: &Path, ok: bool) {
        let at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let saved = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                let text = serde_json::to_string(&SetupRecord { ok, at_ms })
                    .map_err(std::io::Error::other)?;
                std::fs::write(path, text)
            });
        if let Err(err) = saved {
            tracing::warn!(
                "cannot save the worktree setup record {}: {err}",
                path.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::worktree::tests::git_repo;
    use crate::agent::worktree::{NewWorktree, ThreadWorktree};

    /// A repo whose root `.connor.jsonc` has `config` (JSON fields) and an ignored `.env`.
    fn repo(name: &str, config: &str) -> crate::scope::TestRepo {
        let root = git_repo(name);
        std::fs::write(
            root.join(".connor.jsonc"),
            format!("{{ \"title\": \"Root\", {config} }}"),
        )
        .unwrap();
        std::fs::write(root.join(".gitignore"), ".env\nnode_modules/\nout/\n").unwrap();
        crate::agent::worktree::tests::git(&root, &["add", "-A"]);
        crate::agent::worktree::tests::git(&root, &["commit", "-qm", "config"]);
        std::fs::write(root.join(".env"), "KEY=1\n").unwrap();
        root
    }

    fn create(root: &Path, id: &str) -> (ThreadWorktree, PathBuf) {
        let worktree = WorktreeHelpers::create(NewWorktree {
            root,
            thread_id: id,
            from: None,
        })
        .unwrap()
        .unwrap();
        let dir = WorktreeHelpers::thread_root(root, Some(&worktree)).unwrap();
        (worktree, dir)
    }

    #[tokio::test]
    async fn the_first_setup_of_a_worktree_gives_the_uncommitted_spec_notice_once() {
        let root = git_repo("setup-spec-notice");
        std::fs::write(root.join("a/.connor.md"), "# a\n").unwrap();
        let (_, dir) = create(&root, "n1");
        let notices = WorktreeScriptHelpers::setup(&dir).await;
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("`a/.connor.md`"), "{notices:?}");
        assert!(WorktreeScriptHelpers::setup(&dir).await.is_empty());
    }

    #[tokio::test]
    async fn setup_copies_runs_once_and_sees_the_worktree_env() {
        let root = repo(
            "setup-ok",
            r#""copy": [".env", "missing.txt"], "scripts": { "setup": "mkdir node_modules && cat .env > node_modules/env && echo \"$CONNOR_PORT $CONNOR_THREAD_ID $CONNOR_ROOT_PATH\" > node_modules/vars" }"#,
        );
        let (_, dir) = create(&root, "s1");
        let notices = WorktreeScriptHelpers::setup_with(&dir, true).await;
        assert!(notices[0].contains("copied .env"), "{notices:?}");
        assert!(notices[1].contains("passed"), "{notices:?}");
        assert_eq!(
            std::fs::read_to_string(dir.join("node_modules/env")).unwrap(),
            "KEY=1\n"
        );
        let vars = std::fs::read_to_string(dir.join("node_modules/vars")).unwrap();
        assert_eq!(vars.trim(), format!("20000 s1 {}", root.display()));
        assert!(
            WorktreeScriptHelpers::setup_with(&dir, true)
                .await
                .is_empty(),
            "setup runs once per worktree"
        );
    }

    #[tokio::test]
    async fn an_untrusted_repo_runs_no_setup() {
        let root = repo(
            "setup-untrusted",
            r#""copy": [".env"], "scripts": { "setup": "mkdir node_modules" }"#,
        );
        let (_, dir) = create(&root, "u1");
        let notices = WorktreeScriptHelpers::setup_with(&dir, false).await;
        assert!(notices[0].contains("not trusted"), "{notices:?}");
        assert!(!dir.join("node_modules").exists());
        assert!(!dir.join(".env").exists());
        let notices = WorktreeScriptHelpers::setup_with(&dir, true).await;
        assert!(notices.iter().any(|n| n.contains("passed")), "{notices:?}");
        assert!(dir.join("node_modules").is_dir(), "runs once trusted");
    }

    #[tokio::test]
    async fn local_settings_override_the_shared_setup_only_when_trusted() {
        let root = repo(
            "setup-local",
            r#""copy": [".env"], "scripts": { "setup": "mkdir shared" }"#,
        );
        std::fs::create_dir_all(root.join(".connor")).unwrap();
        std::fs::write(
            root.join(crate::config::LOCAL_FILE),
            r#"{ "copy": [], "scripts": { "setup": "mkdir mine" } }"#,
        )
        .unwrap();
        let (_, dir) = create(&root, "l1");
        let notices = WorktreeScriptHelpers::setup_with(&dir, false).await;
        assert!(notices[0].contains("not trusted"), "{notices:?}");
        assert!(!dir.join("mine").exists());
        let notices = WorktreeScriptHelpers::setup_with(&dir, true).await;
        assert!(notices[0].contains("`mkdir mine` passed"), "{notices:?}");
        assert!(dir.join("mine").is_dir() && !dir.join("shared").exists());
        assert!(
            !dir.join(".env").exists(),
            "the local `copy` replaces the shared one"
        );
        assert!(
            !dir.join(crate::config::LOCAL_FILE).exists(),
            "read from the main checkout only"
        );
    }

    #[tokio::test]
    async fn a_failed_setup_keeps_the_worktree_and_is_not_repeated() {
        let root = repo(
            "setup-fail",
            r#""scripts": { "setup": ["sh", "-c", "echo boom >&2; exit 3"] }"#,
        );
        let (worktree, dir) = create(&root, "f1");
        let notices = WorktreeScriptHelpers::setup_with(&dir, true).await;
        assert!(
            notices[0].contains("failed") && notices[0].contains("boom"),
            "{notices:?}"
        );
        assert!(WorktreeHelpers::exists(&root, &worktree));
        assert!(WorktreeScriptHelpers::setup_failed(&root, &worktree.path));
        assert!(
            WorktreeScriptHelpers::setup_with(&dir, true)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn the_main_tree_and_repos_without_scripts_run_nothing() {
        let root = repo("setup-none", r#""oneLiner": "r""#);
        assert!(
            WorktreeScriptHelpers::setup_with(&root, true)
                .await
                .is_empty()
        );
        assert!(WorktreeScriptHelpers::env(&root).is_empty());
        let (_, dir) = create(&root, "n1");
        assert!(
            WorktreeScriptHelpers::setup_with(&dir, true)
                .await
                .is_empty()
        );
        assert!(!dir.join(".env").exists());
    }

    #[test]
    fn archive_runs_before_removal_and_frees_the_port_block() {
        let root = repo(
            "archive",
            r#""scripts": { "archive": "echo \"$CONNOR_THREAD_ID\" > \"$CONNOR_ROOT_PATH/out/archived\"" }"#,
        );
        std::fs::create_dir_all(root.join("out")).unwrap();
        let (first, _) = create(&root, "a1");
        let (_, second_dir) = create(&root, "a2");
        let port = |dir: &Path| {
            WorktreeScriptHelpers::env(dir)
                .into_iter()
                .find(|(key, _)| key == "CONNOR_PORT")
                .unwrap()
                .1
        };
        let first_port = port(&root.join(&first.path));
        assert_ne!(first_port, port(&second_dir), "blocks do not overlap");
        assert!(
            WorktreeScriptHelpers::archive_with(&root.join(&first.path), false).is_none()
                && !root.join("out/archived").exists(),
            "an untrusted repo runs no archive script"
        );
        WorktreeHelpers::remove(&root, &first, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("out/archived")).unwrap(),
            "a1\n"
        );
        let (_, third_dir) = create(&root, "a3");
        assert_eq!(
            port(&third_dir),
            first_port,
            "the freed block is used again"
        );
    }

    #[test]
    fn copy_refuses_paths_outside_the_repo() {
        let root = repo("copy-bad", r#""oneLiner": "r""#);
        let (_, dir) = create(&root, "c1");
        let (notices, ok) = WorktreeScriptHelpers::copy_paths(
            &root,
            &dir,
            &["../x".to_string(), "/etc/passwd".to_string()],
        );
        assert!(!ok);
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert!(
            notices
                .iter()
                .all(|n| n.contains("not a repo-relative path"))
        );
    }
}
