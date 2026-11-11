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
//!   `.pth` file of its site-packages; Connor writes the environment file itself instead,
//!   from the `*.dist-info` folders (`METADATA`, `RECORD`) of the virtual environments in
//!   the project folder, read as text, so no Python process starts.
//! - `scip-go` loads packages with `go list`. `GOTOOLCHAIN=local` stops a `toolchain`
//!   line in `go.mod` from downloading and running another Go; `CGO_ENABLED=0` keeps cgo
//!   and the C compiler out (no `#cgo` flags of the repo run). `go list` may still fetch
//!   missing modules through the user's `GOPROXY`; it never runs their code.
//!
//! Lookup is `PATH` only (plus `~/go/bin` for `go install`), never a repo folder.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::MissingFix;
use super::bun::SCIP_PYTHON_BUN;
use super::cache::{IndexError, IndexerKind};
use super::tools::{Bundled, IndexLanguage, IndexSkip, PinnedFetch, ScipTools};
use crate::scope::{RepoTrust, ScopeHelpers};
use crate::tools::{ArchiveKind, PinnedTool, ToolAsset};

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
pub(super) const KEY_TAG: &str = "langs-v2";
/// The module scip-go names the Go standard library with.
const GO_STDLIB_MODULE: &str = "github.com/golang/go/src";
/// The pinned upstream `scip-go` (`scripts/tool-pins.sh` updates it). Upstream builds
/// no Intel macOS binary: there `go install` stays the fix. It still needs `go`.
pub const SCIP_GO: PinnedTool = PinnedTool {
    name: "scip-go",
    version: "0.2.9",
    assets: &[
        ToolAsset {
            target: "macos-aarch64",
            url: "https://github.com/sourcegraph/scip-go/releases/download/v0.2.9/scip-go-darwin-arm64.tar.gz",
            sha256: "3d8a0c14d0617debcf0c38debe4532d201c89c38a85eaac641da2200bb36d68f",
            kind: ArchiveKind::TarGz,
            bin: "scip-go",
        },
        ToolAsset {
            target: "linux-x86_64",
            url: "https://github.com/sourcegraph/scip-go/releases/download/v0.2.9/scip-go-linux-amd64.tar.gz",
            sha256: "4ec4e45ecdbe6f43055ed555254e049f46f28389ade438db3d59679651fa1292",
            kind: ArchiveKind::TarGz,
            bin: "scip-go",
        },
        ToolAsset {
            target: "linux-aarch64",
            url: "https://github.com/sourcegraph/scip-go/releases/download/v0.2.9/scip-go-linux-arm64.tar.gz",
            sha256: "81a196420b1ee64a8820a59287f4bb9cab1849bc3d4e13c97a3130f75d8540fd",
            kind: ArchiveKind::TarGz,
            bin: "scip-go",
        },
    ],
};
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

    /// The indexer program for `kind` (Python or Go), or why it cannot run. Fetches the
    /// pinned `scip-python` when the policy says so.
    pub(super) fn program(kind: &IndexerKind) -> Result<PathBuf, IndexError> {
        Self::find(kind, true)
    }

    /// [`Self::program`] without fetching (`connor doctor`).
    pub(super) fn lookup(kind: &IndexerKind) -> Result<PathBuf, IndexError> {
        Self::find(kind, false)
    }

    fn find(kind: &IndexerKind, may_fetch: bool) -> Result<PathBuf, IndexError> {
        match kind {
            IndexerKind::Python { project } => Self::python_program()
                .or_else(|| {
                    may_fetch
                        .then(|| ScipTools::global()?.pinned(&SCIP_PYTHON_BUN))
                        .flatten()
                })
                .ok_or_else(|| Self::missing(kind, project)),
            IndexerKind::Go { module } => {
                let bin = Self::go_program()
                    .or_else(|| {
                        // Fetching is pointless without `go`, which scip-go runs.
                        (may_fetch && which::which("go").is_ok())
                            .then(|| ScipTools::global()?.pinned(&SCIP_GO))
                            .flatten()
                    })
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

    /// The index key tag of `kind`: [`KEY_TAG`], and for Python the installed packages
    /// (their `*.dist-info` folder names carry name and version), so an install rebuilds.
    pub(super) fn key_tag(workspace_root: &Path, kind: &IndexerKind) -> String {
        match kind {
            IndexerKind::Python { project } => {
                let installed: Vec<String> =
                    PythonEnvironment::dist_infos(&workspace_root.join(project))
                        .iter()
                        .filter_map(|d| Some(d.file_name()?.to_string_lossy().into_owned()))
                        .collect();
                format!("{KEY_TAG}\n{}", installed.join(","))
            }
            _ => KEY_TAG.to_string(),
        }
    }

    /// The package an index names its own code with (`manager` as in SCIP symbols): the
    /// `--project-name` of `scip-python`, the `module` of `go.mod` for `scip-go`.
    pub(super) fn own_package(
        workspace_root: &Path,
        prefix: &str,
        manager: &str,
    ) -> Option<String> {
        let dir = workspace_root.join(prefix);
        match manager {
            "python" if PYTHON_MANIFESTS.iter().any(|m| dir.join(m).is_file()) => {
                Some(Self::project_name(&dir))
            }
            "gomod" => {
                let text = std::fs::read_to_string(dir.join("go.mod")).ok()?;
                text.lines().find_map(|line| {
                    let module = line.trim().strip_prefix("module")?;
                    module.starts_with(char::is_whitespace).then(|| {
                        module
                            .split("//")
                            .next()
                            .unwrap_or("")
                            .trim()
                            .trim_matches('"')
                            .to_string()
                    })
                })
            }
            _ => None,
        }
    }

    /// The `--project-name` of a Python project: its folder name.
    pub(super) fn project_name(project_dir: &Path) -> String {
        project_dir
            .canonicalize()
            .ok()
            .and_then(|dir| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "root".to_string())
    }

    /// The package of a `scip-go` external symbol: its module, or for the standard
    /// library the package path (`net/http`), taken from the symbol's first descriptor.
    pub(super) fn go_package(module: &str, symbol: &str) -> String {
        if module != GO_STDLIB_MODULE {
            return module.to_string();
        }
        let descriptors = symbol.splitn(5, ' ').nth(4).unwrap_or("");
        let path = match descriptors.strip_prefix('`') {
            Some(rest) => rest.split('`').next(),
            None => descriptors.split(['/', '#', '.', '(']).next(),
        };
        path.filter(|p| !p.is_empty()).unwrap_or("std").to_string()
    }

    /// `scip-python` on `PATH`, else the fetched copy. Lookup only: nothing is fetched.
    fn python_program() -> Option<PathBuf> {
        Bundled::program(&SCIP_PYTHON_BUN)
            .or_else(|| which::which("scip-python").ok())
            .or_else(|| {
                let tools = ScipTools::global()?;
                PinnedFetch::installed(&SCIP_PYTHON_BUN, &tools.store())
            })
    }

    /// The Python projects of the trusted repo `workspace_root` that would not be
    /// indexed because `scip-python` is neither on `PATH` nor fetched: the terminal
    /// offer asks then.
    pub(super) fn python_projects_needing_fetch(workspace_root: &Path) -> Vec<String> {
        if !RepoTrust::is_trusted(workspace_root)
            || IndexSkip::skips_language(IndexLanguage::Python)
            || !SCIP_PYTHON_BUN.available()
            || Self::python_program().is_some()
        {
            return Vec::new();
        }
        Self::projects(workspace_root).0
    }

    /// `scip-go` on `PATH`, in `~/go/bin`, else the fetched copy. Lookup only.
    fn go_program() -> Option<PathBuf> {
        Bundled::program(&SCIP_GO)
            .or_else(|| which::which("scip-go").ok())
            .or_else(Self::go_bin)
            .or_else(|| {
                let tools = ScipTools::global()?;
                PinnedFetch::installed(&SCIP_GO, &tools.store())
            })
    }

    /// The Go modules of the trusted repo `workspace_root` that would not be indexed
    /// because `scip-go` is missing while `go` is there: the terminal offer asks then.
    pub(super) fn go_modules_needing_fetch(workspace_root: &Path) -> Vec<String> {
        if !RepoTrust::is_trusted(workspace_root)
            || IndexSkip::skips_language(IndexLanguage::Go)
            || !SCIP_GO.available()
            || which::which("go").is_err()
            || Self::go_program().is_some()
        {
            return Vec::new();
        }
        Self::projects(workspace_root).1
    }

    /// `~/go/bin/scip-go`: where `go install` puts it when `GOBIN` is unset.
    fn go_bin() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join("go/bin/scip-go")).filter(|bin| bin.is_file())
    }

    /// The indexer of `kind` is not installed.
    pub(super) fn missing(kind: &IndexerKind, project: &str) -> IndexError {
        let (program, install, fetchable) = match kind {
            IndexerKind::Go { .. } => (
                "scip-go",
                format!("go install {SCIP_GO_MODULE}@latest"),
                SCIP_GO.available(),
            ),
            _ => (
                "scip-python",
                format!("npm install -g {SCIP_PYTHON_PACKAGE}"),
                SCIP_PYTHON_BUN.available(),
            ),
        };
        IndexError::missing(
            format!("{program} not found for {project}"),
            MissingFix {
                install: vec![install],
                fetchable,
                ..MissingFix::default()
            },
        )
    }

    /// Program and arguments (without `--output`) and environment of one run, in the
    /// project folder. `environment` is the package list for `scip-python`.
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

/// The packages installed in a Python project's virtual environments, read from files.
pub(super) struct PythonEnvironment;

impl PythonEnvironment {
    /// `site-packages` of each virtual environment directly in the project folder (a
    /// folder with `pyvenv.cfg`, such as `.venv`): `lib/python3.*/site-packages` or
    /// `Lib/site-packages`.
    fn site_packages(project_dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for venv in Self::children(project_dir) {
            if !venv.join("pyvenv.cfg").is_file() {
                continue;
            }
            for lib in Self::children(&venv.join("lib")) {
                let python = lib
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("python"));
                if python && lib.join("site-packages").is_dir() {
                    out.push(lib.join("site-packages"));
                }
            }
            if venv.join("Lib/site-packages").is_dir() {
                out.push(venv.join("Lib/site-packages"));
            }
        }
        out
    }

    fn children(dir: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        out.sort();
        out
    }

    /// Every `*.dist-info` folder of the project's virtual environments, sorted.
    pub(super) fn dist_infos(project_dir: &Path) -> Vec<PathBuf> {
        Self::site_packages(project_dir)
            .iter()
            .flat_map(|site| Self::children(site))
            .filter(|dir| dir.extension().is_some_and(|e| e == "dist-info"))
            .collect()
    }

    /// The `scip-python` environment: `[{"name", "version", "files"}]`, one entry per
    /// installed distribution, `files` its `.py`/`.pyi` files relative to `site-packages`
    /// (from `RECORD`). A distribution without a `Name` in `METADATA` is left out.
    pub(super) fn packages(project_dir: &Path) -> serde_json::Value {
        let mut out = Vec::new();
        for dist in Self::dist_infos(project_dir) {
            let metadata = std::fs::read_to_string(dist.join("METADATA")).unwrap_or_default();
            let field = |key: &str| {
                metadata
                    .lines()
                    .take_while(|line| !line.is_empty())
                    .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
                    .map(|v| v.trim().to_string())
            };
            let Some(name) = field("Name") else {
                continue;
            };
            let record = std::fs::read_to_string(dist.join("RECORD")).unwrap_or_default();
            let files: Vec<String> = record
                .lines()
                .filter_map(Self::record_path)
                .filter(|path| {
                    (path.ends_with(".py") || path.ends_with(".pyi"))
                        && !path.starts_with("../")
                        && !path.starts_with('/')
                })
                .collect();
            out.push(serde_json::json!({
                "name": name,
                "version": field("Version").unwrap_or_default(),
                "files": files,
            }));
        }
        serde_json::Value::Array(out)
    }

    /// The path of one `RECORD` line (`path,hash,size`; the path may be quoted).
    fn record_path(line: &str) -> Option<String> {
        let path = match line.strip_prefix('"') {
            Some(rest) => rest.split('"').next()?,
            None => line.split(',').next()?,
        };
        (!path.is_empty()).then(|| path.to_string())
    }
}

/// A `scip-python` environment in a new file under the temp folder, never in the repo.
/// Removed on drop.
pub(super) struct EnvironmentFile {
    path: PathBuf,
}

impl EnvironmentFile {
    /// The environment of the project in `project_dir` ([`PythonEnvironment::packages`]).
    pub(super) fn create(project_dir: &Path) -> Result<Self, String> {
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
        let mut body = PythonEnvironment::packages(project_dir).to_string();
        body.push('\n');
        std::io::Write::write_all(&mut file, body.as_bytes())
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
    fn the_python_environment_is_read_from_dist_info_files() {
        let dir = repo(&[
            ".venv/pyvenv.cfg",
            "scripts/not-a-venv/lib/python3.12/site-packages/x-1.dist-info/METADATA",
        ]);
        let site = dir.join(".venv/lib/python3.12/site-packages");
        let dist = site.join("requests-2.31.0.dist-info");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(
            dist.join("METADATA"),
            "Metadata-Version: 2.1\nName: requests\nVersion: 2.31.0\n\nName: not a header\n",
        )
        .unwrap();
        std::fs::write(
            dist.join("RECORD"),
            "requests/__init__.py,sha256=x,1\n\"requests/a,b.py\",,\nrequests-2.31.0.dist-info/METADATA,,\n../../../bin/x.py,,\n",
        )
        .unwrap();
        std::fs::create_dir_all(site.join("broken-1.dist-info")).unwrap();
        assert_eq!(
            PythonEnvironment::packages(&dir),
            serde_json::json!([{
                "name": "requests",
                "version": "2.31.0",
                "files": ["requests/__init__.py", "requests/a,b.py"],
            }]),
            "only the venv's packages, never a path outside site-packages"
        );
        let python = IndexerKind::Python {
            project: ".".to_string(),
        };
        let tag = LangIndexers::key_tag(&dir, &python);
        assert_eq!(
            tag,
            format!("{KEY_TAG}\nbroken-1.dist-info,requests-2.31.0.dist-info")
        );
        let env = EnvironmentFile::create(&dir).unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(env.path()).unwrap()).unwrap();
        assert_eq!(written[0]["name"], "requests");
    }

    #[test]
    fn go_and_python_packages_of_external_symbols() {
        assert_eq!(
            LangIndexers::go_package(
                "github.com/golang/go/src",
                "scip-go gomod github.com/golang/go/src go1.22 `net/http`/Get()."
            ),
            "net/http"
        );
        assert_eq!(
            LangIndexers::go_package(
                "github.com/golang/go/src",
                "scip-go gomod github.com/golang/go/src go1.22 fmt/Println()."
            ),
            "fmt"
        );
        assert_eq!(
            LangIndexers::go_package(
                "github.com/pkg/errors",
                "scip-go gomod github.com/pkg/errors v0.9.1 `github.com/pkg/errors`/New()."
            ),
            "github.com/pkg/errors"
        );
        let dir = repo(&["svc/pyproject.toml"]);
        std::fs::write(
            dir.join("go.mod"),
            "// header\nmodule example.com/m // the module\n\ngo 1.22\n",
        )
        .unwrap();
        assert_eq!(
            LangIndexers::own_package(&dir, "", "gomod").as_deref(),
            Some("example.com/m")
        );
        assert_eq!(
            LangIndexers::own_package(&dir, "svc", "python").as_deref(),
            Some("svc")
        );
        assert_eq!(LangIndexers::own_package(&dir, "", "python"), None);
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
        // Connor can fetch a pinned copy that runs with the pinned Bun (#796).
        assert!(fix.fetchable && !fix.skipped);
        let go = IndexerKind::Go {
            module: ".".to_string(),
        };
        let fix = LangIndexers::missing(&go, ".").missing.unwrap();
        assert_eq!(
            fix.install,
            ["go install github.com/sourcegraph/scip-go/cmd/scip-go@latest"]
        );
        // Fetchable where upstream builds one (not Intel macOS).
        assert_eq!(fix.fetchable, SCIP_GO.asset().is_some());
        for target in ["macos-aarch64", "linux-x86_64", "linux-aarch64"] {
            let asset = SCIP_GO.asset_for(target).unwrap();
            assert!(
                asset.url.contains(&format!("/v{}/", SCIP_GO.version)),
                "{target}"
            );
            assert_eq!(asset.sha256.len(), 64);
        }
        assert_eq!(SCIP_GO.asset_for("macos-x86_64"), None);
    }

    #[test]
    fn commands_never_start_project_code() {
        let empty = TestRepo::new("scip-langs-empty");
        let env = EnvironmentFile::create(&empty).unwrap();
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
