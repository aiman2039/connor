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

use connor_backend::agent::HookHelpers;
use tokio::runtime::Runtime;
use tokio::sync::oneshot;

use super::host::TuiThreads;

/// How long the UI loop may take to end and restore the terminal.
const UI_LIMIT: Duration = Duration::from_millis(500);
/// How long the cancelled runs may take to stop and save.
const RUNS_LIMIT: Duration = Duration::from_secs(5);
/// How long the `session_end` hooks may take.
const HOOKS_LIMIT: Duration = Duration::from_secs(3);
/// How long the runtime may take to drop what is left (dropping a task kills its process).
const RUNTIME_LIMIT: Duration = Duration::from_secs(2);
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
enum Ended {
    /// The loop returned: the user quit, or the terminal failed.
    Ui(Result<(), String>),
    /// This signal arrived.
    Signal(u8),
}

pub struct Ending;

impl Ending {
    /// Runs the UI loop `ui` until it returns or a signal ends the process.
    pub fn run(
        runtime: Runtime,
        threads: &TuiThreads,
        ui: impl FnOnce(&EndFlag) -> Result<(), String> + Send + 'static,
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
        let ended = runtime.block_on(async {
            tokio::select! {
                biased;
                signal = signal => Ended::Signal(signal),
                ran = &mut ui_end => Ended::Ui(
                    ran.unwrap_or_else(|_| Err("the terminal UI panicked".to_string())),
                ),
            }
        });
        match ended {
            Ended::Ui(Ok(())) => {
                runtime.block_on(HookHelpers::end_all_sessions());
                Ok(ExitCode::SUCCESS)
            }
            Ended::Ui(Err(err)) => {
                runtime.block_on(Self::stop_runs(threads));
                runtime.shutdown_timeout(RUNTIME_LIMIT);
                Err(err)
            }
            Ended::Signal(signal) => {
                flag.set();
                threads.stop_everything();
                runtime.block_on(async {
                    // First the UI, so it starts nothing new.
                    let _ = tokio::time::timeout(UI_LIMIT, ui_end).await;
                    Self::stop_runs(threads).await;
                });
                runtime.shutdown_timeout(RUNTIME_LIMIT);
                // What a shell reports for a process a signal ended.
                Ok(ExitCode::from(128 + signal))
            }
        }
    }

    /// Cancels every run and waits until they saved, then runs the `session_end` hooks.
    async fn stop_runs(threads: &TuiThreads) {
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
        let _ = tokio::time::timeout(RUNS_LIMIT, stopped).await;
        let _ = tokio::time::timeout(HOOKS_LIMIT, HookHelpers::end_all_sessions()).await;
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
