//! The adapter process: argv without a shell, JSON-RPC lines on stdin and stdout.

use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};

use agent_client_protocol::Lines;
use futures_util::{Sink, Stream};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::CliError;
use crate::llm::{CliLaunch, ProviderKeys};

/// JSON-RPC lines to and from the adapter.
pub(super) type AdapterLines = Lines<
    Pin<Box<dyn Sink<String, Error = std::io::Error> + Send>>,
    Pin<Box<dyn Stream<Item = std::io::Result<String>> + Send>>,
>;

/// Bytes of the adapter's stderr kept for error messages.
const STDERR_TAIL: usize = 4096;

/// A running adapter. Dropping it kills the process.
pub(super) struct AdapterProcess {
    /// Held so the process lives as long as the turn (`kill_on_drop`).
    _group: crate::scope::GroupKiller,
    _child: Child,
    stderr: Arc<Mutex<String>>,
}

impl AdapterProcess {
    /// Starts the adapter in `cwd` with the launch's environment added.
    pub fn spawn(launch: &CliLaunch, cwd: &Path) -> Result<(Self, AdapterLines), CliError> {
        let (program, args) = launch.argv.split_first().ok_or_else(|| CliError::Start {
            reason: "the adapter argv is empty".to_string(),
        })?;
        let mut command = Command::new(program);
        Self::keys_env(command.as_std_mut(), launch, &|name| std::env::var_os(name));
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .args(args)
            .envs(&launch.env)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| CliError::Start {
                reason: format!("cannot start `{program}`: {err}"),
            })?;
        let group = crate::scope::GroupKiller::track(child.id(), cwd);
        let missing = || CliError::Start {
            reason: "the adapter has no stdio pipes".to_string(),
        };
        let stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(pipe) = child.stderr.take() {
            tokio::spawn(Self::keep_tail(pipe, Arc::clone(&stderr)));
        }
        let lines = Lines::new(Self::sink(stdin), Self::stream(stdout));
        Ok((
            Self {
                _group: group,
                _child: child,
                stderr,
            },
            lines,
        ))
    }

    /// Scrubs `command` like every child (Connor's token, every provider key), then gives
    /// back only the adapter's own provider key ([`ProviderKeys::adapter_keys`]), read
    /// with `var` from Connor's environment.
    fn keys_env(
        command: &mut std::process::Command,
        launch: &CliLaunch,
        var: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    ) {
        crate::scope::ChildEnv::scrub(command);
        // Also when no entry point called `ProviderKeys::protect` (an embedding, a test).
        for name in ProviderKeys::names(None) {
            command.env_remove(name);
        }
        for name in ProviderKeys::adapter_keys(launch) {
            if let Some(value) = var(name) {
                command.env(name, value);
            }
        }
    }

    /// The last bytes the adapter wrote to stderr.
    pub fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .trim()
            .to_string()
    }

    fn sink(stdin: ChildStdin) -> Pin<Box<dyn Sink<String, Error = std::io::Error> + Send>> {
        Box::pin(futures_util::sink::unfold(
            stdin,
            async |mut stdin: ChildStdin, line: String| {
                stdin.write_all(line.as_bytes()).await?;
                stdin.write_all(b"\n").await?;
                stdin.flush().await?;
                Ok::<_, std::io::Error>(stdin)
            },
        ))
    }

    /// JSON-RPC lines only: a line that is not a JSON object or array (a banner, a log
    /// line) is skipped.
    fn stream(stdout: ChildStdout) -> Pin<Box<dyn Stream<Item = std::io::Result<String>> + Send>> {
        Box::pin(futures_util::stream::unfold(
            BufReader::new(stdout).lines(),
            async |mut lines| loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let start = line.trim_start();
                        if start.starts_with('{') || start.starts_with('[') {
                            return Some((Ok(line), lines));
                        }
                    }
                    Ok(None) => return None,
                    Err(err) => return Some((Err(err), lines)),
                }
            },
        ))
    }

    async fn keep_tail(mut pipe: tokio::process::ChildStderr, tail: Arc<Mutex<String>>) {
        let mut buf = [0u8; 1024];
        while let Ok(n) = pipe.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let mut tail = tail.lock().unwrap_or_else(PoisonError::into_inner);
            tail.push_str(&String::from_utf8_lossy(&buf[..n]));
            if tail.len() > STDERR_TAIL {
                let mut cut = tail.len() - STDERR_TAIL;
                while !tail.is_char_boundary(cut) {
                    cut += 1;
                }
                tail.drain(..cut);
            }
        }
    }
}
