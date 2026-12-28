#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions and fixtures may panic"
)]
//! `connor tui` in a pseudo-terminal, ended by SIGTERM or by its terminal closing while a
//! lead's child works (#905). The model is scripted and the child runs on a fake CLI agent
//! process: no network, no login.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use connor_backend::agent::{RunEvent, ThreadStore};
use connor_backend::scope::TestRepo;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::json;

use fake_acp::{SCENARIO_ENV, TestChild};

#[allow(dead_code, reason = "only the agent half is used here")]
#[path = "../../../../backend/tests/it/cases/fake_acp.rs"]
mod fake_acp;

/// Waits (at most 60 s: the test machine may be busy) until `done` holds.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out waiting until {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `connor tui` with a lead whose child runs on the fake CLI agent.
struct Tui {
    repo: TestRepo,
    _config: TestRepo,
    child: Box<dyn Child + Send + Sync>,
    terminal: Option<(Box<dyn MasterPty + Send>, Box<dyn Write + Send>)>,
    screen: Arc<Mutex<Vec<u8>>>,
    /// Reads the screen until `closing`; it holds the terminal open too.
    reader: Option<JoinHandle<()>>,
    closing: Arc<AtomicBool>,
    /// The fake agent's process.
    agent: u32,
}

impl Drop for Tui {
    /// A failed test leaves no process.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Tui {
    /// Starts it, makes a lead that spawns a child, and waits until the child's agent, which
    /// plays `scenario`, runs.
    fn with_working_child(scenario: &str) -> Self {
        let repo = Self::repo();
        let config = TestRepo::new("tui-signals-cfg").canonical();
        let pid_file = config.join("agent.pid");
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 40,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let child = pty
            .slave
            .spawn_command(Self::command(&repo, &config, scenario))
            .unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let writer = pty.master.take_writer().unwrap();
        let screen = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&screen);
        let closing = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&closing);
        let reader = std::thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(n @ 1..) = reader.read(&mut chunk) {
                seen.lock().unwrap().extend_from_slice(&chunk[..n]);
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
        });
        let mut tui = Self {
            repo,
            _config: config,
            child,
            terminal: Some((pty.master, writer)),
            screen,
            reader: Some(reader),
            closing,
            agent: 0,
        };
        // Raw mode is on once the alternate screen is.
        until("the TUI started", || tui.shows("\x1b[?1049h"));
        tui.type_line("/orchestrate");
        tui.type_line("go");
        until("the child's agent runs", || {
            tui.agent = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|pid| pid.trim().parse().ok())
                .unwrap_or(0);
            tui.agent != 0
        });
        tui
    }

    /// The components `b` and the root, with a `session_end` hook that writes `ended`.
    fn repo() -> TestRepo {
        let repo = TestRepo::new("tui-signals").canonical();
        std::fs::create_dir_all(repo.join("b")).unwrap();
        std::fs::write(repo.join("b/.connor.jsonc"), "{}").unwrap();
        let ended = repo.join("ended").display().to_string();
        let meta = json!({ "hooks": [{ "event": "session_end", "command": ["touch", ended] }] });
        std::fs::write(repo.join(".connor.jsonc"), meta.to_string()).unwrap();
        repo
    }

    fn command(repo: &Path, config: &Path, scenario: &str) -> CommandBuilder {
        let providers = config.join("providers.jsonc");
        let account = config.join("account");
        // The threads are saved there, where the test's own `ThreadStore` looks for them.
        let home = TestRepo::home_of(repo).unwrap();
        for dir in [&account, &home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let instance = json!({ "instances": { "fake": {
            "driver": "claude-cli",
            "command": [Self::adapter(config).display().to_string()],
            "env": {
                "CLAUDE_CONFIG_DIR": account.display().to_string(),
                "CLAUDE_CODE_EXECUTABLE": "/bin/false",
                SCENARIO_ENV: scenario
            }
        } } });
        std::fs::write(&providers, instance.to_string()).unwrap();
        let script = config.join("script.json");
        let turns = json!([{
            "content": [
                { "type": "tool_use", "id": "s1", "name": "spawn_thread", "input": {
                    "component": "b", "goal": "g", "prompt": "work", "provider": "cli:fake"
                } },
                { "type": "tool_use", "id": "w1", "name": "wait_threads",
                  "input": { "until": "all" } }
            ],
            "stop": "tool_use"
        }]);
        std::fs::write(&script, turns.to_string()).unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_connor"));
        command.args(["tui", "--no-worktree", "--root"]);
        command.arg(repo);
        command.arg("--scripted");
        command.arg(&script);
        command.cwd(repo);
        for name in ["CONNOR_REPLAY", "CONNOR_RECORD", "CONNOR_MODEL"] {
            command.env_remove(name);
        }
        command.env("CONNOR_PROVIDER", "anthropic");
        command.env("CONNOR_PROVIDERS", &providers);
        command.env("CONNOR_TRUST_REPO", "1");
        command.env("HOME", &home);
        command.env("TERM", "xterm-256color");
        command
    }

    /// The fake adapter: it writes its process id, then becomes the fake agent.
    fn adapter(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-claude-agent-acp");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 0.104.1; exit 0; fi\necho $$ > '{}'\nexec '{}' {} \"$@\"\n",
            dir.join("agent.pid").display(),
            std::env::current_exe().unwrap().display(),
            TestChild::agent_args().join(" ")
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn shows(&self, text: &str) -> bool {
        let screen = self.screen.lock().unwrap();
        screen.windows(text.len()).any(|w| w == text.as_bytes())
    }

    fn type_line(&mut self, line: &str) {
        let (_, writer) = self.terminal.as_mut().unwrap();
        writer.write_all(format!("{line}\r").as_bytes()).unwrap();
        writer.flush().unwrap();
    }

    /// Types without Enter.
    fn type_keys(&mut self, keys: &str) {
        let (_, writer) = self.terminal.as_mut().unwrap();
        writer.write_all(keys.as_bytes()).unwrap();
        writer.flush().unwrap();
    }

    /// Closes the terminal: the system sends SIGHUP to its session.
    fn close_terminal(&mut self) {
        self.closing.store(true, Ordering::Relaxed);
        // The echo wakes the reader.
        self.terminal.as_mut().unwrap().1.write_all(b"x").unwrap();
        self.reader.take().unwrap().join().unwrap();
        self.terminal = None;
    }

    fn terminate(&self) {
        let pid = self.child.process_id().unwrap().to_string();
        let sent = Command::new("kill").args(["-TERM", &pid]).status().unwrap();
        assert!(sent.success());
    }

    /// The exit code, once the process ended.
    fn exit_code(&mut self) -> u32 {
        let mut code = None;
        until("connor ended", || {
            code = self.child.try_wait().unwrap().map(|s| s.exit_code());
            code.is_some()
        });
        code.unwrap()
    }

    /// The last run event of each saved thread: (it has a lead, the event).
    fn last_events(&self) -> Vec<(bool, Option<RunEvent>)> {
        let store = ThreadStore::new(&self.repo);
        let mut events: Vec<_> = store
            .summaries()
            .unwrap()
            .into_iter()
            .map(|row| {
                let (header, thread, _) = store.load(&row.header.id).unwrap();
                assert!(store.lock(&header.id).is_ok(), "the thread's lock ended");
                let last = thread.run.view().last.map(|transition| transition.event);
                (header.origin.parent().is_some(), last)
            })
            .collect();
        events.sort_by_key(|(child, _)| *child);
        events
    }

    fn assert_saved_as_cancelled_and_nothing_left(&self) {
        assert_eq!(
            self.last_events(),
            [
                (false, Some(RunEvent::Cancel)),
                (true, Some(RunEvent::Cancel))
            ]
        );
        assert!(self.repo.join("ended").exists(), "session_end hook ran");
        self.assert_no_agent_left();
    }

    fn assert_no_agent_left(&self) {
        let pid = self.agent.to_string();
        until("the agent process is gone", || {
            let found = Command::new("kill").args(["-0", &pid]).output().unwrap();
            !found.status.success()
        });
    }
}

#[test]
fn sigterm_saves_a_working_child_as_cancelled_and_leaves_no_process() {
    let mut tui = Tui::with_working_child("until-cancel");
    tui.terminate();
    assert_eq!(tui.exit_code(), 143);
    tui.assert_saved_as_cancelled_and_nothing_left();
    assert!(tui.shows("\x1b[?1049l"), "the terminal is restored");
}

#[test]
fn a_closed_terminal_saves_a_working_child_as_cancelled_and_leaves_no_process() {
    let mut tui = Tui::with_working_child("until-cancel");
    tui.close_terminal();
    assert_eq!(tui.exit_code(), 129);
    tui.assert_saved_as_cancelled_and_nothing_left();
}

#[test]
fn an_agent_that_does_not_stop_is_killed_at_the_time_limit() {
    let mut tui = Tui::with_working_child("hang");
    let start = Instant::now();
    tui.terminate();
    assert_eq!(tui.exit_code(), 143);
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "{:?}",
        start.elapsed()
    );
    tui.assert_no_agent_left();
}

#[test]
fn a_second_ctrl_q_does_not_wait_for_an_agent_that_does_not_stop() {
    let mut tui = Tui::with_working_child("hang");
    tui.type_keys("\x11");
    until("the quit waits", || tui.shows("Ctrl+Q again"));
    assert!(tui.child.try_wait().unwrap().is_none(), "it still waits");
    let again = std::time::Instant::now();
    tui.type_keys("\x11");
    assert_eq!(tui.exit_code(), 0);
    // Without the second one the quit ends after 10 s.
    assert!(again.elapsed() < std::time::Duration::from_secs(8));
    assert!(tui.shows("\x1b[?1049l"), "the terminal is restored");
    tui.assert_no_agent_left();
}

#[test]
fn a_closed_terminal_keeps_the_unsaved_text_of_the_editor() {
    let mut tui = Tui::with_working_child("until-cancel");
    let spec = tui.repo.join("b/.connor.md");
    std::fs::write(&spec, "# B\n").unwrap();
    tui.type_line("/spec edit b");
    until("the editor is open", || tui.shows("NORMAL"));
    tui.type_keys("iZ");
    until("the text changed", || tui.shows("[+]"));
    tui.close_terminal();
    assert_eq!(tui.exit_code(), 129);
    assert_eq!(std::fs::read_to_string(&spec).unwrap(), "# B\n");
    let dir = connor_backend::scope::UserState::dir(&tui.repo).join("unsaved");
    let kept: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
    assert_eq!(kept.len(), 1);
    let text = std::fs::read_to_string(kept[0].path()).unwrap();
    // `close_terminal` types one more letter.
    let (_, text) = text.split_once('\n').unwrap();
    assert!(text.starts_with('Z') && text.ends_with("# B\n"), "{text}");
}
