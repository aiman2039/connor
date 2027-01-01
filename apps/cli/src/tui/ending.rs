//! Ends `connor tui` on SIGHUP (the terminal closed) and SIGTERM the way a quit does,
//! within a time limit (#905): the runs are cancelled and saved, the `session_end` hooks
//! run, and the CLI adapters and other child processes stop.
//!
//! The UI loop runs on a thread of its own and this side never waits for it without a
//! limit: once the terminal is gone, crossterm's `event::poll` does not return.

use std::future::Future;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use connor_backend::agent::{HookHelpers, McpTools};
use tokio::runtime::Runtime;
use tokio::sync::oneshot;

use super::controller::UiEnd;
use super::host::TuiThreads;
use super::system::recovery::Unsaved;

/// How long the UI loop may take to end and restore the terminal.
const UI_LIMIT: Duration = Duration::from_millis(500);
/// How long the cancelled runs may take to stop and save.
const RUNS_LIMIT: Duration = Duration::from_secs(5);
/// The same after a quit that already waited for them, or that the user repeated.
const FORCED_LIMIT: Duration = Duration::from_secs(1);
/// How long the `session_end` hooks may take.
const HOOKS_LIMIT: Duration = Duration::from_secs(3);
/// How long the runtime may take to drop what is left (dropping a task kills its process).
const RUNTIME_LIMIT: Duration = Duration::from_secs(2);
/// How long to wait for the signal after the terminal failed: a closed terminal can end the
/// UI loop with an error just before its SIGHUP arrives.
const SIGNAL_LIMIT: Duration = Duration::from_millis(500);
/// How often the runs are looked at.
const TICK: Duration = Duration::from_millis(50);
/// The main thread's usual stack size; a spawned thread gets less.
const UI_STACK: usize = 8 * 1024 * 1024;

/// Tells the UI loop to end now: the runs are taken care of here.
#[derive(Clone, Default)]
pub struct EndFlag(Arc<AtomicBool>);

impl EndFlag {
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// How the UI ended.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// The loop returned: the user quit, or the terminal failed.
    Ui(Result<UiEnd, String>),
    /// This signal arrived.
    Signal(u8),
}

/// What is left to save when the UI is gone.
pub struct EndHeld {
    pub threads: Arc<TuiThreads>,
    pub unsaved: Unsaved,
}

pub struct Ending;

impl Ending {
    /// Runs the UI loop `ui` until it returns or a signal ends the process.
    pub fn run(
        runtime: Runtime,
        held: &EndHeld,
        ui: impl FnOnce(&EndFlag) -> Result<UiEnd, String> + Send + 'static,
    ) -> Result<ExitCode, String> {
        let signal = {
            let _context = runtime.enter();
            Self::signal().map_err(|err| format!("cannot listen for signals: {err}"))?
        };
        let flag = EndFlag::default();
        let (tx, mut ui_end) = oneshot::channel();
        let ui_flag = flag.clone();
        std::thread::Builder::new()
            .name("tui".to_string())
            .stack_size(UI_STACK)
            .spawn(move || {
                let _ = tx.send(ui(&ui_flag));
            })
            .map_err(|err| format!("cannot start the terminal UI: {err}"))?;
        let ended = runtime.block_on(Self::first(signal, &mut ui_end));
        let threads = &*held.threads;
        match ended {
            Ended::Ui(Ok(UiEnd::Idle)) => {
                Self::keep_unsaved(&held.unsaved);
                Self::finish_idle(runtime, RUNTIME_LIMIT);
                Ok(ExitCode::SUCCESS)
            }
            Ended::Ui(Ok(UiEnd::Forced)) => {
                Self::keep_unsaved(&held.unsaved);
                runtime.block_on(Self::stop_runs(threads, FORCED_LIMIT));
                runtime.shutdown_timeout(RUNTIME_LIMIT);
                Ok(ExitCode::SUCCESS)
            }
            Ended::Ui(Err(err)) => {
                Self::keep_unsaved(&held.unsaved);
                runtime.block_on(Self::stop_runs(threads, RUNS_LIMIT));
                runtime.shutdown_timeout(RUNTIME_LIMIT);
                Err(err)
            }
            Ended::Signal(signal) => {
                flag.set();
                threads.stop_everything();
                runtime.block_on(async {
                    // First the UI, so it starts nothing new.
                    if !ui_end.is_terminated() {
                        let _ = tokio::time::timeout(UI_LIMIT, ui_end).await;
                    }
                    Self::keep_unsaved(&held.unsaved);
                    Self::stop_runs(threads, RUNS_LIMIT).await;
                });
                runtime.shutdown_timeout(RUNTIME_LIMIT);
                // What a shell reports for a process a signal ended.
                Ok(ExitCode::from(128 + signal))
            }
        }
    }

    /// The first of the signal and the UI's end. A terminal that failed gives the signal
    /// a moment to arrive.
    async fn first(
        signal: impl Future<Output = u8>,
        ui_end: &mut oneshot::Receiver<Result<UiEnd, String>>,
    ) -> Ended {
        tokio::pin!(signal);
        let ran = tokio::select! {
            biased;
            signal = &mut signal => return Ended::Signal(signal),
            ran = ui_end => ran,
        };
        let ran = ran.unwrap_or_else(|_| Err("the terminal UI panicked".to_string()));
        if ran.is_err()
            && let Ok(signal) = tokio::time::timeout(SIGNAL_LIMIT, signal).await
        {
            return Ended::Signal(signal);
        }
        Ended::Ui(ran)
    }

    /// Writes the editor's unsaved text to the session data and says where it is.
    fn keep_unsaved(unsaved: &Unsaved) {
        use std::io::Write as _;
        let line = match unsaved.keep() {
            None => return,
            Some(Ok(kept)) => kept.notice(),
            Some(Err(reason)) => reason,
        };
        // The terminal may be gone.
        let _ = writeln!(std::io::stderr(), "{line}");
    }

    fn finish_idle(runtime: Runtime, limit: Duration) {
        runtime.block_on(async {
            let _ = tokio::time::timeout(HOOKS_LIMIT, HookHelpers::end_all_sessions()).await;
            McpTools::stop_all().await;
        });
        // Indexing can still be running on the blocking pool after the UI closes.
        runtime.shutdown_timeout(limit);
    }

    /// Cancels every run and waits for `limit` until they saved, then runs the
    /// `session_end` hooks.
    async fn stop_runs(threads: &TuiThreads, limit: Duration) {
        let stopped = async {
            loop {
                // Again on each look: a run may have started after the last one.
                threads.stop_everything();
                if threads.idle() {
                    break;
                }
                tokio::time::sleep(TICK).await;
            }
        };
        let _ = tokio::time::timeout(limit, stopped).await;
        let _ = tokio::time::timeout(HOOKS_LIMIT, HookHelpers::end_all_sessions()).await;
        McpTools::stop_all().await;
    }

    /// The number of the first SIGHUP or SIGTERM. Listens from this call on.
    #[cfg(unix)]
    fn signal() -> std::io::Result<impl Future<Output = u8>> {
        use tokio::signal::unix::{SignalKind, signal};
        let mut hangup = signal(SignalKind::hangup())?;
        let mut terminate = signal(SignalKind::terminate())?;
        Ok(async move {
            tokio::select! {
                _ = hangup.recv() => 1,
                _ = terminate.recv() => 15,
            }
        })
    }

    /// Other systems have no such signals.
    #[cfg(not(unix))]
    #[allow(
        clippy::unnecessary_wraps,
        reason = "the same signature as on Unix, where listening can fail"
    )]
    fn signal() -> std::io::Result<impl Future<Output = u8>> {
        Ok(std::future::pending())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_exit_does_not_wait_for_blocking_index_work() -> Result<(), Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (started, ready) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        runtime.spawn_blocking(move || {
            let _ = started.send(());
            let _ = wait.recv_timeout(Duration::from_secs(5));
        });
        ready.recv_timeout(Duration::from_secs(5))?;
        Ending::finish_idle(runtime, Duration::from_millis(20));
        // The worker must still be waiting. An unbounded shutdown loses the receiver.
        release.send(())?;
        Ok(())
    }

    async fn first(ran: Result<UiEnd, String>, signal: impl Future<Output = u8>) -> Ended {
        let (tx, mut ui_end) = oneshot::channel();
        assert!(tx.send(ran).is_ok());
        Ending::first(signal, &mut ui_end).await
    }

    #[tokio::test]
    async fn a_terminal_error_just_before_its_signal_ends_as_the_signal() {
        let signal = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            1
        };
        let ended = first(Err("terminal: gone".to_string()), signal).await;
        assert_eq!(ended, Ended::Signal(1));
    }

    #[tokio::test]
    async fn a_terminal_error_without_a_signal_stays_an_error() {
        let error = || Err("terminal: gone".to_string());
        let ended = first(error(), std::future::pending()).await;
        assert_eq!(ended, Ended::Ui(error()));
    }
}
