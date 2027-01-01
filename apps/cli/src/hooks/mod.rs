//! `connor hooks`: a git hook that runs `connor check` before a push (default) or a commit.
//!
//! The hook goes to `git rev-parse --git-path hooks`: the shared hooks folder of every
//! worktree, or `core.hooksPath` when it is set. A hook file Connor did not write (no
//! [`MARKER`] line) is never replaced or removed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use connor_backend::scope::{GitHelpers, RepoTrust};

use super::RootHelpers;
use crate::trust::TrustGate;

/// The line that marks a hook file as Connor's.
pub const MARKER: &str = "# connor-hook v1";

#[derive(Subcommand)]
pub enum HooksCommands {
    /// Install a git hook that runs `connor check` and refuses the push (or commit) on a
    /// finding. Default: pre-push. A hook that Connor did not write is left unchanged.
    Install(InstallArgs),
    /// Remove the hooks that Connor installed. Other hooks stay.
    Uninstall {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

impl HooksCommands {
    /// `--root`, whose settings the command reads.
    pub(crate) fn root(&self) -> Option<&Path> {
        match self {
            Self::Install(args) => args.root.as_deref(),
            Self::Uninstall { root } => root.as_deref(),
        }
    }
}

#[derive(clap::Args)]
pub struct InstallArgs {
    /// Run the check before each commit instead of each push.
    #[arg(long, conflicts_with = "pre_push")]
    pre_commit: bool,
    /// Run the check before each push (the default).
    #[arg(long)]
    pre_push: bool,
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long)]
    root: Option<PathBuf>,
}

/// The git hook Connor writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookKind {
    PreCommit,
    PrePush,
}

impl HookKind {
    pub const ALL: [Self; 2] = [Self::PrePush, Self::PreCommit];

    pub fn file_name(self) -> &'static str {
        match self {
            Self::PreCommit => "pre-commit",
            Self::PrePush => "pre-push",
        }
    }

    fn action(self) -> &'static str {
        match self {
            Self::PreCommit => "commit",
            Self::PrePush => "push",
        }
    }
}

/// What `install` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Installed {
    Created(PathBuf),
    /// Connor's hook was there already; it now has the current script.
    Updated(PathBuf),
}

/// What `uninstall` found for one hook name.
#[derive(Debug, PartialEq, Eq)]
pub enum Removal {
    Removed(PathBuf),
    /// A hook Connor did not write; it stays.
    Foreign(PathBuf),
}

pub struct HookFiles;

impl HookFiles {
    /// The hooks folder git uses for `root`: shared by all worktrees, or `core.hooksPath`.
    pub fn dir(root: &Path) -> Result<PathBuf, String> {
        let out = GitHelpers::output(root, ["rev-parse", "--git-path", "hooks"])
            .map_err(|err| format!("cannot run git: {err}"))?;
        if !out.status.success() {
            return Err(format!(
                "`{}` is not a git repository: {}",
                root.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        Ok(if dir.is_absolute() {
            dir
        } else {
            root.join(dir)
        })
    }

    /// Writes the hook. Refuses when a hook of that name exists without [`MARKER`].
    pub fn install(dir: &Path, kind: HookKind) -> Result<Installed, String> {
        let path = dir.join(kind.file_name());
        let existed = Self::present(&path);
        if existed && !Self::is_connors_file(&path) {
            return Err(Self::foreign_refusal(&path, kind));
        }
        std::fs::create_dir_all(dir)
            .map_err(|err| format!("cannot create `{}`: {err}", dir.display()))?;
        std::fs::write(&path, Self::script(kind))
            .map_err(|err| format!("cannot write `{}`: {err}", path.display()))?;
        Self::make_executable(&path)?;
        Ok(if existed {
            Installed::Updated(path)
        } else {
            Installed::Created(path)
        })
    }

    /// Removes each hook with [`MARKER`]; reports the others and leaves them.
    pub fn uninstall(dir: &Path) -> Result<Vec<Removal>, String> {
        let mut found = Vec::new();
        for kind in HookKind::ALL {
            let path = dir.join(kind.file_name());
            if !Self::present(&path) {
                continue;
            }
            if Self::is_connors_file(&path) {
                std::fs::remove_file(&path)
                    .map_err(|err| format!("cannot remove `{}`: {err}", path.display()))?;
                found.push(Removal::Removed(path));
            } else {
                found.push(Removal::Foreign(path));
            }
        }
        Ok(found)
    }

    /// The hook script. `connor check` exits 1 on findings and 2 when it could not run;
    /// both refuse. Stdin is closed: git sends the pushed refs there.
    pub fn script(kind: HookKind) -> String {
        let action = kind.action();
        format!(
            r#"#!/bin/sh
{MARKER}
# Written by `connor hooks install`; `connor hooks uninstall` removes it.
# Runs `connor check` before each {action}. CONNOR_SKIP_HOOK=1 skips it.
# CONNOR_BIN names the connor binary (default: `connor` on PATH).
if [ "${{CONNOR_SKIP_HOOK:-}}" = "1" ]; then
  echo "connor hook: CONNOR_SKIP_HOOK=1, connor check skipped" >&2
  exit 0
fi
connor="${{CONNOR_BIN:-connor}}"
if ! command -v "$connor" >/dev/null 2>&1; then
  echo "connor hook: \`$connor\` not found; install connor or set CONNOR_BIN. The {action} is refused (CONNOR_SKIP_HOOK=1 skips the hook)." >&2
  exit 1
fi
"$connor" check </dev/null
status=$?
case "$status" in
  0) exit 0 ;;
  1) echo "connor hook: connor check found problems. The {action} is refused (CONNOR_SKIP_HOOK=1 skips the hook)." >&2 ;;
  *) echo "connor hook: connor check could not run (exit $status). The {action} is refused (CONNOR_SKIP_HOOK=1 skips the hook)." >&2 ;;
esac
exit 1
"#
        )
    }

    /// A file or a symlink (also a broken one) is at `path`.
    fn present(path: &Path) -> bool {
        path.symlink_metadata().is_ok()
    }

    /// A plain file with the [`MARKER`] line. A symlink is never Connor's.
    fn is_connors_file(path: &Path) -> bool {
        path.symlink_metadata().is_ok_and(|meta| meta.is_file())
            && std::fs::read_to_string(path)
                .is_ok_and(|text| text.lines().any(|line| line.trim() == MARKER))
    }

    fn foreign_refusal(path: &Path, kind: HookKind) -> String {
        format!(
            "`{}` exists and Connor did not write it, so it is left unchanged. To run the check from it, add this line to it:\n    connor check </dev/null || exit 1\nor run `connor hooks install --{}` for the other hook.",
            path.display(),
            match kind {
                HookKind::PrePush => HookKind::PreCommit.file_name(),
                HookKind::PreCommit => HookKind::PrePush.file_name(),
            }
        )
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|err| format!("cannot make `{}` executable: {err}", path.display()))
    }

    #[cfg(not(unix))]
    fn make_executable(_path: &Path) -> Result<(), String> {
        Ok(())
    }
}

pub struct HooksCommand;

impl HooksCommand {
    pub fn execute(command: &HooksCommands) -> Result<ExitCode, String> {
        match command {
            HooksCommands::Install(args) => Self::install(args),
            HooksCommands::Uninstall { root } => Self::uninstall(root.as_deref()),
        }
    }

    fn install(args: &InstallArgs) -> Result<ExitCode, String> {
        let kind = if args.pre_commit {
            HookKind::PreCommit
        } else {
            HookKind::PrePush
        };
        let dir = Self::hooks_dir(args.root.as_deref())?;
        let (verb, path) = match HookFiles::install(&dir, kind)? {
            Installed::Created(path) => ("installed", path),
            Installed::Updated(path) => ("updated", path),
        };
        let _ = writeln!(
            std::io::stdout(),
            "{verb} `{}`: `connor check` runs before each {}; CONNOR_SKIP_HOOK=1 skips it",
            path.display(),
            kind.action()
        );
        Ok(ExitCode::SUCCESS)
    }

    fn uninstall(root: Option<&Path>) -> Result<ExitCode, String> {
        let dir = Self::hooks_dir(root)?;
        let found = HookFiles::uninstall(&dir)?;
        let mut out = std::io::stdout();
        if !found.iter().any(|r| matches!(r, Removal::Removed(_))) {
            let _ = writeln!(out, "no Connor hook in `{}`", dir.display());
        }
        for removal in found {
            let _ = match removal {
                Removal::Removed(path) => writeln!(out, "removed `{}`", path.display()),
                Removal::Foreign(path) => {
                    writeln!(out, "left `{}`: Connor did not write it", path.display())
                }
            };
        }
        Ok(ExitCode::SUCCESS)
    }

    /// The hook runs `connor check`, which runs repo code, so the repo must be trusted.
    /// In an untrusted repo, Connor's git calls also hide `core.hooksPath`.
    fn hooks_dir(root: Option<&Path>) -> Result<PathBuf, String> {
        let root = RootHelpers::resolve(root)?;
        TrustGate::ensure(&root)?;
        if !RepoTrust::is_trusted(&root) {
            return Err(format!(
                "the hook runs `connor check`, which needs a trusted repo: {}",
                RepoTrust::refusal(&root)
            ));
        }
        HookFiles::dir(&root)
    }
}

#[cfg(test)]
mod tests;
