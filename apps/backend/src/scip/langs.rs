//! Python (`scip-python`) and Go (`scip-go`) indexes (#651).
//!
//! A Python project is an outermost folder with `pyproject.toml`, `setup.py`, `setup.cfg`
//! or `requirements.txt`; a Go module is a folder with `go.mod`. Loose `.py` or `.go`
//! files outside them are not indexed, so a repo with a helper script never needs an
//! indexer it did not ask for.
//!
//! Neither indexer builds or runs the project's code (#619):
//! - `scip-python` (pyright) only parses. Without `--environment` it runs `pip` with the
//!   `python` on `PATH` to list installed packages, which starts that interpreter and any
//!   `.pth` file of its site-packages; Connor passes an empty environment file instead,
//!   so no Python process starts.
//! - `scip-go` loads packages with `go list`. `GOTOOLCHAIN=local` stops a `toolchain`
//!   line in `go.mod` from downloading and running another Go; `CGO_ENABLED=0` keeps cgo
//!   and the C compiler out (no `#cgo` flags of the repo run). `go list` may still fetch
//!   missing modules through the user's `GOPROXY`; it never runs their code.
//!
//! Lookup is `PATH` only (plus `~/go/bin` for `go install`), never a repo folder.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::MissingFix;
use super::cache::{IndexError, IndexerKind};
use crate::scope::ScopeHelpers;

/// Files that make a folder a Python project.
pub(super) const PYTHON_MANIFESTS: &[&str] = &[
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
];
/// The npm package of the Python indexer.
pub(super) const SCIP_PYTHON_PACKAGE: &str = "@sourcegraph/scip-python";
/// The Go module of the Go indexer's program.
pub(super) const SCIP_GO_MODULE: &str = "github.com/sourcegraph/scip-go/cmd/scip-go";
/// Part of the Python and Go index keys: a change in how Connor runs them rebuilds.
pub(super) const KEY_TAG: &str = "langs-v1";
/// Environment for `scip-go`: no other toolchain, no cgo.
pub(super) const GO_ENV: [(&str, &str); 2] = [("GOTOOLCHAIN", "local"), ("CGO_ENABLED", "0")];

/// Environment variables of one indexer run.
pub(super) type Env = Vec<(String, String)>;

static NEXT: AtomicU64 = AtomicU64::new(0);

pub(super) struct LangIndexers;

impl LangIndexers {
    /// Python projects: outermost folders with a [`PYTHON_MANIFESTS`] file. Go modules:
    /// every folder with a `go.mod` (a nested module is its own index). Repo-relative,
    /// `.` for the root.
    pub(super) fn projects(workspace_root: &Path) -> (Vec<String>, Vec<String>) {
        let mut python: Vec<String> = Vec::new();
        let mut go = Vec::new();
        for folder in ScopeHelpers::walk_folders(workspace_root).unwrap_or_default() {
            let dir = workspace_root.join(&folder);
            let nested = python
                .iter()
                .any(|p| p == "." || folder.starts_with(&format!("{p}/")));
            if !nested && PYTHON_MANIFESTS.iter().any(|m| dir.join(m).is_file()) {
                python.push(folder.clone());
            }
            if dir.join("go.mod").is_file() {
                go.push(folder);
            }
        }
        (python, go)
    }

    /// The indexer program for `kind` (Python or Go), or why it cannot run.
    pub(super) fn program(kind: &IndexerKind) -> Result<PathBuf, IndexError> {
        match kind {
            IndexerKind::Python { project } => {
                which::which("scip-python").map_err(|_| Self::missing(kind, project))
            }
            IndexerKind::Go { module } => {
                let bin = which::which("scip-go")
                    .ok()
                    .or_else(Self::go_bin)
                    .ok_or_else(|| Self::missing(kind, module))?;
                if which::which("go").is_err() {
                    return Err(IndexError::missing(
                        format!("go not found for {module} (scip-go needs it)"),
                        MissingFix {
                            install: vec!["install Go from https://go.dev/dl/".to_string()],
                            ..MissingFix::default()
                        },
                    ));
                }
                Ok(bin)
            }
            IndexerKind::Rust | IndexerKind::Ts { .. } => {
                Err(IndexError::failed("not a Python or Go index".to_string()))
            }
        }
    }

    /// `~/go/bin/scip-go`: where `go install` puts it when `GOBIN` is unset.
    fn go_bin() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join("go/bin/scip-go")).filter(|bin| bin.is_file())
    }

    /// The indexer of `kind` is not installed.
    pub(super) fn missing(kind: &IndexerKind, project: &str) -> IndexError {
        let (program, install) = match kind {
            IndexerKind::Go { .. } => ("scip-go", format!("go install {SCIP_GO_MODULE}@latest")),
            _ => (
                "scip-python",
                format!("npm install -g {SCIP_PYTHON_PACKAGE}"),
            ),
        };
        IndexError::missing(
            format!("{program} not found for {project}"),
            MissingFix {
                install: vec![install],
                ..MissingFix::default()
            },
        )
    }

    /// Program and arguments (without `--output`) and environment of one run, in the
    /// project folder. `environment` is the empty package list for `scip-python`.
    pub(super) fn command(
        kind: &IndexerKind,
        bin: String,
        project_name: &str,
        environment: Option<&Path>,
    ) -> Result<(Vec<String>, Env), String> {
        match kind {
            IndexerKind::Python { .. } => {
                let environment = environment
                    .ok_or("scip-python needs an environment file")?
                    .to_str()
                    .ok_or("environment path is not UTF-8")?
                    .to_string();
                let argv = vec![
                    bin,
                    "index".to_string(),
                    ".".to_string(),
                    "--project-name".to_string(),
                    project_name.to_string(),
                    "--environment".to_string(),
                    environment,
                ];
                Ok((argv, Vec::new()))
            }
            _ => Ok((
                vec![bin],
                GO_ENV
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            )),
        }
    }
}

/// An empty `scip-python` environment (`[]`) in a new file under the temp folder, never
/// in the repo. Removed on drop.
pub(super) struct EnvironmentFile {
    path: PathBuf,
}

impl EnvironmentFile {
    pub(super) fn create() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!(
            "connor-scip-python-env-{}-{}.json",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        // `create_new`: never write through a file or link someone else put there.
        let mut file = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|err| format!("cannot create {}: {err}", path.display()))?;
        std::io::Write::write_all(&mut file, b"[]\n")
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
        Ok(Self { path })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for EnvironmentFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::TestRepo;

    fn repo(files: &[&str]) -> TestRepo {
        let dir = TestRepo::new("scip-langs");
        for path in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        dir
    }

    #[test]
    fn python_projects_are_outermost_and_go_modules_are_each_go_mod() {
        let dir = repo(&[
            "scripts/board.py",
            "svc/pyproject.toml",
            "svc/pkg/setup.py",
            "svc/pkg/a.py",
            "ml/requirements.txt",
            "go.mod",
            "tools/go.mod",
            "tools/main.go",
            "loose/x.go",
        ]);
        let (python, go) = LangIndexers::projects(&dir);
        assert_eq!(python, ["ml", "svc"], "a loose script is no project");
        assert_eq!(go, [".", "tools"]);
    }

    #[test]
    fn a_missing_indexer_names_its_install_command() {
        let python = IndexerKind::Python {
            project: "svc".to_string(),
        };
        let err = LangIndexers::missing(&python, "svc");
        assert_eq!(err.reason, "scip-python not found for svc");
        let fix = err.missing.unwrap();
        assert_eq!(fix.install, ["npm install -g @sourcegraph/scip-python"]);
        assert!(!fix.fetchable && !fix.skipped);
        let go = IndexerKind::Go {
            module: ".".to_string(),
        };
        let fix = LangIndexers::missing(&go, ".").missing.unwrap();
        assert_eq!(
            fix.install,
            ["go install github.com/sourcegraph/scip-go/cmd/scip-go@latest"]
        );
    }

    #[test]
    fn commands_never_start_project_code() {
        let env = EnvironmentFile::create().unwrap();
        assert_eq!(std::fs::read_to_string(env.path()).unwrap(), "[]\n");
        let python = IndexerKind::Python {
            project: ".".to_string(),
        };
        let (argv, vars) =
            LangIndexers::command(&python, "scip-python".into(), "repo", Some(env.path())).unwrap();
        assert_eq!(
            argv[..5],
            ["scip-python", "index", ".", "--project-name", "repo"]
        );
        assert_eq!(argv[5], "--environment", "no pip run");
        assert!(vars.is_empty());
        let go = IndexerKind::Go {
            module: ".".to_string(),
        };
        let (argv, vars) = LangIndexers::command(&go, "scip-go".into(), "m", None).unwrap();
        assert_eq!(argv, ["scip-go"]);
        assert!(vars.contains(&("GOTOOLCHAIN".to_string(), "local".to_string())));
        assert!(vars.contains(&("CGO_ENABLED".to_string(), "0".to_string())));
        let path = env.path().to_path_buf();
        drop(env);
        assert!(!path.exists(), "removed on drop");
    }
}
