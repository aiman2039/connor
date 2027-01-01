//! The session data in `~/.connor/repos` (#910): the move from `.connor-state` when a
//! command that uses it starts, and `connor state list|remove`.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use connor_backend::agent::AttachmentHelpers;
use connor_backend::config::LayeredSettings;
use connor_backend::scope::{SavedRepo, UserHome, UserState};

use crate::chat::Out;

/// `connor state`: the session data of every repo of this user.
#[derive(clap::Subcommand)]
pub(crate) enum StateCommands {
    /// Each repo with session data: its name, size and checkout. A checkout that is gone is
    /// marked. Changes nothing.
    List,
    /// Delete the session data NAME (threads, images, feedback, history). This cannot be
    /// undone.
    Remove {
        /// The name `connor state list` prints.
        name: String,
        /// Also when the checkout still exists. Close Connor in it first.
        #[arg(long)]
        force: bool,
    },
}

pub(crate) struct StateCommand;

impl StateCommand {
    pub(crate) fn execute(command: &StateCommands) -> Result<ExitCode, String> {
        match command {
            StateCommands::List => {
                let repos = UserState::saved_repos();
                if repos.is_empty() {
                    Out::line("(no session data)");
                }
                for repo in &repos {
                    Out::line(&Self::row(repo));
                }
            }
            StateCommands::Remove { name, force } => {
                let removed = UserState::remove_repo(name, *force)?;
                Out::line(&format!("removed {}", Self::row(&removed)));
            }
        }
        Ok(ExitCode::SUCCESS)
    }

    fn row(repo: &SavedRepo) -> String {
        let checkout = match &repo.path {
            None => "unknown checkout".to_string(),
            Some(path) if repo.in_use() => path.display().to_string(),
            Some(path) => format!("{} (gone)", path.display()),
        };
        let size = AttachmentHelpers::human_size(repo.bytes);
        format!("{}  {size}  {checkout}", repo.name)
    }
}

pub(crate) struct SessionData;

impl SessionData {
    /// Adds the keys that `~/.connor/settings.jsonc` does not have yet, as comments; the
    /// file is made when it is missing. Prints nothing when all is well; never changes what
    /// is already in the file.
    pub(crate) fn update_settings() {
        let Some(home) = UserHome::dir() else {
            return;
        };
        if let Err(reason) = LayeredSettings::update_user_file(&home) {
            let _ = writeln!(
                std::io::stderr(),
                "warning: cannot update ~/.connor/settings.jsonc: {reason}"
            );
        }
    }

    /// Makes the user's settings file on the first start, finds the session data of the repo,
    /// and moves what an older version kept in
    /// `.connor-state`. Prints what moved and what did not; the command goes on.
    pub(crate) fn prepare(root: &Path) {
        let mut err = std::io::stderr();
        if let Some(home) = UserHome::dir() {
            let made = LayeredSettings::create_user_file(&home);
            if let Err(reason) = made.and_then(|_| LayeredSettings::update_user_file(&home)) {
                let _ = writeln!(
                    err,
                    "warning: cannot make ~/.connor/settings.jsonc: {reason}"
                );
            }
        }
        match UserState::prepare(root) {
            Ok(done) => {
                if done.moved > 0 {
                    let _ = writeln!(
                        err,
                        "moved {} session file(s) from .connor-state to {}",
                        done.moved,
                        UserState::dir(root).display()
                    );
                }
                for warning in done.warnings() {
                    let _ = writeln!(err, "warning: {warning}");
                }
            }
            Err(reason) => {
                let _ = writeln!(
                    err,
                    "warning: cannot prepare the session data of this repo: {reason}"
                );
            }
        }
    }
}
