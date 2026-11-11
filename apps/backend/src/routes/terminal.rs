//! "Copy cd" and "Open in terminal" for a thread's worktree (#667). The server never runs a
//! shell for the browser: it only names the folder, and on macOS asks the OS to open the
//! Terminal app there. The folder always comes from the saved thread, never from the
//! request, and must be a thread worktree under `.connor-state/worktrees/`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Serialize;

use super::{RouteHelpers, SharedState};
use crate::agent::{ThreadHeader, WORKTREES_DIR, WorktreeHelpers};
use crate::error::BackendError;
use crate::process::{ProcessHelpers, ProcessRequest};

/// Time `open` gets to hand the folder to the Terminal app.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// `GET` / `POST /api/agent/threads/{id}/terminal`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct WorktreeTerminal {
    /// The worktree folder, absolute.
    pub path: String,
    /// `cd '<path>'`, quoted for a POSIX shell.
    pub cd: String,
    /// This server can open a terminal app there (macOS only); else offer Copy cd only.
    pub can_open: bool,
}

impl RouteHelpers {
    /// `GET /api/agent/threads/{id}/terminal`: the thread worktree's folder and its `cd`.
    pub(super) async fn worktree_terminal(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<WorktreeTerminal>, BackendError> {
        let (root, header, _) = Self::read_thread(&state, &id)?;
        Ok(Json(Self::terminal_view(&Self::worktree_dir(
            &root, &header,
        )?)))
    }

    /// `POST /api/agent/threads/{id}/terminal`: opens the Terminal app in the thread's
    /// worktree (macOS: `open -a Terminal <path>`). Refused elsewhere.
    pub(super) async fn open_worktree_terminal(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<WorktreeTerminal>, BackendError> {
        let (root, header, _) = Self::read_thread(&state, &id)?;
        let dir = Self::worktree_dir(&root, &header)?;
        let Some(argv) = Self::terminal_argv(std::env::consts::OS, &dir) else {
            return Err(BackendError::BadRequest {
                reason: "Open in terminal works on macOS only; use Copy cd".to_string(),
            });
        };
        let request = ProcessRequest {
            argv: &argv,
            cwd: &dir,
            stdin: None,
            env: &[],
            timeout: OPEN_TIMEOUT,
            max_stream_bytes: 4096,
        };
        let out = ProcessHelpers::run(request)
            .await
            .map_err(|err| BackendError::Provider {
                reason: format!("cannot open the terminal: {err}"),
            })?;
        if !out.status.success() {
            return Err(BackendError::Provider {
                reason: format!("cannot open the terminal: {}", out.text().trim()),
            });
        }
        Ok(Json(Self::terminal_view(&dir)))
    }

    /// The thread's worktree folder, canonical. Refused for a thread in the main tree, a
    /// removed folder, or a path outside `.connor-state/worktrees/`.
    fn worktree_dir(root: &Path, header: &ThreadHeader) -> Result<PathBuf, BackendError> {
        let worktree = Self::require_worktree(header)?;
        if !WorktreeHelpers::exists(root, worktree) {
            return Err(BackendError::Conflict {
                reason: format!(
                    "the worktree folder of thread `{}` was removed; the next run restores it",
                    header.id
                ),
            });
        }
        let dir = root.join(&worktree.path);
        let dir = dir.canonicalize().map_err(|source| BackendError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        let base = root.join(WORKTREES_DIR).canonicalize().ok();
        match base {
            Some(base) if dir.starts_with(&base) && dir != base => Ok(dir),
            _ => Err(BackendError::BadRequest {
                reason: format!(
                    "thread `{}` has no worktree under {WORKTREES_DIR}",
                    header.id
                ),
            }),
        }
    }

    fn terminal_view(dir: &Path) -> WorktreeTerminal {
        let path = dir.display().to_string();
        let quoted = shlex::try_quote(&path).map_or_else(
            |_| format!("'{}'", path.replace('\'', r"'\''")),
            |q| q.into_owned(),
        );
        WorktreeTerminal {
            cd: format!("cd {quoted}"),
            can_open: Self::terminal_argv(std::env::consts::OS, dir).is_some(),
            path,
        }
    }

    /// The command that opens a terminal app at `dir` on `os`; `None` where Connor has
    /// none (the UI then offers Copy cd only). `dir` is absolute, so it is never read as
    /// an option.
    pub(super) fn terminal_argv(os: &str, dir: &Path) -> Option<Vec<String>> {
        match os {
            "macos" => Some(vec![
                "open".to_string(),
                "-a".to_string(),
                "Terminal".to_string(),
                dir.display().to_string(),
            ]),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_macos_opens_a_terminal_and_the_path_is_one_argument() {
        let dir = Path::new("/repo/.connor-state/worktrees/a b");
        assert_eq!(
            RouteHelpers::terminal_argv("macos", dir),
            Some(vec![
                "open".to_string(),
                "-a".to_string(),
                "Terminal".to_string(),
                "/repo/.connor-state/worktrees/a b".to_string(),
            ])
        );
        assert_eq!(RouteHelpers::terminal_argv("linux", dir), None);
        assert_eq!(RouteHelpers::terminal_argv("windows", dir), None);
    }

    #[test]
    fn the_cd_command_quotes_the_path() {
        let view = RouteHelpers::terminal_view(Path::new("/r/.connor-state/worktrees/it's"));
        assert_eq!(view.path, "/r/.connor-state/worktrees/it's");
        assert_eq!(view.cd, r#"cd "/r/.connor-state/worktrees/it's""#);
        let plain = RouteHelpers::terminal_view(Path::new("/r/w"));
        assert_eq!(plain.cd, "cd /r/w");
    }
}
