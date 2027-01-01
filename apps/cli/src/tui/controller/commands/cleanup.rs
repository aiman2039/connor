//! `/worktree list` and `/worktree clean`: every worktree of the repo, and the removal of
//! those whose work is merged. The text and the rules are the ones of `connor worktree`.
//!
//! The scan asks git, `gh` and the disk, so it runs on a worker;
//! [`Controller::poll_cleanup`] shows the result. Nothing is removed before the user
//! confirms what the window shows, and each worktree is looked at again right before.

use std::sync::mpsc::{Receiver, TryRecvError};

use connor_backend::agent::Cleanup;
use connor_backend::scope::RepoTrust;

use super::Controller;
use crate::tui::panel::{Panel, PanelAct, PanelOption};
use crate::tui::state::Overlay;
use crate::worktree::{CleanPlan, WorktreeCommand};

const TITLE: &str = "Worktrees";
const USAGE: &str = "use `/worktree clean [--all] [--builds]`";

/// What `/worktree clean` removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CleanAsk {
    all: bool,
    builds: bool,
}

impl CleanAsk {
    fn plan(self, cleanup: &Cleanup) -> CleanPlan<'_> {
        CleanPlan {
            cleanup,
            all: self.all,
            builds: self.builds,
        }
    }
}

enum Done {
    Listed(Cleanup),
    Previewed(Cleanup, CleanAsk),
    Removed(Vec<String>),
}

#[derive(Default)]
pub struct CleanupJobs {
    running: Option<Receiver<Result<Done, String>>>,
    /// The removal goes on: its result shows also when the window was closed.
    removing: bool,
    /// What the window offers to remove.
    offered: Option<(Cleanup, CleanAsk)>,
}

impl Controller {
    pub(super) fn list_worktrees(&mut self) -> Result<(), String> {
        let root = self.root.clone();
        self.start_cleanup("Looking at the worktrees…", false, move || {
            Cleanup::scan(&root).map(Done::Listed)
        })
    }

    pub(super) fn preview_clean(&mut self, options: &[&str]) -> Result<(), String> {
        let mut ask = CleanAsk {
            all: false,
            builds: false,
        };
        for option in options {
            match *option {
                "--all" => ask.all = true,
                "--builds" => ask.builds = true,
                other => return Err(format!("unknown option `{other}`; {USAGE}")),
            }
        }
        let root = self.root.clone();
        self.start_cleanup(
            "Looking for worktrees whose work is merged…",
            false,
            move || Cleanup::scan(&root).map(|cleanup| Done::Previewed(cleanup, ask)),
        )
    }

    /// Removes what the last preview showed.
    pub(super) fn confirm_clean(&mut self) -> Result<(), String> {
        let (cleanup, ask) = self
            .cleanup
            .offered
            .take()
            .ok_or("preview it first with `/worktree clean`")?;
        self.start_cleanup("Removing…", true, move || {
            let mut lines = Vec::new();
            ask.plan(&cleanup).run(&mut |line| lines.push(line));
            Ok(Done::Removed(lines))
        })
    }

    fn start_cleanup(
        &mut self,
        what: &str,
        removing: bool,
        work: impl FnOnce() -> Result<Done, String> + Send + 'static,
    ) -> Result<(), String> {
        if self.cleanup.removing {
            return Err("worktrees are being removed; wait for the result".to_string());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.handle().spawn_blocking(move || {
            let _ = tx.send(work());
        });
        self.cleanup = CleanupJobs {
            running: Some(rx),
            removing,
            offered: None,
        };
        self.app.overlay = Some(Overlay::new(TITLE, vec![what.to_string()]));
        Ok(())
    }

    /// Shows a finished scan or removal. Called on every tick. A scan whose window the user
    /// closed shows nothing.
    pub(in crate::tui::controller) fn poll_cleanup(&mut self) {
        let Some(rx) = &self.cleanup.running else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the job stopped".to_string()),
        };
        self.cleanup.running = None;
        let removed = std::mem::take(&mut self.cleanup.removing);
        let waiting = self.overlay_is(TITLE);
        if !waiting && !removed {
            return;
        }
        let lines = |text: &str| text.trim_end().lines().map(str::to_string).collect();
        match result {
            Ok(Done::Listed(cleanup)) => {
                let text = WorktreeCommand::table(&cleanup);
                self.app.overlay = Some(Overlay::new(TITLE, lines(&text)));
            }
            Ok(Done::Previewed(cleanup, ask)) => self.offer_clean(cleanup, ask),
            Ok(Done::Removed(removed)) => {
                if waiting {
                    self.app.overlay = None;
                }
                self.app.transcript.notice(removed.join("\n"));
            }
            Err(reason) => {
                if waiting {
                    self.app.overlay = None;
                }
                self.app.transcript.notice(format!("worktrees: {reason}"));
            }
        }
    }

    fn offer_clean(&mut self, cleanup: Cleanup, ask: CleanAsk) {
        let plan = ask.plan(&cleanup);
        let count = plan.chosen().len();
        let mut lines: Vec<String> = plan.text(false).lines().map(str::to_string).collect();
        if count > 0 && !ask.builds && !RepoTrust::is_trusted(&self.root) {
            lines.push("This repo is not trusted, so its archive scripts do not run.".to_string());
        }
        self.app.overlay = Some(Overlay::new(TITLE, lines));
        if count == 0 {
            return;
        }
        let (title, yes) = if ask.builds {
            ("Delete these build folders?", "Delete them")
        } else {
            (
                "Remove these worktrees? Their branches stay.",
                "Remove them",
            )
        };
        let options = vec![
            PanelOption::new("Not now", PanelAct::Close),
            PanelOption::new(yes, PanelAct::Run("worktree clean confirm".to_string())),
        ];
        self.app.choice = Some(Panel::menu(title, Vec::new(), options).of_window());
        self.cleanup.offered = Some((cleanup, ask));
    }
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
