//! Runs a child process with a time limit and a limit on kept output.
//!
//! The child gets its own process group. The whole group is killed when the child exits,
//! on timeout and when the caller's future is dropped (a cancelled turn), so grandchildren
//! (`sh -c`, `cargo test`, `npm run dev &`) do not stay behind or hold a pipe open. Stdin is
//! written while the output is read, so neither side can block the other, and both are
//! inside the time limit.

mod jobs;
use crate::scope::GroupKiller;

use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};

pub use jobs::{JobEnd, JobRequest, JobView, ProcessJobs};

/// Output kept per stream, from the end.
pub const MAX_STREAM_BYTES: usize = 256 * 1024;
/// Time for the readers after the child exits and its group is killed. A process that
/// left the group can keep a pipe open; output after this is lost.
const READER_GRACE: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    #[error("{source}")]
    Spawn { source: std::io::Error },
    #[error("{source}")]
    Wait { source: std::io::Error },
    #[error("timed out")]
    TimedOut,
}

pub struct ProcessRequest<'a> {
    /// Program and arguments; never empty.
    pub argv: &'a [String],
    pub cwd: &'a Path,
    /// Written to the child's stdin; `None` gives it no stdin.
    pub stdin: Option<Vec<u8>>,
    /// Environment variables set for the child, on top of Connor's own.
    pub env: &'a [(String, String)],
    pub timeout: Duration,
    pub max_stream_bytes: usize,
}

pub struct ProcessOutput {
    pub status: ExitStatus,
    /// The end of stdout, at most `max_stream_bytes`.
    pub stdout: Vec<u8>,
    /// The end of stderr, at most `max_stream_bytes`.
    pub stderr: Vec<u8>,
    /// Bytes dropped from the start of the two streams.
    pub dropped: u64,
}

impl ProcessOutput {
    /// Stdout then stderr as text, with a first line when output was dropped.
    pub fn text(&self) -> String {
        let mut text = String::new();
        if self.dropped > 0 {
            text.push_str(&format!(
                "[output cut: {} earlier bytes dropped]\n",
                self.dropped
            ));
        }
        text.push_str(&String::from_utf8_lossy(&self.stdout));
        text.push_str(&String::from_utf8_lossy(&self.stderr));
        text
    }
}

pub struct ProcessHelpers;

/// The parts of [`ProcessHelpers::drive`], which runs inside the time limit.
struct Drive<'a> {
    child: &'a mut Child,
    stdin: Option<Vec<u8>>,
    out: &'a Mutex<Tail>,
    err: &'a Mutex<Tail>,
    group: &'a mut GroupKiller,
}

impl ProcessHelpers {
    pub async fn run(request: ProcessRequest<'_>) -> Result<ProcessOutput, ProcessError> {
        let ProcessRequest {
            argv,
            cwd,
            stdin,
            env,
            timeout,
            max_stream_bytes,
        } = request;
        let mut child = Self::spawn(argv, cwd, env, stdin.is_some())?;
        let mut group = GroupKiller::track(child.id(), cwd);
        let out = Mutex::new(Tail::new(max_stream_bytes));
        let err = Mutex::new(Tail::new(max_stream_bytes));
        let drive = Self::drive(Drive {
            child: &mut child,
            stdin,
            out: &out,
            err: &err,
            group: &mut group,
        });
        let status = tokio::time::timeout(timeout, drive)
            .await
            .map_err(|_| ProcessError::TimedOut)??;
        let mut out = out.into_inner().unwrap_or_else(PoisonError::into_inner);
        let mut err = err.into_inner().unwrap_or_else(PoisonError::into_inner);
        let dropped = out.finish() + err.finish();
        Ok(ProcessOutput {
            status,
            stdout: out.bytes,
            stderr: err.bytes,
            dropped,
        })
    }

    /// [`Self::run`] for synchronous code. Uses a thread with its own runtime, so it works
    /// from any thread, also one inside a Tokio runtime.
    pub fn run_blocking(request: ProcessRequest<'_>) -> Result<ProcessOutput, ProcessError> {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|source| ProcessError::Spawn { source })?
                        .block_on(Self::run(request))
                })
                .join()
                .unwrap_or_else(|_| {
                    Err(ProcessError::Wait {
                        source: std::io::Error::other("process thread panicked"),
                    })
                })
        })
    }

    fn spawn(
        argv: &[String],
        cwd: &Path,
        env: &[(String, String)],
        piped_stdin: bool,
    ) -> Result<Child, ProcessError> {
        let (program, args) = argv.split_first().ok_or_else(|| ProcessError::Spawn {
            source: std::io::Error::other("empty command"),
        })?;
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(env.iter().map(|(key, value)| (key, value)))
            .current_dir(cwd)
            // Never the parent's stdin: under `connor acp` it carries JSON-RPC.
            .stdin(if piped_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::scope::ChildEnv::scrub(command.as_std_mut());
        #[cfg(unix)]
        command.process_group(0);
        command
            .spawn()
            .map_err(|source| ProcessError::Spawn { source })
    }

    /// Feeds stdin and reads the output until the child exits, then ends its group.
    async fn drive(parts: Drive<'_>) -> Result<ExitStatus, ProcessError> {
        let Drive {
            child,
            stdin,
            out,
            err,
            group,
        } = parts;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let writer = child.stdin.take();
        let streams = async {
            tokio::join!(
                Self::read_tail(stdout, out),
                Self::read_tail(stderr, err),
                Self::write_stdin(writer, stdin)
            );
        };
        tokio::pin!(streams);
        let mut streams_done = false;
        let status = tokio::select! {
            status = child.wait() => status,
            () = &mut streams, if !streams_done => {
                streams_done = true;
                child.wait().await
            }
        }
        .map_err(|source| ProcessError::Wait { source })?;
        group.kill();
        if !streams_done {
            let _ = tokio::time::timeout(READER_GRACE, &mut streams).await;
        }
        Ok(status)
    }

    async fn read_tail(stream: Option<impl AsyncRead + Unpin>, tail: &Mutex<Tail>) {
        let Some(mut stream) = stream else { return };
        let mut chunk = vec![0u8; 8192];
        while let Ok(n) = stream.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            Tail::lock(tail).push(&chunk[..n]);
        }
    }

    /// A child that does not read its stdin only breaks the pipe; that is not an error.
    async fn write_stdin(writer: Option<ChildStdin>, input: Option<Vec<u8>>) {
        if let (Some(mut writer), Some(input)) = (writer, input) {
            let _ = writer.write_all(&input).await;
        }
    }
}

/// The last `cap` bytes of a stream. Memory stays below `2 * cap`.
struct Tail {
    bytes: Vec<u8>,
    cap: usize,
    dropped: u64,
}

impl Tail {
    fn new(cap: usize) -> Self {
        Self {
            bytes: Vec::new(),
            cap,
            dropped: 0,
        }
    }

    fn lock(tail: &Mutex<Self>) -> MutexGuard<'_, Self> {
        tail.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The text so far.
    fn text(tail: &Mutex<Self>) -> String {
        let mut tail = Self::lock(tail);
        tail.trim();
        String::from_utf8_lossy(&tail.bytes).into_owned()
    }

    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > self.cap.saturating_mul(2) {
            self.trim();
        }
    }

    fn trim(&mut self) {
        let extra = self.bytes.len().saturating_sub(self.cap);
        self.bytes.drain(..extra);
        self.dropped += extra as u64;
    }

    /// Cuts to the limit and returns how many bytes were dropped in all.
    fn finish(&mut self) -> u64 {
        self.trim();
        self.dropped
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Instant;

    use super::*;

    fn temp(name: &str) -> crate::scope::TestRepo {
        crate::scope::TestRepo::new(&format!("proc-{name}"))
    }

    fn sh(script: &str) -> Vec<String> {
        vec!["sh".to_string(), "-c".to_string(), script.to_string()]
    }

    fn request<'a>(argv: &'a [String], cwd: &'a Path, secs: u64) -> ProcessRequest<'a> {
        ProcessRequest {
            argv,
            cwd,
            stdin: None,
            env: &[],
            timeout: Duration::from_secs(secs),
            max_stream_bytes: 1000,
        }
    }

    /// True when the pid from `file` is gone within a few seconds.
    async fn process_ends(file: &Path) -> bool {
        let pid = std::fs::read_to_string(file).unwrap();
        for _ in 0..50 {
            let alive = std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            if !alive {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }

    #[tokio::test]
    async fn watchdog_stops_a_grandchild_after_owner_exit() {
        use std::os::unix::process::CommandExt;
        if let Some(dir) = std::env::var_os("CONNOR_TEST_WATCHDOG_OWNER") {
            let mut child = std::process::Command::new("/bin/sh")
                .current_dir(&dir)
                .args([
                    "-c",
                    "trap '' TERM; sleep 60 & echo $! > pid; echo ready; wait",
                ])
                .process_group(0)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut line = String::new();
            std::io::BufRead::read_line(
                &mut std::io::BufReader::new(child.stdout.take().unwrap()),
                &mut line,
            )
            .unwrap();
            assert_eq!(line, "ready\n");
            let _group = GroupKiller::track(Some(child.id()), Path::new(&dir));
            // Bypass destructors and the CLI shutdown path.
            std::process::exit(0);
        }
        let dir = temp("watchdog");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::tests::watchdog_stops_a_grandchild_after_owner_exit",
            ])
            .env("CONNOR_TEST_WATCHDOG_OWNER", dir.as_os_str())
            // Keep the nested harness banner out of the evidence runner's test line.
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(process_ends(&dir.join("pid")).await);
    }

    #[tokio::test]
    async fn output_is_cut_to_the_tail_and_the_rest_is_counted() {
        let dir = temp("tail");
        let argv = sh("head -c 5000000 /dev/zero | tr '\\0' 'x'; echo end");
        let output = ProcessHelpers::run(request(&argv, &dir, 30)).await.unwrap();
        assert!(output.stdout.len() <= 1000);
        assert!(output.stdout.ends_with(b"end\n"));
        assert!(output.dropped >= 4_990_000, "{}", output.dropped);
        assert!(output.text().starts_with("[output cut: "));
    }

    #[tokio::test]
    async fn timeout_kills_the_grandchildren() {
        let dir = temp("timeout");
        let argv = sh("sleep 60 & echo $! > pid; wait");
        let started = Instant::now();
        let result = ProcessHelpers::run(request(&argv, &dir, 1)).await;
        assert!(matches!(result, Err(ProcessError::TimedOut)));
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(process_ends(&dir.join("pid")).await);
    }

    #[tokio::test]
    async fn run_blocking_works_inside_a_runtime_and_keeps_the_time_limit() {
        let dir = temp("blocking");
        let argv = sh("echo done");
        let output = ProcessHelpers::run_blocking(request(&argv, &dir, 30)).unwrap();
        assert_eq!(output.stdout, b"done\n");

        let argv = sh("sleep 60 & echo $! > pid; wait");
        let result = ProcessHelpers::run_blocking(request(&argv, &dir, 1));
        assert!(matches!(result, Err(ProcessError::TimedOut)));
        assert!(process_ends(&dir.join("pid")).await);
    }

    #[tokio::test]
    async fn a_background_child_that_holds_the_pipe_does_not_delay_the_result() {
        let dir = temp("held");
        let argv = sh("sleep 60 & echo $! > pid; echo done");
        let started = Instant::now();
        let output = ProcessHelpers::run(request(&argv, &dir, 30)).await.unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"done\n");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(process_ends(&dir.join("pid")).await);
    }

    #[tokio::test]
    async fn a_cancelled_run_kills_the_grandchildren() {
        let dir = temp("cancel");
        let argv = sh("sleep 60 & echo $! > pid; wait");
        let run = ProcessHelpers::run(request(&argv, &dir, 30));
        let _ = tokio::time::timeout(Duration::from_millis(700), run).await;
        assert!(process_ends(&dir.join("pid")).await);
    }

    #[tokio::test]
    async fn a_child_never_sees_the_connor_token() {
        let dir = temp("secrets");
        let argv = sh("echo \"${CONNOR_TOKEN-unset} ${CONNOR_URL-unset} $KEPT\"");
        let env = [
            ("CONNOR_TOKEN".to_string(), "s3cret".to_string()),
            (
                "CONNOR_URL".to_string(),
                "http://127.0.0.1:3001/?token=s3cret".to_string(),
            ),
            ("KEPT".to_string(), "kept".to_string()),
        ];
        let mut req = request(&argv, &dir, 30);
        req.env = &env;
        let output = ProcessHelpers::run(req).await.unwrap();
        assert_eq!(output.stdout, b"unset unset kept\n");
    }

    #[tokio::test]
    async fn a_child_that_ignores_a_large_stdin_does_not_block() {
        let dir = temp("stdin");
        let argv = sh("head -c 200000 /dev/zero | tr '\\0' 'x'; sleep 60");
        let mut req = request(&argv, &dir, 1);
        req.stdin = Some(vec![b'y'; 1_000_000]);
        let started = Instant::now();
        let result = ProcessHelpers::run(req).await;
        assert!(matches!(result, Err(ProcessError::TimedOut)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
