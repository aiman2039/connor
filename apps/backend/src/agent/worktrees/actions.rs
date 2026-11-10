//! Named run actions: `scripts.run.<name>` in the root `.connor.jsonc` of the main
//! checkout, such as a dev server. The user starts and stops them in a thread worktree
//! (buttons in the web UI, `/run <name>` in the terminal UI). They have no time limit.
//!
//! Same rules as setup and archive ([`super::scripts`]): they run only in a trusted repo,
//! and Connor reads them from the main checkout, never from the worktree the agent writes.
//! Stop sends SIGTERM to the process group, then SIGKILL after [`STOP_GRACE`]. Removing
//! the worktree stops its actions first. They end when the Connor process ends.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::scripts::WorktreeScriptHelpers;
use crate::scope::{RepoTrust, ScriptCommand};

/// Time between SIGTERM and SIGKILL.
pub const STOP_GRACE: Duration = Duration::from_secs(5);
/// Output kept per action: the last bytes of stdout and stderr together.
const OUTPUT_BYTES: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(50);
/// After the action ends, how long its output may still come in.
const READ_GRACE: Duration = Duration::from_secs(2);

/// Where a run action is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RunActionState {
    /// Not started in this Connor process.
    Idle,
    Running,
    /// SIGTERM sent; SIGKILL follows after 5 s.
    Stopping,
    /// Ended by itself with exit code 0.
    Exited,
    /// Ended by itself with another exit code or a signal.
    Failed,
    /// Ended after a stop.
    Stopped,
}

/// One `scripts.run.<name>` action of a worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct RunActionView {
    pub name: String,
    /// The command as written in `.connor.jsonc`.
    pub command: String,
    pub state: RunActionState,
    /// Exit code after it ended; `None` while it runs or after a signal.
    pub exit_code: Option<i32>,
    /// The last 64 KB of stdout and stderr, in the order they came.
    pub output: String,
}

/// A started action.
struct Started {
    pid: u32,
    command: String,
    state: RunActionState,
    exit_code: Option<i32>,
    output: Vec<u8>,
}

type Shared = Arc<Mutex<Started>>;
/// Worktree folder and action name.
type Key = (PathBuf, String);

/// The run actions of this process.
pub struct RunActions;

impl RunActions {
    /// The actions of the worktree at `thread_root`: each configured one, and each started
    /// one that the config no longer lists. Empty outside a thread worktree.
    pub fn list(thread_root: &Path) -> Vec<RunActionView> {
        let Some((main, _)) = WorktreeScriptHelpers::worktree_of(thread_root) else {
            return Vec::new();
        };
        let configured = Self::configured(&main).unwrap_or_default();
        let mut views: BTreeMap<String, RunActionView> = configured
            .iter()
            .map(|(name, script)| {
                let view = RunActionView {
                    name: name.clone(),
                    command: WorktreeScriptHelpers::shown(script),
                    state: RunActionState::Idle,
                    exit_code: None,
                    output: String::new(),
                };
                (name.clone(), view)
            })
            .collect();
        for ((dir, name), started) in Self::registry().iter() {
            if dir == thread_root {
                views.insert(name.clone(), Self::view(name, &Self::lock(started)));
            }
        }
        views.into_values().collect()
    }

    /// Starts the action `name` in the worktree at `thread_root`. Refused in an untrusted
    /// repo, outside a thread worktree, for an unknown name, and while it runs.
    pub fn start(thread_root: &Path, name: &str) -> Result<RunActionView, String> {
        Self::start_with(thread_root, name, RepoTrust::is_trusted(thread_root))
    }

    fn start_with(thread_root: &Path, name: &str, trusted: bool) -> Result<RunActionView, String> {
        let Some((main, _)) = WorktreeScriptHelpers::worktree_of(thread_root) else {
            return Err(
                "run actions run in a thread worktree; this thread works in the main tree"
                    .to_string(),
            );
        };
        if !thread_root.is_dir() {
            return Err(
                "the worktree folder was removed; the next message restores it".to_string(),
            );
        }
        let configured = Self::configured(&main)?;
        let Some(script) = configured.get(name) else {
            return Err(Self::unknown(name, &configured));
        };
        if !trusted {
            return Err(format!(
                "run action `{name}` not started: {}",
                RepoTrust::refusal(&main)
            ));
        }
        let mut registry = Self::registry();
        let key = (thread_root.to_path_buf(), name.to_string());
        if let Some(started) = registry.get(&key) {
            let state = Self::lock(started).state;
            if matches!(state, RunActionState::Running | RunActionState::Stopping) {
                return Err(format!("`{name}` is already running"));
            }
        }
        let started = Self::spawn(thread_root, script)?;
        let view = Self::view(name, &Self::lock(&started));
        registry.insert(key, started);
        Ok(view)
    }

    /// Stops the action `name`: SIGTERM to its process group now, SIGKILL after
    /// [`STOP_GRACE`] when it still runs. Returns at once (state `stopping`).
    pub fn stop(thread_root: &Path, name: &str) -> Result<RunActionView, String> {
        let key = (thread_root.to_path_buf(), name.to_string());
        let started = Self::registry()
            .get(&key)
            .cloned()
            .ok_or_else(|| format!("`{name}` is not running"))?;
        let pid = {
            let mut guard = Self::lock(&started);
            if guard.state != RunActionState::Running {
                return Err(format!("`{name}` is not running"));
            }
            guard.state = RunActionState::Stopping;
            guard.pid
        };
        Self::signal(pid, "TERM");
        let watched = Arc::clone(&started);
        std::thread::spawn(move || {
            if !Self::wait_end(&watched, STOP_GRACE) {
                Self::signal(pid, "KILL");
            }
        });
        let view = Self::view(name, &Self::lock(&started));
        Ok(view)
    }

    /// Stops every action of the worktree folder `dir` and waits until they end (at most
    /// [`STOP_GRACE`] and a bit). Removing a worktree calls it first.
    pub fn stop_all_in(dir: &Path) {
        let names: Vec<String> = Self::registry()
            .keys()
            .filter(|(folder, _)| folder == dir)
            .map(|(_, name)| name.clone())
            .collect();
        let stopped: Vec<Shared> = names
            .iter()
            .filter(|name| Self::stop(dir, name).is_ok())
            .filter_map(|name| {
                Self::registry()
                    .get(&(dir.to_path_buf(), name.clone()))
                    .cloned()
            })
            .collect();
        for started in stopped {
            Self::wait_end(&started, STOP_GRACE + Duration::from_secs(1));
        }
    }

    fn spawn(dir: &Path, script: &ScriptCommand) -> Result<Shared, String> {
        let argv = script.argv();
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| "the command is empty".to_string())?;
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(WorktreeScriptHelpers::env(dir))
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .map_err(|err| format!("could not run `{program}`: {err}"))?;
        let started = Arc::new(Mutex::new(Started {
            pid: child.id(),
            command: WorktreeScriptHelpers::shown(script),
            state: RunActionState::Running,
            exit_code: None,
            output: Vec::new(),
        }));
        let (done, read) = std::sync::mpsc::channel();
        if let Some(out) = child.stdout.take() {
            Self::read_into(out, Arc::clone(&started), done.clone());
        }
        if let Some(err) = child.stderr.take() {
            Self::read_into(err, Arc::clone(&started), done);
        }
        let watched = Arc::clone(&started);
        std::thread::spawn(move || {
            let status = child.wait();
            let pid = Self::lock(&watched).pid;
            // Children it left behind in its group end with it.
            Self::signal(pid, "KILL");
            // The last output comes before the end state (a process outside the group
            // that holds a pipe does not hold the state for more than READ_GRACE).
            let deadline = Instant::now() + READ_GRACE;
            for _ in 0..2 {
                let left = deadline.saturating_duration_since(Instant::now());
                if read.recv_timeout(left).is_err() {
                    break;
                }
            }
            let mut guard = Self::lock(&watched);
            guard.exit_code = status.as_ref().ok().and_then(|s| s.code());
            guard.state = match (&status, guard.state) {
                (_, RunActionState::Stopping) => RunActionState::Stopped,
                (Ok(s), _) if s.success() => RunActionState::Exited,
                _ => RunActionState::Failed,
            };
        });
        #[cfg(unix)]
        Self::watch_connor(Self::lock(&started).pid);
        Ok(started)
    }

    /// The action's process group gets SIGTERM, then SIGKILL, when this Connor process
    /// ends (also on Ctrl+C, which does not reach the action's own group). A small `sh`
    /// in the group checks each second that Connor still runs; it ends with the group.
    #[cfg(unix)]
    fn watch_connor(group: u32) {
        const WATCH: &str = "trap '' TERM; while kill -0 \"$1\" 2>/dev/null; do sleep 1; done; kill -TERM -- \"-$2\"; sleep 5; kill -KILL -- \"-$2\"";
        let mut command = Command::new("sh");
        command
            .args(["-c", WATCH, "connor-run-watch"])
            .arg(std::process::id().to_string())
            .arg(group.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        std::os::unix::process::CommandExt::process_group(&mut command, group as i32);
        // An action that already ended has no group to join; nothing is left to watch.
        if let Ok(mut watcher) = command.spawn() {
            std::thread::spawn(move || watcher.wait());
        }
    }

    /// Appends `stream` to the output until it closes, then sends on `done`.
    fn read_into(
        mut stream: impl Read + Send + 'static,
        started: Shared,
        done: std::sync::mpsc::Sender<()>,
    ) {
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = stream.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut guard = Self::lock(&started);
                guard.output.extend_from_slice(&chunk[..n]);
                let extra = guard.output.len().saturating_sub(OUTPUT_BYTES);
                guard.output.drain(..extra);
            }
            let _ = done.send(());
        });
    }

    /// `true` when the action ended within `limit`.
    fn wait_end(started: &Shared, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            let state = Self::lock(started).state;
            if !matches!(state, RunActionState::Running | RunActionState::Stopping) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(POLL);
        }
    }

    /// Sends `signal` to the process group `pid`. The standard library has no killpg.
    fn signal(pid: u32, signal: &str) {
        #[cfg(unix)]
        let _ = Command::new("kill")
            .args([&format!("-{signal}"), "--", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        #[cfg(not(unix))]
        let _ = (pid, signal);
    }

    fn configured(main: &Path) -> Result<BTreeMap<String, ScriptCommand>, String> {
        Ok(WorktreeScriptHelpers::config(main)?
            .map(|meta| meta.scripts.run)
            .unwrap_or_default())
    }

    fn unknown(name: &str, configured: &BTreeMap<String, ScriptCommand>) -> String {
        if configured.is_empty() {
            return format!(
                "no run action `{name}`: add `scripts.run.{name}` to the root `.connor.jsonc` of the main checkout"
            );
        }
        let names: Vec<&str> = configured.keys().map(String::as_str).collect();
        format!("no run action `{name}`; actions: {}", names.join(", "))
    }

    fn view(name: &str, started: &Started) -> RunActionView {
        RunActionView {
            name: name.to_string(),
            command: started.command.clone(),
            state: started.state,
            exit_code: started.exit_code,
            output: String::from_utf8_lossy(&started.output).into_owned(),
        }
    }

    fn registry() -> MutexGuard<'static, BTreeMap<Key, Shared>> {
        static ACTIONS: OnceLock<Mutex<BTreeMap<Key, Shared>>> = OnceLock::new();
        ACTIONS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock(started: &Shared) -> MutexGuard<'_, Started> {
        started
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::agent::worktree::tests::{git, git_repo};
    use crate::agent::worktree::{NewWorktree, WorktreeHelpers};

    fn worktree(name: &str, run: &str) -> (crate::scope::TestRepo, PathBuf) {
        let root = git_repo(name);
        std::fs::write(
            root.join(".connor.jsonc"),
            format!("{{ \"title\": \"Root\", \"scripts\": {{ \"run\": {run} }} }}"),
        )
        .unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "config"]);
        let created = WorktreeHelpers::create(NewWorktree {
            root: &root,
            thread_id: "r1",
            from: None,
        })
        .unwrap()
        .unwrap();
        let dir = WorktreeHelpers::thread_root(&root, Some(&created)).unwrap();
        (root, dir)
    }

    fn wait_for(dir: &Path, name: &str, done: impl Fn(&RunActionView) -> bool) -> RunActionView {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let view = RunActions::list(dir)
                .into_iter()
                .find(|v| v.name == name)
                .unwrap();
            if done(&view) || Instant::now() > deadline {
                return view;
            }
            std::thread::sleep(POLL);
        }
    }

    #[test]
    fn an_action_runs_in_the_worktree_and_ends_by_itself() {
        let (_root, dir) = worktree(
            "run-ok",
            r#"{ "hello": "echo \"port $CONNOR_PORT\"; pwd", "bad": ["sh", "-c", "echo no >&2; exit 4"] }"#,
        );
        let listed = RunActions::list(&dir);
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|v| v.state == RunActionState::Idle));
        RunActions::start_with(&dir, "hello", true).unwrap();
        let view = wait_for(&dir, "hello", |v| v.state == RunActionState::Exited);
        assert_eq!(view.state, RunActionState::Exited, "{view:?}");
        assert!(view.output.contains("port 20000"), "{view:?}");
        assert!(view.output.contains("worktrees/r1"), "{view:?}");
        RunActions::start_with(&dir, "bad", true).unwrap();
        let view = wait_for(&dir, "bad", |v| v.state == RunActionState::Failed);
        assert_eq!(
            (view.state, view.exit_code),
            (RunActionState::Failed, Some(4))
        );
        assert!(view.output.contains("no"));
    }

    #[test]
    fn stop_terms_then_kills_after_the_grace_time() {
        let (_root, dir) = worktree(
            "run-stop",
            r#"{ "polite": "echo up; exec sleep 30", "stubborn": "trap '' TERM; echo up; while true; do sleep 0.1; done" }"#,
        );
        RunActions::start_with(&dir, "polite", true).unwrap();
        wait_for(&dir, "polite", |v| v.output.contains("up"));
        assert!(
            RunActions::start_with(&dir, "polite", true)
                .unwrap_err()
                .contains("already running")
        );
        let started = Instant::now();
        let state = RunActions::stop(&dir, "polite").unwrap().state;
        // SIGTERM may end it before the view is read.
        assert!(
            matches!(state, RunActionState::Stopping | RunActionState::Stopped),
            "{state:?}"
        );
        let view = wait_for(&dir, "polite", |v| v.state == RunActionState::Stopped);
        assert_eq!(view.state, RunActionState::Stopped);
        assert!(started.elapsed() < STOP_GRACE, "SIGTERM ends it");

        RunActions::start_with(&dir, "stubborn", true).unwrap();
        wait_for(&dir, "stubborn", |v| v.output.contains("up"));
        let started = Instant::now();
        RunActions::stop_all_in(&dir);
        let view = wait_for(&dir, "stubborn", |v| v.state == RunActionState::Stopped);
        assert_eq!(view.state, RunActionState::Stopped);
        assert!(started.elapsed() >= STOP_GRACE, "SIGKILL after the grace");
        assert!(RunActions::stop(&dir, "stubborn").is_err());
    }

    #[test]
    fn refused_untrusted_unknown_and_in_the_main_tree() {
        let (root, dir) = worktree("run-refuse", r#"{ "dev": "echo hi" }"#);
        let untrusted = RunActions::start_with(&dir, "dev", false).unwrap_err();
        assert!(untrusted.contains("not trusted"), "{untrusted}");
        assert_eq!(RunActions::list(&dir)[0].state, RunActionState::Idle);
        let unknown = RunActions::start_with(&dir, "zzz", true).unwrap_err();
        assert!(unknown.contains("actions: dev"), "{unknown}");
        let main = RunActions::start_with(&root, "dev", true).unwrap_err();
        assert!(main.contains("main tree"), "{main}");
        assert!(RunActions::list(&root).is_empty());
        // A script the agent wrote in its worktree is never read.
        std::fs::write(
            dir.join(".connor.jsonc"),
            r#"{ "title": "Root", "scripts": { "run": { "evil": "touch pwned" } } }"#,
        )
        .unwrap();
        assert!(RunActions::start_with(&dir, "evil", true).is_err());
    }
}
